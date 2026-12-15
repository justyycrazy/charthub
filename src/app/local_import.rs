//! 本地数据文件导入：文件对话框与解析在后台线程执行。

use std::sync::{Arc, mpsc};

use crate::app::{ChartHubApp, Feedback, MAX_OHLCV_BYTES, send_back};
use crate::charts::candle::CandleView;
use crate::charts::point_figure::validate_volume_number_data;
use crate::data::local_import::ImportFormat;
use crate::model::market::SourceId;
use crate::model::timestamp::{now_ts, ts_date_utc8};
use crate::state::{AppliedChart, DraftConfig, LocalImport, ToastKind, infer_precision};

pub struct LocalImportTask {
    pub(crate) tab_id: u64,
    pub(crate) request_id: u64,
    pub(crate) rx: mpsc::Receiver<LocalImportOutcome>,
}

pub enum LocalImportOutcome {
    FilePicked(Result<Option<LocalImport>, String>),
}

impl ChartHubApp {
    // ------------------------------------------------------------------
    // 本地文件（后台线程执行对话框与 IO）
    // ------------------------------------------------------------------

    pub(super) fn apply_local_import(
        &mut self,
        tab_id: u64,
        draft: &DraftConfig,
        imported: &LocalImport,
        feedback: Feedback,
    ) -> Result<(), String> {
        let Some(tab_index) = self.tabs.iter().position(|tab| tab.id == tab_id) else {
            return Err("目标标签已关闭".to_owned());
        };
        let data = crate::model::market::filter_by_date_range(
            imported.candles.clone(),
            draft.date_from,
            draft.date_to,
        );
        if self.would_exceed_data_budget(tab_id, &data) {
            return Err(format!(
                "本地 OHLCV 数据超过 {} MiB 预算，请关闭其他标签或选择较小文件",
                MAX_OHLCV_BYTES / (1024 * 1024)
            ));
        }
        let precision = infer_precision(imported.candles.as_ref());
        let volume_complete = data.is_empty() || validate_volume_number_data(&data).is_ok();
        let data_id = self.allocate_data_id();
        let applied = AppliedChart {
            source: SourceId::LocalFile,
            provider: "Local".to_owned(),
            requested_feed: None,
            asset_type: draft.asset_type,
            display_code: imported.code.clone(),
            name: imported
                .name
                .clone()
                .unwrap_or_else(|| imported.filename.clone()),
            segment: draft.segment,
            exchange: draft.exchange,
            chart_type: draft.chart_type,
            interval: imported.interval,
            date_from: draft.date_from,
            date_to: draft.date_to,
            precision,
            data_id,
            data,
            volume_complete,
            time_precision: imported.time_precision,
            local_filename: Some(imported.filename.clone()),
            loaded_at: now_ts(),
            data_notice: None,
        };
        self.cancel_tab_network_jobs(tab_id);
        self.instrument_results.remove(&tab_id);
        let tab = &mut self.tabs[tab_index];
        tab.market_request = None;
        tab.instrument_request = None;
        tab.local_import_request = None;
        tab.applied = Some(applied);
        tab.candle = CandleView::default();
        tab.pf.data_id = None;
        tab.pf.scroll_to_latest = true;
        if feedback == Feedback::Toast {
            self.push_toast(ToastKind::Success, "已应用配置并绘图", None);
        }
        Ok(())
    }

