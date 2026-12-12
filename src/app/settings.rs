//! 设置界面背后的状态流转：草稿提交、持久化、TapeHub 连接探测与定时轮询。

use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::app::market::send_back;
use crate::app::{ChartHubApp, TapeHubStatus};
use crate::data::tapehub_http::TapeHubHttpClient;
use crate::model::settings;
use crate::state::ToastKind;

/// 正在写入的是哪一类配置文件。
#[derive(Clone, Copy)]
pub(crate) enum ConfigFile {
    Settings,
    Favorites,
}

/// `/health` 探测的触发情境。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Probe {
    /// 启动或地址变更：状态点切到「检查中」，结果只更新颜色，不弹提示。
    Reconnect,
    /// 用户点击「测试」：状态点切到「检查中」，结果弹出提示。
    Manual,
    /// 后台定时轮询：不改状态点的黄色，也不弹提示。
    Poll,
}

impl Probe {
    pub(crate) fn notify(self) -> bool {
        self == Self::Manual
    }

    pub(crate) fn show_checking(self) -> bool {
        self != Self::Poll
    }
}

impl ChartHubApp {
    // ------------------------------------------------------------------
    // 设置
    // ------------------------------------------------------------------

    pub fn open_settings(&mut self) {
        self.settings_open = true;
    }

    pub fn close_settings(&mut self) {
        self.commit_tapehub_url();
        self.commit_tapehub_api_key();
        self.on_settings_changed();
        self.settings_open = false;
        self.focus_settings_btn = true;
    }

    pub(super) fn settings_signature(&self) -> u64 {
        crate::hash::fnv1a64(
            serde_json::to_vec(&self.settings)
                .unwrap_or_default()
                .as_slice(),
        )
    }

    /// 数值拖动过程中即时生效，但等停止拖动或关闭设置后再持久化。
    pub fn on_settings_preview(&mut self) {
        self.settings.normalize();
        self.schedule_health_poll();
    }

    /// 设置变化：即时生效 + 持久化。
    pub fn on_settings_changed(&mut self) {
        self.settings.normalize();
        let signature = self.settings_signature();
        if signature != self.settings_sig {
            let result = settings::save(
                self.settings_path.as_deref(),
                &self.settings,
                self.settings_backup_pending.into(),
            );
            match result {
                Ok(backup) => {
                    self.settings_sig = signature;
                    self.config_file_written(backup, ConfigFile::Settings);
                }
                Err(e) => self.push_toast(ToastKind::Error, "设置保存失败", Some(e)),
            }
        }
        self.schedule_health_poll();
    }

    // ------------------------------------------------------------------
    // TapeHub 连接测试与 API Key 验证（后台线程发 HTTP，channel 回传结果）
    // ------------------------------------------------------------------

    fn invalidate_tapehub_data_tasks(&mut self) {
        for (_, job) in std::mem::take(&mut self.market_tasks) {
            self.retire_network_worker(job.worker);
        }
        for (_, job) in std::mem::take(&mut self.instrument_tasks) {
            self.retire_network_worker(job.worker);
        }
        self.network_queue.clear();
        self.instrument_results.clear();
        for tab in &mut self.tabs {
            tab.market_request = None;
            tab.instrument_request = None;
        }
    }

    /// 提交地址草稿：规范化后写回设置并持久化；留空视为放弃修改（回显原值）。
    pub fn commit_tapehub_url(&mut self) {
        let raw = self.tapehub_url_draft.trim().to_owned();
        if raw.is_empty() {
            self.tapehub_url_draft = self.settings.tapehub_url.clone();
            return;
        }
        let url = crate::data::tapehub_http::normalize_base_url(&raw);
        if url != self.settings.tapehub_url {
            self.settings.tapehub_url = url;
            self.invalidate_tapehub_data_tasks();
            self.on_settings_changed();
            self.tapehub_test = None;
            self.tapehub_test_notify = false;
            self.tapehub_api_test = None;
            self.start_tapehub_probe(Probe::Reconnect);
        }
        // 规范化结果回显到输入框（补协议、去尾斜杠）。
        self.tapehub_url_draft = self.settings.tapehub_url.clone();
    }

    pub fn start_tapehub_test(&mut self) {
        self.commit_tapehub_url();
        self.start_tapehub_probe(Probe::Manual);
    }

    pub fn commit_tapehub_api_key(&mut self) {
        let api_key = self.tapehub_api_key_draft.clone();
        if api_key != self.settings.tapehub_api_key {
            self.settings.tapehub_api_key = api_key;
            self.tapehub_api_test = None;
            self.on_settings_changed();
        }
        self.tapehub_api_key_draft = self.settings.tapehub_api_key.clone();
    }

