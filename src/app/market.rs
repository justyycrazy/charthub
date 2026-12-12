//! 行情与品种请求：后台任务类型、8 个槽位的网络队列、结果回收与状态点更新。

use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::Duration;

use crate::app::{ChartHubApp, MAX_OHLCV_BYTES, TapeHubStatus};
use crate::charts::point_figure::validate_volume_number_data;
use crate::data::tapehub_http::{
    BarsRequest, InstrumentCandidate, TapeHubBars, TapeHubError, TapeHubHttpClient,
    build_bars_request, parse_rfc3339,
};
use crate::model::market::{InstrumentRef, SourceId, TimePrecision};
use crate::model::timestamp::now_ts;
use crate::state::{
    AppliedChart, CandleView, ConfirmedSelection, DraftConfig, PendingCsv, ToastKind,
    infer_precision,
};

/// 活动与退出中的工作线程共享的物理槽位数。
pub(crate) const MAX_NETWORK_TASKS: usize = 8;

pub(crate) fn status_after_error(error: &TapeHubError) -> Option<TapeHubStatus> {
    match error {
        // 超时只说明这一次请求慢；客户端建不出来或 API Key 非法是本地配置问题。
        TapeHubError::Client(_) | TapeHubError::Timeout { .. } => None,
        // 连接失败等：服务端不可达。
        TapeHubError::Request(_) => Some(TapeHubStatus::Offline),
        // 服务端返回了业务错误或数据错误，说明服务可达。
        _ => Some(TapeHubStatus::Online),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Feedback {
    Toast,
    Quiet,
}

pub(crate) struct PendingMarket {
    pub(crate) request_id: u64,
    pub(crate) draft: DraftConfig,
    pub(crate) confirmed: ConfirmedSelection,
    pub(crate) request: BarsRequest,
    pub(crate) feedback: Feedback,
}

/// 运行中的行情请求：工作线程已启动，结果经 `rx` 送回 UI 线程。
pub(crate) struct RunningMarket {
    pub(crate) request_id: u64,
    pub(crate) draft: DraftConfig,
    pub(crate) confirmed: ConfirmedSelection,
    pub(crate) request: BarsRequest,
    pub(crate) feedback: Feedback,
    pub(crate) rx: mpsc::Receiver<Result<TapeHubBars, TapeHubError>>,
    pub(crate) worker: JoinHandle<()>,
}

/// 排队中的品种查询：尚未占用网络槽位。
pub(crate) struct PendingResolve {
    pub(crate) request_id: u64,
    pub(crate) query: String,
}

/// 运行中的品种查询：工作线程已启动，结果经 `rx` 送回 UI 线程。
pub(crate) struct RunningResolve {
    pub(crate) request_id: u64,
    pub(crate) query: String,
    pub(crate) rx: mpsc::Receiver<Result<Vec<InstrumentCandidate>, TapeHubError>>,
    pub(crate) worker: JoinHandle<()>,
}

pub(crate) enum NetworkJob {
    Market {
        tab_id: u64,
        job: Box<PendingMarket>,
    },
    Resolve {
        tab_id: u64,
        job: PendingResolve,
    },
}

impl NetworkJob {
    pub(super) fn tab_id(&self) -> u64 {
        match self {
            Self::Market { tab_id, .. } | Self::Resolve { tab_id, .. } => *tab_id,
        }
    }

    fn is_current(&self, app: &ChartHubApp) -> bool {
        let Some(tab) = app.tabs.iter().find(|tab| tab.id == self.tab_id()) else {
            return false;
        };
        match self {
            Self::Market { job, .. } => tab.market_request == Some(job.request_id),
            Self::Resolve { job, .. } => tab.instrument_request == Some(job.request_id),
        }
    }
}

/// 把后台线程的结果送回 UI 线程。发送失败只可能是请求已取消、接收端已丢弃，
/// 这时没有需要重绘的一方。
pub(crate) fn send_back<T>(tx: mpsc::SyncSender<T>, value: T, ctx: &egui::Context) {
    if tx.send(value).is_ok() {
        ctx.request_repaint();
    }
}

/// 启动行情请求的工作线程。每个 channel 只承载一条结果：容量 1，工作线程不会阻塞。
fn spawn_market(
    job: PendingMarket,
    url: String,
    api_key: String,
    timeout_seconds: u64,
    ctx: egui::Context,
) -> RunningMarket {
    let (tx, rx) = mpsc::sync_channel(1);
    let request = job.request.clone();
    let worker = std::thread::spawn(move || {
        let result = TapeHubHttpClient::new(url, &api_key)
            .and_then(|client| client.fetch_candles(&request, timeout_seconds));
        send_back(tx, result, &ctx);
    });
    RunningMarket {
        request_id: job.request_id,
        draft: job.draft,
        confirmed: job.confirmed,
        request: job.request,
        feedback: job.feedback,
        rx,
        worker,
    }
}

/// 启动品种查询的工作线程，约定同 [`spawn_market`]。
fn spawn_resolve(
    job: PendingResolve,
    url: String,
    api_key: String,
    ctx: egui::Context,
) -> RunningResolve {
    let (tx, rx) = mpsc::sync_channel(1);
    let query = job.query.clone();
    let worker = std::thread::spawn(move || {
        let result = TapeHubHttpClient::new(url, &api_key)
            .and_then(|client| client.resolve_instruments(&query));
        send_back(tx, result, &ctx);
    });
    RunningResolve {
        request_id: job.request_id,
        query: job.query,
        rx,
        worker,
    }
}

impl ChartHubApp {
    // ------------------------------------------------------------------
    // 配置应用（草稿 → 已应用）
    // ------------------------------------------------------------------

    /// 确认当前标签的草稿：本地文件直接应用，TapeHub 则发起行情请求。
    pub fn apply_config(&mut self) -> Result<(), String> {
        let tab_id = self.tabs[self.active].id;
        let draft = self.tabs[self.active].draft.clone();
        match draft.pending_csv.as_ref() {
            Some(csv) => self.apply_csv_config(tab_id, &draft, csv, Feedback::Toast),
            None => self.start_market_fetch(draft, Feedback::Toast),
        }
    }

    pub(super) fn apply_csv_config(
        &mut self,
        tab_id: u64,
        draft: &DraftConfig,
        csv: &PendingCsv,
        feedback: Feedback,
    ) -> Result<(), String> {
        let Some(tab_index) = self.tabs.iter().position(|tab| tab.id == tab_id) else {
            return Err("目标标签已关闭".to_owned());
        };
        let data = crate::model::market::filter_by_date_range(
            csv.candles.clone(),
            draft.date_from,
            draft.date_to,
        );
        if self.would_exceed_data_budget(tab_id, &data) {
            return Err(format!(
                "本地 OHLCV 数据超过 {} MiB 预算，请关闭其他标签或选择较小文件",
                MAX_OHLCV_BYTES / (1024 * 1024)
            ));
        }
        let precision = infer_precision(csv.candles.as_ref());
        let volume_complete = data.is_empty() || validate_volume_number_data(&data).is_ok();
        let data_id = self.allocate_data_id();
        let applied = AppliedChart {
            source: SourceId::LocalCsv,
            provider: "Local".to_owned(),
            requested_provider: None,
            asset_type: draft.asset_type,
            display_code: csv.code.clone(),
            name: csv.name.clone().unwrap_or_else(|| csv.filename.clone()),
            segment: draft.segment,
            exchange: draft.exchange,
            chart_type: draft.chart_type,
            interval: csv.interval,
            date_from: draft.date_from,
            date_to: draft.date_to,
            precision,
            data_id,
            data,
            volume_complete,
            time_precision: csv.time_precision,
            csv_file: Some(csv.filename.clone()),
            loaded_at: now_ts(),
            data_notice: None,
        };
        self.cancel_tab_network_jobs(tab_id);
        self.instrument_results.remove(&tab_id);
        let tab = &mut self.tabs[tab_index];
        tab.market_request = None;
        tab.instrument_request = None;
        tab.csv_request = None;
        tab.applied = Some(applied);
        tab.candle = CandleView::default();
        tab.pf.data_id = None;
        tab.pf.scroll_to_latest = true;
        if feedback == Feedback::Toast {
            self.push_toast(ToastKind::Success, "已应用配置并绘图", None);
        }
        Ok(())
    }

    pub(super) fn active_network_tasks(&self) -> usize {
        self.market_tasks.len() + self.instrument_tasks.len() + self.retiring_network_workers.len()
    }

    pub(super) fn retire_network_worker(&mut self, worker: JoinHandle<()>) {
        self.retiring_network_workers.push(worker);
    }

    pub(super) fn poll_retiring_network_workers(&mut self) {
        let mut index = 0;
        while index < self.retiring_network_workers.len() {
            if self.retiring_network_workers[index].is_finished() {
                let worker = self.retiring_network_workers.swap_remove(index);
                let _ = worker.join();
            } else {
                index += 1;
            }
        }
        if !self.retiring_network_workers.is_empty() {
            self.egui_ctx
                .request_repaint_after(Duration::from_millis(50));
        }
    }

    fn spawn_network_job(&mut self, job: NetworkJob) {
        let ctx = self.egui_ctx.clone();
        match job {
            NetworkJob::Market { tab_id, job } => {
                let url = self.settings.tapehub_url.clone();
                let api_key = self.settings.tapehub_api_key.clone();
                let timeout_seconds = self.settings.tapehub_timeout_seconds;
                let running = spawn_market(*job, url, api_key, timeout_seconds, ctx);
                self.market_tasks.insert(tab_id, running);
            }
            NetworkJob::Resolve { tab_id, job } => {
                let url = self.settings.tapehub_url.clone();
                let api_key = self.settings.tapehub_api_key.clone();
                let running = spawn_resolve(job, url, api_key, ctx);
                self.instrument_tasks.insert(tab_id, running);
            }
        }
    }

    pub(super) fn pump_network_tasks(&mut self) {
        self.poll_retiring_network_workers();
        while self.active_network_tasks() < MAX_NETWORK_TASKS {
            let Some(job) = self.network_queue.pop_front() else {
                break;
            };
            if job.is_current(self) {
                self.spawn_network_job(job);
            }
        }
    }

    pub(super) fn dispatch_network_job(&mut self, job: NetworkJob) {
        self.network_queue.push_back(job);
        self.pump_network_tasks();
    }

    pub(super) fn cancel_tab_network_jobs(&mut self, tab_id: u64) {
        if let Some(job) = self.market_tasks.remove(&tab_id) {
            self.retire_network_worker(job.worker);
        }
        if let Some(job) = self.instrument_tasks.remove(&tab_id) {
            self.retire_network_worker(job.worker);
        }
        self.network_queue.retain(|job| job.tab_id() != tab_id);
    }

    pub(super) fn cancel_instrument_job(&mut self, tab_id: u64) {
        if let Some(job) = self.instrument_tasks.remove(&tab_id) {
            self.retire_network_worker(job.worker);
        }
        self.network_queue
            .retain(|job| !matches!(job, NetworkJob::Resolve { tab_id: id, .. } if *id == tab_id));
    }

    pub(super) fn start_market_fetch(
        &mut self,
        draft: DraftConfig,
        feedback: Feedback,
    ) -> Result<(), String> {
        let tab = &self.tabs[self.active];
        if tab.market_request.is_some() {
            return Err("当前标签已有行情请求进行中".to_owned());
        }
        let tab_id = tab.id;
        let confirmed = match draft.confirmed() {
            Ok(confirmed) => confirmed,
            Err(message) => {
                if feedback == Feedback::Toast {
                    self.push_toast(ToastKind::Error, "无法应用配置", Some(message.to_owned()));
                }
                return Err(message.to_owned());
            }
        };
        let request = match build_bars_request(
            &draft.feed,
            confirmed.asset_type,
            confirmed.segment,
            Some(confirmed.exchange),
            &draft.code,
            confirmed.interval,
            (Some(confirmed.date_from), Some(confirmed.date_to)),
        ) {
            Ok(request) => request,
            Err(error) => {
                let message = error.to_string();
                if feedback == Feedback::Toast {
                    self.push_toast(ToastKind::Error, "无法应用配置", Some(message.clone()));
                }
                return Err(message);
            }
        };
        self.tabs[self.active].csv_request = None;
        let request_id = self.next_market_request_id;
        self.next_market_request_id = self.next_market_request_id.wrapping_add(1);
        let job = PendingMarket {
            request_id,
            draft,
            confirmed,
            request: request.clone(),
            feedback,
        };
        self.tabs[self.active].market_request = Some(request_id);
        self.dispatch_network_job(NetworkJob::Market {
            tab_id,
            job: Box::new(job),
        });
        if feedback == Feedback::Toast {
            self.push_toast(
                ToastKind::Info,
                "正在获取 TapeHub 数据",
                Some(request.instrument),
            );
        }
        Ok(())
    }

    pub fn market_loading_current(&self) -> bool {
        self.tabs[self.active].market_request.is_some()
    }

    pub(super) fn poll_market_tasks(&mut self) {
        let tab_ids: Vec<u64> = self.market_tasks.keys().copied().collect();
        for tab_id in tab_ids {
            let Some(job) = self.market_tasks.get(&tab_id) else {
                continue;
            };
            match job.rx.try_recv() {
                Ok(result) => {
                    let Some(job) = self.market_tasks.remove(&tab_id) else {
                        continue;
                    };
                    self.finish_market_task(tab_id, job, result);
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    let Some(job) = self.market_tasks.remove(&tab_id) else {
                        continue;
                    };
                    self.retire_network_worker(job.worker);
                    self.clear_market_request(tab_id, job.request_id);
                    self.tapehub_status = TapeHubStatus::Offline;
                    if job.feedback == Feedback::Toast {
                        self.push_toast(ToastKind::Error, "行情后台任务异常退出", None);
                    }
                }
            }
        }
    }

    pub(super) fn finish_market_task(
        &mut self,
        tab_id: u64,
        job: RunningMarket,
        result: Result<TapeHubBars, TapeHubError>,
    ) {
        let Some(tab_index) = self.tabs.iter().position(|tab| tab.id == tab_id) else {
            return;
        };
        // 工作线程已结束：句柄交给退役队列（要放在所有提前返回之前）。
        self.retire_network_worker(job.worker);
        if self.tabs[tab_index].market_request != Some(job.request_id) {
            return;
        }
        self.tabs[tab_index].market_request = None;
        match result {
            Ok(result) => {
                self.tapehub_status = TapeHubStatus::Online;
                let draft = job.draft;
                let chart_type = self.tabs[tab_index].draft.chart_type;
                let requested_provider = job.request.provider;
                let provider = if result.variant.is_empty() || result.variant == result.provider {
                    result.provider.clone()
                } else {
                    format!("{} / {}", result.provider, result.variant)
                };
                let mut notices = result.warnings.clone();
                if result.partial {
                    notices.insert(0, "数据可能不完整".to_owned());
                }
                let count = result.candles.len();
                let loaded_at = parse_rfc3339(&result.received_at)
                    .map(|time| time.unix_timestamp())
                    .unwrap_or_else(now_ts);
                let data = Arc::new(result.candles);
                if self.would_exceed_data_budget(tab_id, &data) {
                    if job.feedback == Feedback::Toast {
                        self.push_toast(
                            ToastKind::Error,
                            "行情数据未应用",
                            Some(format!(
                                "OHLCV 数据超过 {} MiB 预算，请关闭其他标签或缩小查询范围",
                                MAX_OHLCV_BYTES / (1024 * 1024)
                            )),
                        );
                    }
                    return;
                }
                let data_id = self.allocate_data_id();
                let volume_complete = data.is_empty() || validate_volume_number_data(&data).is_ok();
                let applied = AppliedChart {
                    source: SourceId::TapeHub,
                    provider: provider.clone(),
                    requested_provider: Some(requested_provider),
                    asset_type: draft.asset_type,
                    display_code: result.instrument.clone(),
                    name: result.instrument,
                    segment: draft.segment,
                    exchange: draft.exchange,
                    chart_type,
                    interval: job.confirmed.interval,
                    date_from: draft.date_from,
                    date_to: draft.date_to,
                    precision: infer_precision(&data),
                    data_id,
                    data,
                    volume_complete,
                    time_precision: TimePrecision::DateTime,
                    csv_file: None,
                    loaded_at,
                    data_notice: if notices.is_empty() {
                        None
                    } else {
                        Some(notices.join("；"))
                    },
                };
                let tab = &mut self.tabs[tab_index];
                tab.applied = Some(applied);
                tab.candle = CandleView::default();
                tab.pf.data_id = None;
                tab.pf.scroll_to_latest = true;
                if job.feedback == Feedback::Toast {
                    self.push_toast(
                        ToastKind::Success,
                        "TapeHub 数据已加载",
                        Some(format!("{} · {count} 根 K 线", provider)),
                    );
                }
            }
            Err(error) => {
                if let Some(status) = status_after_error(&error) {
                    self.tapehub_status = status;
                }
                if job.feedback == Feedback::Toast {
                    self.push_toast(
                        ToastKind::Error,
                        "TapeHub 数据加载失败",
                        Some(format!("{} · {}", job.request.instrument, error)),
                    );
                }
            }
        }
    }

    fn clear_market_request(&mut self, tab_id: u64, request_id: u64) {
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id)
            && tab.market_request == Some(request_id)
        {
            tab.market_request = None;
        }
    }

    pub fn instrument_resolving_current(&self) -> bool {
        self.tabs[self.active].instrument_request.is_some()
    }

    pub fn instrument_candidates_current(&self) -> &[InstrumentRef] {
        self.instrument_results
            .get(&self.tabs[self.active].id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn clear_instrument_candidates(&mut self) {
        let tab_id = self.tabs[self.active].id;
        self.instrument_results.remove(&tab_id);
    }

    pub fn start_instrument_resolve(&mut self) {
        let tab = &self.tabs[self.active];
        if tab.instrument_request.is_some() {
            self.push_toast(ToastKind::Info, "已有品种查询进行中", None);
            return;
        }
        let query = tab.draft.code.clone();
        if query.is_empty() {
            self.push_toast(ToastKind::Info, "请输入品种代码", None);
            return;
        }
        let tab_id = tab.id;
        self.instrument_results.remove(&tab_id);
        let request_id = self.next_instrument_request_id;
        self.next_instrument_request_id = self.next_instrument_request_id.wrapping_add(1);
        let job = PendingResolve { request_id, query };
        self.tabs[self.active].instrument_request = Some(request_id);
        self.dispatch_network_job(NetworkJob::Resolve { tab_id, job });
    }

    pub fn apply_instrument_selection(&mut self, selection: InstrumentRef) {
        let tab_id = self.tabs[self.active].id;
        let Some(symbol) = selection.symbol().map(str::to_owned) else {
            self.push_toast(ToastKind::Error, "候选标准代码无效", None);
            return;
        };
        let projected = selection.chart_selection();
        let draft = &mut self.tabs[self.active].draft;
        draft.set_code(&symbol);
        let selection_error = match projected {
            Ok(projected) => {
                draft.asset_type = Some(projected.asset);
                draft.segment = projected.segment;
                draft.exchange = Some(projected.exchange);
                None
            }
            Err(error) => {
                draft.asset_type = None;
                draft.segment = None;
                draft.exchange = None;
                Some(error.to_string())
            }
        };
        self.instrument_results.remove(&tab_id);
        if let Some(error) = selection_error {
            self.push_untrusted_toast(ToastKind::Info, "请补充品种选择", error);
        }
    }

    pub(super) fn poll_instrument_tasks(&mut self) {
        let tab_ids: Vec<u64> = self.instrument_tasks.keys().copied().collect();
        for tab_id in tab_ids {
            let Some(job) = self.instrument_tasks.get(&tab_id) else {
                continue;
            };
            match job.rx.try_recv() {
                Ok(result) => {
                    let Some(job) = self.instrument_tasks.remove(&tab_id) else {
                        continue;
                    };
                    self.finish_instrument_task(tab_id, job, result);
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    let Some(job) = self.instrument_tasks.remove(&tab_id) else {
                        continue;
                    };
                    self.retire_network_worker(job.worker);
                    self.clear_instrument_request(tab_id, job.request_id);
                    self.tapehub_status = TapeHubStatus::Offline;
                    self.push_toast(ToastKind::Error, "品种查询后台任务异常退出", None);
                }
            }
        }
    }

    pub(super) fn finish_instrument_task(
        &mut self,
        tab_id: u64,
        job: RunningResolve,
        result: Result<Vec<InstrumentCandidate>, TapeHubError>,
    ) {
        let Some(tab_index) = self.tabs.iter().position(|tab| tab.id == tab_id) else {
            return;
        };
        // 工作线程已结束：句柄交给退役队列（要放在所有提前返回之前）。
        self.retire_network_worker(job.worker);
        if self.tabs[tab_index].instrument_request != Some(job.request_id) {
            return;
        }
        self.tabs[tab_index].instrument_request = None;
        if self.tabs[tab_index].draft.code != job.query {
            return;
        }
        match result {
            Ok(candidates) => {
                self.tapehub_status = TapeHubStatus::Online;
                let selections: Vec<InstrumentRef> = candidates
                    .iter()
                    .filter_map(InstrumentCandidate::instrument_ref)
                    .collect();
                if selections.is_empty() {
                    self.push_toast(ToastKind::Info, "未找到可用的品种候选", None);
                } else {
                    self.instrument_results.insert(tab_id, selections);
                }
            }
            Err(error) => {
                if let Some(status) = status_after_error(&error) {
                    self.tapehub_status = status;
                }
                self.push_toast(
                    ToastKind::Error,
                    "TapeHub 品种查询失败",
                    Some(error.to_string()),
                );
            }
        }
    }

    fn clear_instrument_request(&mut self, tab_id: u64, request_id: u64) {
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id)
            && tab.instrument_request == Some(request_id)
        {
            tab.instrument_request = None;
        }
    }
}