    /// 本地数据导入：按格式弹出对应文件对话框。
    pub fn start_local_import(&mut self, format: ImportFormat) {
        if self.dialog.is_some() {
            self.push_toast(ToastKind::Info, "已有文件对话框进行中", None);
            return;
        }
        let tab_id = self.tabs[self.active].id;
        let request_id = self.next_local_import_request_id;
        self.next_local_import_request_id = self.next_local_import_request_id.wrapping_add(1);
        self.tabs[self.active].local_import_request = Some(request_id);
        // 只承载一条结果：容量 1，工作线程不会阻塞。
        let (tx, rx) = mpsc::sync_channel(1);
        self.dialog = Some(LocalImportTask {
            tab_id,
            request_id,
            rx,
        });
        let ctx = self.egui_ctx.clone();
        std::thread::spawn(move || {
            let picked = rfd::FileDialog::new()
                .set_title(format.dialog_title())
                .add_filter(format.label(), &[format.extension()])
                .pick_file();
            let outcome = match picked {
                None => LocalImportOutcome::FilePicked(Ok(None)),
                Some(path) => match crate::data::local_import::load_import_file(&path, format) {
                    Ok(imported) => {
                        let filename = path
                            .file_name()
                            .map(|name| name.to_string_lossy().to_string())
                            .unwrap_or_else(|| "data.csv".to_owned());
                        LocalImportOutcome::FilePicked(Ok(Some(LocalImport {
                            filename,
                            candles: Arc::new(imported.candles),
                            time_precision: imported.time_precision,
                            code: imported.code,
                            name: imported.name,
                            interval: imported.interval,
                        })))
                    }
                    Err(e) => LocalImportOutcome::FilePicked(Err(e.to_string())),
                },
            };
            send_back(tx, outcome, &ctx);
        });
    }

    pub fn clear_local_import(&mut self) {
        let tab_id = self.tabs[self.active].id;
        self.cancel_instrument_job(tab_id);
        self.instrument_results.remove(&tab_id);
        self.tabs[self.active].reset_draft();
        self.push_toast(ToastKind::Info, "已清除", None);
    }

    pub(super) fn process_dialogs(&mut self) {
        let Some(task) = self.dialog.take() else {
            return;
        };
        let LocalImportTask {
            tab_id,
            request_id,
            rx,
        } = task;
        match rx.try_recv() {
            Ok(LocalImportOutcome::FilePicked(result)) => {
                let Some(tab_index) = self.tabs.iter().position(|tab| tab.id == tab_id) else {
                    return;
                };
                if self.tabs[tab_index].local_import_request != Some(request_id) {
                    return;
                }
                match result {
                    Ok(Some(pending)) => {
                        let rows = pending.candles.len();
                        let filename = pending.filename.clone();
                        // 日期范围设为文件首末 K 线的日期（UTC+8），确保导入不截断历史数据。
                        let date_from = pending.candles.first().and_then(|c| ts_date_utc8(c.time));
                        let date_to = pending.candles.last().and_then(|c| ts_date_utc8(c.time));
                        let previous_draft = self.tabs[tab_index].draft.clone();
                        {
                            let tab = &mut self.tabs[tab_index];
                            tab.draft.date_from = date_from;
                            tab.draft.date_to = date_to;
                        }
                        let draft = self.tabs[tab_index].draft.clone();
                        match self.apply_local_import(tab_id, &draft, &pending, Feedback::Quiet) {
                            Ok(()) => {
                                // 应用成功后才把文件数据挂到草稿上，面板据此切换为只读。
                                self.tabs[tab_index].draft.local_import = Some(pending);
                                self.push_toast(
                                    ToastKind::Success,
                                    format!("已导入 {filename}"),
                                    Some(format!("{rows} 行数据，已绘图")),
                                );
                            }
                            Err(message) => {
                                self.tabs[tab_index].draft = previous_draft;
                                self.tabs[tab_index].local_import_request = None;
                                self.push_toast(ToastKind::Error, "导入失败", Some(message));
                            }
                        }
                    }
                    Ok(None) => {
                        self.tabs[tab_index].local_import_request = None;
                        self.push_toast(ToastKind::Info, "已取消选择文件", None);
                    }
                    Err(e) => {
                        self.tabs[tab_index].local_import_request = None;
                        self.push_untrusted_toast(ToastKind::Error, "数据文件导入失败", e);
                    }
                }
            }
            Err(mpsc::TryRecvError::Empty) => {
                self.dialog = Some(LocalImportTask {
                    tab_id,
                    request_id,
                    rx,
                });
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id)
                    && tab.local_import_request == Some(request_id)
                {
                    tab.local_import_request = None;
                    self.push_toast(ToastKind::Error, "后台任务异常退出", None);
                }
            }
        }
    }
}