    pub fn start_tapehub_api_test(&mut self) {
        self.commit_tapehub_url();
        self.commit_tapehub_api_key();
        if self.settings.tapehub_api_key.is_empty() {
            return;
        }
        if self.tapehub_api_test.is_some() {
            self.push_toast(ToastKind::Info, "已有 X-Api-Key 验证进行中", None);
            return;
        }
        let url = self.settings.tapehub_url.clone();
        let api_key = self.settings.tapehub_api_key.clone();
        let ctx = self.egui_ctx.clone();
        // 只承载一条结果：容量 1，工作线程不会阻塞。
        let (tx, rx) = mpsc::sync_channel(1);
        self.tapehub_api_test = Some(rx);
        self.push_toast(ToastKind::Info, "正在验证 X-Api-Key", Some(url.clone()));
        std::thread::spawn(move || {
            let result = TapeHubHttpClient::new(url, &api_key)
                .and_then(|client| client.validate_api_key())
                .map_err(|e| e.to_string());
            send_back(tx, result, &ctx);
        });
    }

    /// 发起一次 `/health` 探测。`probe` 决定状态点是否切到「检查中」以及结果是否弹提示。
    pub(super) fn start_tapehub_probe(&mut self, probe: Probe) {
        self.next_health_poll = None;
        let notify = probe.notify();
        if probe.show_checking() {
            self.tapehub_status = TapeHubStatus::Checking;
        }
        if self.tapehub_test.is_some() {
            self.tapehub_test_notify |= notify;
            if notify {
                self.push_toast(ToastKind::Info, "已有连接测试进行中", None);
            }
            return;
        }
        let url = self.settings.tapehub_url.clone();
        let ctx = self.egui_ctx.clone();
        // 只承载一条结果：容量 1，工作线程不会阻塞。
        let (tx, rx) = mpsc::sync_channel(1);
        self.tapehub_test = Some(rx);
        self.tapehub_test_notify = notify;
        if notify {
            self.push_toast(ToastKind::Info, "正在测试 TapeHub 连接", Some(url.clone()));
        }
        std::thread::spawn(move || {
            let result = crate::data::tapehub_http::ping_blocking(&url).map_err(|e| e.to_string());
            send_back(tx, result, &ctx);
        });
    }

    pub(super) fn poll_tapehub_test(&mut self) {
        let Some(rx) = self.tapehub_test.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(result) => {
                self.tapehub_status = if result.is_ok() {
                    TapeHubStatus::Online
                } else {
                    TapeHubStatus::Offline
                };
                if self.tapehub_test_notify {
                    match result {
                        Ok(()) => self.push_toast(
                            ToastKind::Success,
                            "TapeHub 连接正常",
                            Some(self.settings.tapehub_url.clone()),
                        ),
                        Err(message) => {
                            self.push_toast(ToastKind::Error, "TapeHub 测试失败", Some(message))
                        }
                    }
                }
                self.tapehub_test_notify = false;
                self.schedule_health_poll();
            }
            Err(mpsc::TryRecvError::Empty) => self.tapehub_test = Some(rx),
            Err(mpsc::TryRecvError::Disconnected) => {
                self.tapehub_status = TapeHubStatus::Offline;
                if self.tapehub_test_notify {
                    self.push_toast(ToastKind::Error, "后台任务异常退出", None);
                }
                self.tapehub_test_notify = false;
                self.schedule_health_poll();
            }
        }
    }

    pub(super) fn poll_tapehub_api_test(&mut self) {
        let Some(rx) = self.tapehub_api_test.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(Ok(())) => self.push_toast(
                ToastKind::Success,
                "X-Api-Key 验证通过",
                Some(self.settings.tapehub_url.clone()),
            ),
            Ok(Err(message)) => {
                self.push_toast(ToastKind::Error, "X-Api-Key 验证失败", Some(message));
            }
            Err(mpsc::TryRecvError::Empty) => self.tapehub_api_test = Some(rx),
            Err(mpsc::TryRecvError::Disconnected) => {
                self.push_toast(ToastKind::Error, "X-Api-Key 验证任务异常退出", None);
            }
        }
    }

    pub(super) fn schedule_health_poll(&mut self) {
        self.next_health_poll = None;
        let seconds = self.settings.tapehub_health_poll_seconds;
        if seconds == 0 || self.settings.tapehub_url.trim().is_empty() {
            return;
        }
        let wait = Duration::from_secs(seconds);
        self.next_health_poll = Some(Instant::now() + wait);
        self.egui_ctx.request_repaint_after(wait);
    }

    pub(super) fn poll_health_poll(&mut self) {
        if self.tapehub_test.is_some() {
            return;
        }
        let Some(next) = self.next_health_poll else {
            return;
        };
        if Instant::now() < next {
            return;
        }
        self.next_health_poll = None;
        self.start_tapehub_probe(Probe::Poll);
    }
}
