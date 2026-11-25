//! 应用编排：状态流转、真实行情后台任务、标签页、收藏、设置、CSV 与 Toast。
//!
//! - 草稿（DraftConfig）与已应用配置（AppliedChart）严格分离；
//! - 网络、文件对话框与 CSV 导入全部在后台线程执行，通过 channel 送回 UI 线程；
//! - 点数列结果按（数据代次 + 箱格 + 反转 + 精度）缓存，最多保留 16 项 LRU；
//! - 行情与品种任务的活动及退出中工作线程共享 8 个物理槽位，其余按 FIFO 排队；
//! - OHLCV 缓冲区按 Arc 去重，预算为 512 MiB，超限保留旧图。

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::charts::point_figure::{
    PfError, PointFigureParams, PointFigureResult, compute_point_figure,
    validate_volume_number_data,
};
use crate::data::tapehub_http::{
    BarsRequest, InstrumentCandidate, TapeHubBars, TapeHubError, TapeHubHttpClient,
    build_bars_request,
};
use crate::model::favorite::{FavoriteItem, FavoriteStore};
use crate::model::market::{
    AssetType, ChartType, InstrumentRef, MarketSegment, SourceId, TimePrecision, now_ts,
    ts_date_utc8,
};
use crate::model::settings::{self, Loaded, Settings};
use crate::state::{
    AppliedChart, CandleView, DEFAULT_TAPEHUB_FEED, DraftConfig, MAX_TABS, PendingCsv, PfKey,
    ProviderKind, Tab, Toast, ToastKind, infer_precision,
};
use crate::ui::{
    chart_config, favorites as favorites_ui, navigation, settings_dialog, widgets, workspace,
};

/// 左侧导航当前模式（设置不属于面板模式，是模态窗口）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavMode {
    Charts,
    Favorites,
}

/// 本地数据导入格式（定义与分发逻辑在数据层，此处再导出保持引用路径不变）。
pub use crate::data::csv_io::ImportFormat;

/// TapeHub 数据通道列表（单选，默认 auto；auto 下方有分隔符与其他值隔离）。
pub const TAPEHUB_FEEDS: [&str; 11] = [
    "auto",
    "akshare",
    "baostock",
    "ths",
    "alphafeed",
    "tickflow",
    "tushare",
    "tqsdk",
    "futunn",
    "twelvedata",
    "tiingo",
];

const MAX_PF_CACHE_ENTRIES: usize = 16;
const MAX_NETWORK_TASKS: usize = 8;
const MAX_OHLCV_BYTES: usize = 512 * 1024 * 1024;
const MAX_TOAST_TITLE_BYTES: usize = 512;
const MAX_TOAST_BODY_BYTES: usize = 2048;

pub struct CsvImportTask {
    tab_id: u64,
    request_id: u64,
    rx: mpsc::Receiver<DialogOutcome>,
}

pub enum DialogOutcome {
    CsvPicked(Result<Option<PendingCsv>, String>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TapeHubStatus {
    Checking,
    Online,
    Offline,
}

impl TapeHubStatus {
    pub fn label(self) -> &'static str {
        match self {
            Self::Checking => "正在检查连接",
            Self::Online => "TapeHub 已连接",
            Self::Offline => "TapeHub 连接失败",
        }
    }

    pub fn color(self) -> egui::Color32 {
        match self {
            Self::Checking => crate::theme::palette::WARN,
            Self::Online => crate::theme::palette::DOWN,
            Self::Offline => crate::theme::palette::UP,
        }
    }
}

/// 行情或品种请求失败后状态点的变化；`None` 表示这次失败说明不了服务端是否可达，保持原值。
fn status_after_error(error: &TapeHubError) -> Option<TapeHubStatus> {
    match error {
        // 超时只说明这一次请求慢；客户端建不出来或 API Key 非法是本地配置问题。
        TapeHubError::Client(_) | TapeHubError::Timeout { .. } => None,
        // 连接失败等：服务端不可达。
        TapeHubError::Request(_) => Some(TapeHubStatus::Offline),
        // 服务端返回了业务错误或数据错误，说明服务可达。
        _ => Some(TapeHubStatus::Online),
    }
}

struct MarketTask {
    request_id: u64,
    draft: DraftConfig,
    request: BarsRequest,
    quiet: bool,
    rx: Option<mpsc::Receiver<Result<TapeHubBars, TapeHubError>>>,
    worker: Option<JoinHandle<()>>,
}

struct ResolveTask {
    request_id: u64,
    query: String,
    rx: Option<mpsc::Receiver<Result<Vec<InstrumentCandidate>, TapeHubError>>>,
    worker: Option<JoinHandle<()>>,
}

enum NetworkJob {
    Market { tab_id: u64, task: Box<MarketTask> },
    Resolve { tab_id: u64, task: ResolveTask },
}

impl NetworkJob {
    fn tab_id(&self) -> u64 {
        match self {
            Self::Market { tab_id, .. } | Self::Resolve { tab_id, .. } => *tab_id,
        }
    }

    fn is_current(&self, app: &ChartHubApp) -> bool {
        let Some(tab) = app.tabs.iter().find(|tab| tab.id == self.tab_id()) else {
            return false;
        };
        match self {
            Self::Market { task, .. } => tab.market_request == Some(task.request_id),
            Self::Resolve { task, .. } => tab.instrument_request == Some(task.request_id),
        }
    }
}

pub struct ChartHubApp {
    pub egui_ctx: egui::Context,
    pub tabs: Vec<Tab>,
    pub active: usize,
    pub tab_scroll_x: f32,
    pub tab_view_width: f32,
    pub next_tab_id: u64,
    next_data_id: u64,
    ohlcv_budget_bytes: usize,
    pub favorites: FavoriteStore,
    pub favorites_query: String,
    pub tapehub_status: TapeHubStatus,
    pub settings: Settings,
    pub settings_sig: u64,
    pub nav: NavMode,
    pub panel_collapsed: bool,
    pub settings_open: bool,
    pub focus_settings_btn: bool,
    pub settings_btn_id: Option<egui::Id>,
    pub toasts: Vec<Toast>,
    pub pf_cache: HashMap<PfKey, Arc<PointFigureResult>>,
    pf_cache_order: VecDeque<PfKey>,
    pub last_pf_error: Option<String>,
    pub dialog: Option<CsvImportTask>,
    next_csv_request_id: u64,
    market_tasks: HashMap<u64, MarketTask>,
    next_market_request_id: u64,
    instrument_tasks: HashMap<u64, ResolveTask>,
    network_queue: VecDeque<NetworkJob>,
    retiring_network_workers: Vec<JoinHandle<()>>,
    instrument_results: HashMap<u64, Vec<InstrumentRef>>,
    next_instrument_request_id: u64,
    /// 设置界面 TapeHub 地址输入框的草稿（失焦 / 点击测试 / 关闭设置时提交）。
    pub tapehub_url_draft: String,
    /// 设置界面 X-Api-Key 输入框的草稿（失焦 / 点击验证 / 关闭设置时提交）。
    pub tapehub_api_key_draft: String,
    /// 进行中的 TapeHub 连接测试（后台线程经 channel 回传结果）。
    pub tapehub_test: Option<mpsc::Receiver<Result<(), String>>>,
    tapehub_test_notify: bool,
    /// 进行中的 X-Api-Key 验证。
    pub tapehub_api_test: Option<mpsc::Receiver<Result<(), String>>>,
    next_health_poll: Option<Instant>,
    pub settings_path: Option<PathBuf>,
    pub favorites_path: Option<PathBuf>,
    /// 启动时设置 / 收藏文件存在但没被成功加载：下一次写入前先把原文件改名备份。
    settings_backup_pending: bool,
    favorites_backup_pending: bool,
}

/// 应用持久化的两类配置文件。
#[derive(Clone, Copy)]
enum ConfigFile {
    Settings,
    Favorites,
}

fn load_favorites(path: Option<&std::path::Path>) -> Loaded<FavoriteStore> {
    let Some(path) = path else {
        return Loaded::new(FavoriteStore::with_defaults());
    };
    match std::fs::read_to_string(path) {
        Ok(text) => match serde_json::from_str::<FavoriteStore>(
            text.strip_prefix('\u{feff}').unwrap_or(&text),
        ) {
            Ok(store) if store.version == crate::model::favorite::FAVORITE_STORE_VERSION => {
                Loaded::new(store)
            }
            Ok(_) => Loaded::recovered(
                FavoriteStore::with_defaults(),
                "收藏版本不受支持，已回退到默认收藏".to_owned(),
            ),
            Err(_) => Loaded::recovered(
                FavoriteStore::with_defaults(),
                "收藏文件损坏，已回退到默认收藏".to_owned(),
            ),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            Loaded::new(FavoriteStore::with_defaults())
        }
        Err(error) => Loaded::recovered(
            FavoriteStore::with_defaults(),
            format!(
                "收藏文件读取失败，已回退到默认收藏（{}；{error}）",
                path.display()
            ),
        ),
    }
}

fn candle_buffer_bytes(data: &Vec<crate::model::market::Candle>) -> usize {
    data.capacity()
        .saturating_mul(std::mem::size_of::<crate::model::market::Candle>())
}

fn add_data_usage(
    usage: &mut HashMap<*const Vec<crate::model::market::Candle>, usize>,
    data: &Arc<Vec<crate::model::market::Candle>>,
) {
    usage
        .entry(Arc::as_ptr(data))
        .or_insert_with(|| candle_buffer_bytes(data));
}

fn add_tab_data_usage(
    tab: &Tab,
    usage: &mut HashMap<*const Vec<crate::model::market::Candle>, usize>,
) {
    if let Some(applied) = &tab.applied {
        add_data_usage(usage, &applied.data);
    }
    if let Some(pending) = &tab.draft.pending_csv {
        add_data_usage(usage, &pending.candles);
    }
}

impl ChartHubApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let config_dir = directories::ProjectDirs::from("dev", "charthub", "ChartHub")
            .map(|dirs| dirs.config_dir().to_path_buf());
        let (settings_path, favorites_path, persist_note) = match &config_dir {
            Some(dir) => {
                let persist_note = std::fs::create_dir_all(dir)
                    .err()
                    .map(|error| format!("无法创建本地配置目录（{}；{error}）", dir.display()));
                (
                    Some(dir.join("settings.json")),
                    Some(dir.join("favorites.json")),
                    persist_note,
                )
            }
            None => (
                None,
                None,
                Some("无法确定本地配置目录，设置与收藏不会被持久化".to_owned()),
            ),
        };
        let loaded_settings = settings::load(settings_path.as_deref());
        let loaded_favorites = load_favorites(favorites_path.as_deref());
        let tapehub_status = TapeHubStatus::Checking;
        let settings = loaded_settings.value;

        let mut app = Self {
            egui_ctx: cc.egui_ctx.clone(),
            tabs: Vec::new(),
            active: 0,
            tab_scroll_x: 0.0,
            tab_view_width: 0.0,
            next_tab_id: 1,
            next_data_id: 1,
            ohlcv_budget_bytes: MAX_OHLCV_BYTES,
            favorites: loaded_favorites.value,
            favorites_query: String::new(),
            tapehub_status,
            tapehub_url_draft: settings.tapehub_url.clone(),
            tapehub_api_key_draft: settings.tapehub_api_key.clone(),
            tapehub_test: None,
            tapehub_test_notify: false,
            tapehub_api_test: None,
            next_health_poll: None,
            settings_sig: 0,
            settings,
            nav: NavMode::Charts,
            panel_collapsed: false,
            settings_open: false,
            focus_settings_btn: false,
            settings_btn_id: None,
            toasts: Vec::new(),
            pf_cache: HashMap::new(),
            pf_cache_order: VecDeque::new(),
            last_pf_error: None,
            dialog: None,
            next_csv_request_id: 1,
            market_tasks: HashMap::new(),
            next_market_request_id: 1,
            instrument_tasks: HashMap::new(),
            network_queue: VecDeque::new(),
            retiring_network_workers: Vec::new(),
            instrument_results: HashMap::new(),
            next_instrument_request_id: 1,
            settings_path,
            favorites_path,
            settings_backup_pending: loaded_settings.backup_pending,
            favorites_backup_pending: loaded_favorites.backup_pending,
        };
        app.settings_sig = app.settings_signature();
        app.bootstrap_tabs();
        for note in [loaded_settings.note, loaded_favorites.note, persist_note]
            .into_iter()
            .flatten()
        {
            app.push_toast(ToastKind::Info, "启动提示", Some(note));
        }
        app.start_tapehub_probe(false, true);
        app
    }

    fn bootstrap_tabs(&mut self) {
        let tab = self.new_tab_obj(DraftConfig::new());
        self.tabs.push(tab);
        self.active = 0;
    }

    fn new_tab_obj(&mut self, draft: DraftConfig) -> Tab {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        Tab::new(id, draft)
    }

    fn allocate_data_id(&mut self) -> u64 {
        let id = self.next_data_id;
        self.next_data_id = self.next_data_id.wrapping_add(1);
        id
    }

    fn would_exceed_data_budget(
        &self,
        tab_id: u64,
        new_data: &Arc<Vec<crate::model::market::Candle>>,
    ) -> bool {
        let mut usage = HashMap::new();
        for tab in &self.tabs {
            if tab.id != tab_id {
                add_tab_data_usage(tab, &mut usage);
            }
        }
        add_data_usage(&mut usage, new_data);
        usage
            .values()
            .fold(0usize, |total, bytes| total.saturating_add(*bytes))
            > self.ohlcv_budget_bytes
    }

    fn pf_cache_get(&mut self, key: &PfKey) -> Option<Arc<PointFigureResult>> {
        let result = self.pf_cache.get(key).cloned();
        if result.is_some() {
            self.pf_cache_order.retain(|cached| cached != key);
            self.pf_cache_order.push_back(key.clone());
        }
        result
    }

    fn pf_cache_insert(&mut self, key: PfKey, result: Arc<PointFigureResult>) {
        if !self.pf_cache.contains_key(&key) {
            while self.pf_cache.len() >= MAX_PF_CACHE_ENTRIES {
                let Some(oldest) = self.pf_cache_order.pop_front() else {
                    break;
                };
                self.pf_cache.remove(&oldest);
            }
        }
        self.pf_cache_order.retain(|cached| cached != &key);
        self.pf_cache_order.push_back(key.clone());
        self.pf_cache.insert(key, result);
    }

    // ------------------------------------------------------------------
    // 数据
    // ------------------------------------------------------------------

    /// 点数列结果（带缓存；数据代次或参数变化时才重新计算）。
    pub fn pf_result_for_active(&mut self) -> Option<Arc<PointFigureResult>> {
        let (data_id, data, box_value, reversal, precision, volume_number, volume_complete) = {
            let tab = &self.tabs[self.active];
            let applied = tab.applied.as_ref()?;
            if !matches!(
                applied.chart_type,
                ChartType::PointFigure | ChartType::VolumeNumber
            ) {
                return None;
            }
            (
                applied.data_id,
                applied.data.clone(),
                tab.pf.box_value,
                tab.pf.reversal,
                applied.precision,
                applied.chart_type == ChartType::VolumeNumber,
                applied.volume_complete,
            )
        };
        if volume_number && !volume_complete {
            self.last_pf_error = Some(PfError::MissingVolume.to_string());
            return None;
        }
        let key = PfKey {
            data_id,
            box_bits: box_value.to_bits(),
            reversal,
            precision,
        };
        self.tabs[self.active].pf.sync_view_key(key.clone());
        let cached_error = self.tabs[self.active]
            .pf
            .failed_calculation
            .as_ref()
            .filter(|(failed_key, _)| failed_key == &key)
            .map(|(_, error)| error.clone());
        if let Some(error) = cached_error {
            self.last_pf_error = Some(error);
            return None;
        }
        if let Some(hit) = self.pf_cache_get(&key) {
            self.tabs[self.active].pf.failed_calculation = None;
            self.last_pf_error = None;
            return Some(hit.clone());
        }
        match compute_point_figure(
            data.as_ref(),
            PointFigureParams {
                box_value,
                reversal,
            },
            precision,
        ) {
            Ok(result) => {
                let arc = Arc::new(result);
                self.pf_cache_insert(key, arc.clone());
                self.tabs[self.active].pf.failed_calculation = None;
                self.last_pf_error = None;
                Some(arc)
            }
            Err(e) => {
                let error = e.to_string();
                self.tabs[self.active].pf.failed_calculation = Some((key, error.clone()));
                self.last_pf_error = Some(error);
                None
            }
        }
    }

    // ------------------------------------------------------------------
    // 配置应用（草稿 → 已应用）
    // ------------------------------------------------------------------

    pub fn apply_config(&mut self, quiet: bool) -> Result<(), String> {
        let tab_id = self.tabs[self.active].id;
        let draft = self.tabs[self.active].draft.clone();
        if draft.pending_csv.is_some() {
            self.apply_csv_config(tab_id, draft, quiet)
        } else {
            self.start_market_fetch(draft, quiet)
        }
    }

    fn apply_csv_config(
        &mut self,
        tab_id: u64,
        draft: DraftConfig,
        quiet: bool,
    ) -> Result<(), String> {
        let Some(tab_index) = self.tabs.iter().position(|tab| tab.id == tab_id) else {
            return Err("目标标签已关闭".to_owned());
        };
        let csv = draft.pending_csv.as_ref().expect("CSV 分支必有数据");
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
        if !quiet {
            self.push_toast(ToastKind::Success, "已应用配置并绘图", None);
        }
        Ok(())
    }

    fn active_network_tasks(&self) -> usize {
        self.market_tasks.len() + self.instrument_tasks.len() + self.retiring_network_workers.len()
    }

    fn retire_network_worker(&mut self, worker: Option<JoinHandle<()>>) {
        if let Some(worker) = worker {
            self.retiring_network_workers.push(worker);
        }
    }

    fn poll_retiring_network_workers(&mut self) {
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
        match job {
            NetworkJob::Market { tab_id, mut task } => {
                let url = self.settings.tapehub_url.clone();
                let api_key = self.settings.tapehub_api_key.clone();
                let timeout_seconds = self.settings.tapehub_timeout_seconds;
                let request = task.request.clone();
                let ctx = self.egui_ctx.clone();
                let (tx, rx) = mpsc::channel();
                let worker = std::thread::spawn(move || {
                    let result = TapeHubHttpClient::new(url, &api_key)
                        .and_then(|client| client.fetch_candles(&request, timeout_seconds));
                    let _ = tx.send(result);
                    ctx.request_repaint();
                });
                task.worker = Some(worker);
                task.rx = Some(rx);
                self.market_tasks.insert(tab_id, *task);
            }
            NetworkJob::Resolve { tab_id, mut task } => {
                let url = self.settings.tapehub_url.clone();
                let api_key = self.settings.tapehub_api_key.clone();
                let query = task.query.clone();
                let ctx = self.egui_ctx.clone();
                let (tx, rx) = mpsc::channel();
                let worker = std::thread::spawn(move || {
                    let result = TapeHubHttpClient::new(url, &api_key)
                        .and_then(|client| client.resolve_instruments(&query));
                    let _ = tx.send(result);
                    ctx.request_repaint();
                });
                task.worker = Some(worker);
                task.rx = Some(rx);
                self.instrument_tasks.insert(tab_id, task);
            }
        }
    }

    fn pump_network_tasks(&mut self) {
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

    fn dispatch_network_job(&mut self, job: NetworkJob) {
        self.network_queue.push_back(job);
        self.pump_network_tasks();
    }

    fn cancel_tab_network_jobs(&mut self, tab_id: u64) {
        if let Some(mut task) = self.market_tasks.remove(&tab_id) {
            self.retire_network_worker(task.worker.take());
        }
        if let Some(mut task) = self.instrument_tasks.remove(&tab_id) {
            self.retire_network_worker(task.worker.take());
        }
        self.network_queue.retain(|job| job.tab_id() != tab_id);
    }

    fn cancel_instrument_job(&mut self, tab_id: u64) {
        if let Some(mut task) = self.instrument_tasks.remove(&tab_id) {
            self.retire_network_worker(task.worker.take());
        }
        self.network_queue
            .retain(|job| !matches!(job, NetworkJob::Resolve { tab_id: id, .. } if *id == tab_id));
    }

    fn start_market_fetch(&mut self, draft: DraftConfig, quiet: bool) -> Result<(), String> {
        let tab = &self.tabs[self.active];
        if tab.market_request.is_some() {
            return Err("当前标签已有行情请求进行中".to_owned());
        }
        let tab_id = tab.id;
        if let Some(message) = draft.confirmation_error() {
            let message = message.to_owned();
            if !quiet {
                self.push_toast(ToastKind::Error, "无法应用配置", Some(message.clone()));
            }
            return Err(message);
        }
        let request = build_bars_request(
            &draft.feed,
            draft.asset_type.expect("选择完整性已校验"),
            draft.segment,
            draft.exchange,
            &draft.code,
            draft.interval.expect("周期完整性已校验"),
            (draft.date_from, draft.date_to),
        )
        .map_err(|e| e.to_string());
        let request = match request {
            Ok(request) => request,
            Err(message) => {
                if !quiet {
                    self.push_toast(ToastKind::Error, "无法应用配置", Some(message.clone()));
                }
                return Err(message);
            }
        };
        self.tabs[self.active].csv_request = None;
        let request_id = self.next_market_request_id;
        self.next_market_request_id = self.next_market_request_id.wrapping_add(1);
        let task = MarketTask {
            request_id,
            draft,
            request: request.clone(),
            quiet,
            rx: None,
            worker: None,
        };
        self.tabs[self.active].market_request = Some(request_id);
        self.dispatch_network_job(NetworkJob::Market {
            tab_id,
            task: Box::new(task),
        });
        if !quiet {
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

    fn poll_market_tasks(&mut self) {
        let tab_ids: Vec<u64> = self.market_tasks.keys().copied().collect();
        for tab_id in tab_ids {
            let Some(task) = self.market_tasks.get(&tab_id) else {
                continue;
            };
            match task.rx.as_ref().expect("活动任务必有 receiver").try_recv() {
                Ok(result) => {
                    let mut task = self.market_tasks.remove(&tab_id).expect("任务刚刚仍存在");
                    self.retire_network_worker(task.worker.take());
                    self.finish_market_task(tab_id, task, result);
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    let mut task = self.market_tasks.remove(&tab_id).expect("任务刚刚仍存在");
                    self.retire_network_worker(task.worker.take());
                    self.clear_market_request(tab_id, task.request_id);
                    self.tapehub_status = TapeHubStatus::Offline;
                    if !task.quiet {
                        self.push_toast(ToastKind::Error, "行情后台任务异常退出", None);
                    }
                }
            }
        }
    }

    fn finish_market_task(
        &mut self,
        tab_id: u64,
        task: MarketTask,
        result: Result<TapeHubBars, TapeHubError>,
    ) {
        let Some(tab_index) = self.tabs.iter().position(|tab| tab.id == tab_id) else {
            return;
        };
        if self.tabs[tab_index].market_request != Some(task.request_id) {
            return;
        }
        self.tabs[tab_index].market_request = None;
        match result {
            Ok(result) => {
                self.tapehub_status = TapeHubStatus::Online;
                let request = task.request;
                let draft = task.draft;
                let chart_type = self.tabs[tab_index].draft.chart_type;
                let requested_provider = request.provider.clone();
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
                let loaded_at = chrono::DateTime::parse_from_rfc3339(&result.received_at)
                    .map(|time| time.timestamp())
                    .unwrap_or_else(|_| now_ts());
                let data = Arc::new(result.candles);
                if self.would_exceed_data_budget(tab_id, &data) {
                    if !task.quiet {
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
                    interval: draft.interval.expect("周期完整性已校验"),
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
                if !task.quiet {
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
                if !task.quiet {
                    self.push_toast(
                        ToastKind::Error,
                        "TapeHub 数据加载失败",
                        Some(format!("{} · {}", task.request.instrument, error)),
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
        let task = ResolveTask {
            request_id,
            query,
            rx: None,
            worker: None,
        };
        self.tabs[self.active].instrument_request = Some(request_id);
        self.dispatch_network_job(NetworkJob::Resolve { tab_id, task });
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

    fn poll_instrument_tasks(&mut self) {
        let tab_ids: Vec<u64> = self.instrument_tasks.keys().copied().collect();
        for tab_id in tab_ids {
            let Some(task) = self.instrument_tasks.get(&tab_id) else {
                continue;
            };
            match task.rx.as_ref().expect("活动任务必有 receiver").try_recv() {
                Ok(result) => {
                    let mut task = self
                        .instrument_tasks
                        .remove(&tab_id)
                        .expect("任务刚刚仍存在");
                    self.retire_network_worker(task.worker.take());
                    self.finish_instrument_task(tab_id, task, result);
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    let mut task = self
                        .instrument_tasks
                        .remove(&tab_id)
                        .expect("任务刚刚仍存在");
                    self.retire_network_worker(task.worker.take());
                    self.clear_instrument_request(tab_id, task.request_id);
                    self.tapehub_status = TapeHubStatus::Offline;
                    self.push_toast(ToastKind::Error, "品种查询后台任务异常退出", None);
                }
            }
        }
    }

    fn finish_instrument_task(
        &mut self,
        tab_id: u64,
        task: ResolveTask,
        result: Result<Vec<InstrumentCandidate>, TapeHubError>,
    ) {
        let Some(tab_index) = self.tabs.iter().position(|tab| tab.id == tab_id) else {
            return;
        };
        if self.tabs[tab_index].instrument_request != Some(task.request_id) {
            return;
        }
        self.tabs[tab_index].instrument_request = None;
        if self.tabs[tab_index].draft.code != task.query {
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

    // 标签页
    // ------------------------------------------------------------------

    /// 工具栏左中右切换控件：即时切换当前标签的图表类型。
    /// 草稿与已应用同步更新（数据不变，仅换渲染模式）；点数 / 量数视图
    /// 在下次绘制时按新模式重新计算并滚动到最新列。
    pub fn set_chart_type(&mut self, chart_type: ChartType) {
        let tab = &mut self.tabs[self.active];
        tab.draft.chart_type = chart_type;
        if let Some(applied) = tab.applied.as_mut() {
            applied.chart_type = chart_type;
        }
        tab.pf.data_id = None;
        tab.pf.scroll_to_latest = true;
    }

    pub fn can_create_tab(&self) -> bool {
        self.tabs.len() < MAX_TABS
    }

    pub fn new_tab(&mut self) {
        if !self.can_create_tab() {
            self.push_toast(
                ToastKind::Info,
                format!("标签数量已达上限（{MAX_TABS} 个）"),
                None,
            );
            return;
        }
        let tab = self.new_tab_obj(DraftConfig::new());
        self.tabs.insert(0, tab);
        self.active = 0;
        self.tab_scroll_x = 0.0;
    }

    pub fn close_tab(&mut self, index: usize) {
        if index >= self.tabs.len() || !self.tabs[index].can_close(self.tabs.len()) {
            return;
        }
        let is_only = self.tabs.len() == 1;
        let tab_id = self.tabs[index].id;
        self.cancel_tab_network_jobs(tab_id);
        self.instrument_results.remove(&tab_id);
        self.tabs.remove(index);
        if is_only {
            let tab = self.new_tab_obj(DraftConfig::new());
            self.tabs.push(tab);
            self.active = 0;
            return;
        }
        if self.active >= self.tabs.len() {
            self.active = self.tabs.len() - 1;
        } else if index < self.active {
            self.active -= 1;
        }
    }

    // ------------------------------------------------------------------
    // 收藏
    // ------------------------------------------------------------------

    pub fn toggle_favorite_current(&mut self) {
        let Some(applied) = self.tabs[self.active].applied.clone() else {
            self.push_toast(ToastKind::Info, "当前标签尚未应用配置", None);
            return;
        };
        if applied.source != SourceId::TapeHub {
            self.push_toast(ToastKind::Info, "本地文件不支持收藏", None);
            return;
        }
        let (Some(asset), Some(exchange)) = (applied.asset_type, applied.exchange) else {
            self.push_toast(ToastKind::Error, "收藏配置不完整", None);
            return;
        };
        let date =
            |date: Option<chrono::NaiveDate>| date.map(|date| date.format("%Y-%m-%d").to_string());
        let favorite = FavoriteItem {
            instrument: applied.display_code.clone(),
            provider: applied.provider.clone(),
            feed: applied
                .requested_provider
                .clone()
                .unwrap_or_else(|| DEFAULT_TAPEHUB_FEED.to_owned()),
            asset,
            segment: applied.segment,
            exchange,
            interval: applied.interval,
            date_from: date(applied.date_from),
            date_to: date(applied.date_to),
        };
        let describe = applied.name.clone();
        if self.favorites.toggle(favorite) {
            self.push_toast(ToastKind::Success, "已收藏", Some(describe));
        } else {
            self.push_toast(ToastKind::Info, "已取消收藏", Some(describe));
        }
        self.persist_favorites();
    }

    pub fn remove_favorite(&mut self, fav: &FavoriteItem) {
        let describe = fav.instrument.clone();
        self.favorites.remove(fav);
        self.persist_favorites();
        self.push_toast(ToastKind::Info, "已删除收藏", Some(describe));
    }

    /// 切换资产保留代码，只重置下级选择；无分段的资产直接使用 GLOBAL。
    pub fn select_data_asset(&mut self, asset: AssetType) {
        self.tabs[self.active].draft.select_asset(asset);
        self.clear_instrument_candidates();
    }

    /// 选择市场分段后，交易所仍需用户显式选择。
    pub fn select_segment(&mut self, segment: MarketSegment) {
        let tab = &mut self.tabs[self.active];
        if tab.draft.segment == Some(segment) {
            return;
        }
        tab.draft.segment = Some(segment);
        tab.draft.exchange = None;
        self.clear_instrument_candidates();
    }

    fn favorite_feed(fav: &FavoriteItem) -> Result<&'static str, String> {
        TAPEHUB_FEEDS
            .iter()
            .copied()
            .find(|feed| feed.eq_ignore_ascii_case(&fav.feed))
            .ok_or_else(|| fav.feed.clone())
    }

    pub fn load_favorite(&mut self, fav: &FavoriteItem) {
        let Some(symbol) = fav.symbol().map(str::to_owned) else {
            self.push_toast(ToastKind::Error, "收藏标准代码无效", None);
            return;
        };
        let (date_from, date_to) = match fav.date_range() {
            Ok(dates) => dates,
            Err(message) => {
                self.push_toast(ToastKind::Error, "收藏日期无效", Some(message));
                return;
            }
        };
        let feed = match Self::favorite_feed(fav) {
            Ok(feed) => feed,
            Err(feed) => {
                self.push_toast(ToastKind::Error, "收藏数据源不受支持", Some(feed));
                return;
            }
        };

        let tab_id = self.tabs[self.active].id;
        self.cancel_tab_network_jobs(tab_id);
        self.instrument_results.remove(&tab_id);
        let chart_type = self.tabs[self.active].draft.chart_type;
        let mut draft = DraftConfig::new();
        draft.feed = feed.to_owned();
        draft.chart_type = chart_type;
        draft.asset_type = Some(fav.asset);
        draft.segment = fav.segment;
        draft.exchange = Some(fav.exchange);
        draft.set_code(&symbol);
        draft.interval = Some(fav.interval);
        draft.date_from = date_from;
        draft.date_to = date_to;
        let tab = &mut self.tabs[self.active];
        tab.draft = draft;
        tab.market_request = None;
        tab.instrument_request = None;
        tab.csv_request = None;
        self.nav = NavMode::Charts;
        self.panel_collapsed = false;
        let _ = self.apply_config(false);
    }

    fn persist_favorites(&mut self) {
        let Some(path) = self.favorites_path.clone() else {
            return;
        };
        let result = serde_json::to_string_pretty(&self.favorites)
            .map_err(|e| e.to_string())
            .and_then(|text| {
                settings::write_config_file(&path, &text, self.favorites_backup_pending)
            });
        match result {
            Ok(backup) => self.config_file_written(backup, ConfigFile::Favorites),
            Err(e) => self.push_toast(ToastKind::Error, "收藏保存失败", Some(e)),
        }
    }

    /// 配置文件写入成功的收尾：解除待备份状态；这次真的做了备份时，提示旧数据去了哪里。
    /// 写入失败时不走到这里，待备份状态和（设置的）签名保持不变，下一次保存会重试。
    fn config_file_written(&mut self, backup: Option<PathBuf>, file: ConfigFile) {
        match file {
            ConfigFile::Settings => self.settings_backup_pending = false,
            ConfigFile::Favorites => self.favorites_backup_pending = false,
        }
        if let Some(backup) = backup {
            let (title, what) = match file {
                ConfigFile::Settings => ("原设置已备份", "设置文件"),
                ConfigFile::Favorites => ("原收藏已备份", "收藏文件"),
            };
            self.push_toast(
                ToastKind::Info,
                title,
                Some(format!(
                    "启动时未能加载的{what}已改名保存到 {}",
                    backup.display()
                )),
            );
        }
    }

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

    fn settings_signature(&self) -> u64 {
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
                self.settings_backup_pending,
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
    // 本地 CSV（后台线程执行对话框与 IO）
    // ------------------------------------------------------------------

    /// 本地数据导入：按格式弹出对应文件对话框。
    pub fn start_csv_import(&mut self, format: ImportFormat) {
        if self.dialog.is_some() {
            self.push_toast(ToastKind::Info, "已有文件对话框进行中", None);
            return;
        }
        let tab_id = self.tabs[self.active].id;
        let request_id = self.next_csv_request_id;
        self.next_csv_request_id = self.next_csv_request_id.wrapping_add(1);
        self.tabs[self.active].csv_request = Some(request_id);
        let (tx, rx) = mpsc::channel();
        self.dialog = Some(CsvImportTask {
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
                None => DialogOutcome::CsvPicked(Ok(None)),
                Some(path) => match crate::data::csv_io::load_import_file(&path, format) {
                    Ok(imported) => {
                        let filename = path
                            .file_name()
                            .map(|name| name.to_string_lossy().to_string())
                            .unwrap_or_else(|| "data.csv".to_owned());
                        DialogOutcome::CsvPicked(Ok(Some(PendingCsv {
                            filename,
                            candles: Arc::new(imported.candles),
                            time_precision: imported.time_precision,
                            code: imported.code,
                            name: imported.name,
                            interval: imported.interval,
                        })))
                    }
                    Err(e) => DialogOutcome::CsvPicked(Err(e.to_string())),
                },
            };
            let _ = tx.send(outcome);
            ctx.request_repaint();
        });
    }

    pub fn clear_pending_csv(&mut self) {
        let tab_id = self.tabs[self.active].id;
        self.cancel_instrument_job(tab_id);
        self.instrument_results.remove(&tab_id);
        self.tabs[self.active].reset_draft();
        self.push_toast(ToastKind::Info, "已清除", None);
    }

    fn process_dialogs(&mut self) {
        let Some(task) = self.dialog.take() else {
            return;
        };
        let CsvImportTask {
            tab_id,
            request_id,
            rx,
        } = task;
        match rx.try_recv() {
            Ok(DialogOutcome::CsvPicked(result)) => {
                let Some(tab_index) = self.tabs.iter().position(|tab| tab.id == tab_id) else {
                    return;
                };
                if self.tabs[tab_index].csv_request != Some(request_id) {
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
                        let draft = {
                            let tab = &mut self.tabs[tab_index];
                            tab.draft.pending_csv = Some(pending);
                            tab.draft.provider = ProviderKind::Local;
                            tab.draft.date_from = date_from;
                            tab.draft.date_to = date_to;
                            tab.draft.clone()
                        };
                        match self.apply_csv_config(tab_id, draft, true) {
                            Ok(()) => self.push_toast(
                                ToastKind::Success,
                                format!("已导入 {filename}"),
                                Some(format!("{rows} 行数据，已绘图")),
                            ),
                            Err(message) => {
                                self.tabs[tab_index].draft = previous_draft;
                                self.tabs[tab_index].csv_request = None;
                                self.push_toast(ToastKind::Error, "导入失败", Some(message));
                            }
                        }
                    }
                    Ok(None) => {
                        self.tabs[tab_index].csv_request = None;
                        self.push_toast(ToastKind::Info, "已取消选择文件", None);
                    }
                    Err(e) => {
                        self.tabs[tab_index].csv_request = None;
                        self.push_untrusted_toast(ToastKind::Error, "数据文件导入失败", e);
                    }
                }
            }
            Err(mpsc::TryRecvError::Empty) => {
                self.dialog = Some(CsvImportTask {
                    tab_id,
                    request_id,
                    rx,
                });
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id)
                    && tab.csv_request == Some(request_id)
                {
                    tab.csv_request = None;
                    self.push_toast(ToastKind::Error, "后台任务异常退出", None);
                }
            }
        }
    }

    // ------------------------------------------------------------------
    // TapeHub 连接测试与 API Key 验证（后台线程发 HTTP，channel 回传结果）
    // ------------------------------------------------------------------

    fn invalidate_tapehub_data_tasks(&mut self) {
        for (_, mut task) in std::mem::take(&mut self.market_tasks) {
            self.retire_network_worker(task.worker.take());
        }
        for (_, mut task) in std::mem::take(&mut self.instrument_tasks) {
            self.retire_network_worker(task.worker.take());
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
            self.start_tapehub_probe(false, true);
        }
        // 规范化结果回显到输入框（补协议、去尾斜杠）。
        self.tapehub_url_draft = self.settings.tapehub_url.clone();
    }

    pub fn start_tapehub_test(&mut self) {
        self.commit_tapehub_url();
        self.start_tapehub_probe(true, true);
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
        let (tx, rx) = mpsc::channel();
        self.tapehub_api_test = Some(rx);
        self.push_toast(ToastKind::Info, "正在验证 X-Api-Key", Some(url.clone()));
        std::thread::spawn(move || {
            let result = TapeHubHttpClient::new(url, &api_key)
                .and_then(|client| client.validate_api_key())
                .map_err(|e| e.to_string());
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }

    fn start_tapehub_probe(&mut self, notify: bool, show_checking: bool) {
        self.next_health_poll = None;
        if show_checking {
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
        let (tx, rx) = mpsc::channel();
        self.tapehub_test = Some(rx);
        self.tapehub_test_notify = notify;
        if notify {
            self.push_toast(ToastKind::Info, "正在测试 TapeHub 连接", Some(url.clone()));
        }
        std::thread::spawn(move || {
            let result = crate::data::tapehub_http::ping_blocking(&url).map_err(|e| e.to_string());
            let _ = tx.send(result);
            ctx.request_repaint();
        });
    }

    fn poll_tapehub_test(&mut self) {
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

    fn poll_tapehub_api_test(&mut self) {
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

    fn schedule_health_poll(&mut self) {
        self.next_health_poll = None;
        let seconds = self.settings.tapehub_health_poll_seconds;
        if seconds == 0 || self.settings.tapehub_url.trim().is_empty() {
            return;
        }
        let wait = Duration::from_secs(seconds);
        self.next_health_poll = Some(Instant::now() + wait);
        self.egui_ctx.request_repaint_after(wait);
    }

    fn poll_health_poll(&mut self) {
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
        self.start_tapehub_probe(false, false);
    }

    // ------------------------------------------------------------------
    // Toast
    // ------------------------------------------------------------------

    /// 调用方必须确保标题和正文可信；此处只限长，不做可能破坏本地文案的子串替换。
    pub fn push_toast(&mut self, kind: ToastKind, title: impl Into<String>, body: Option<String>) {
        self.toasts.push(Toast {
            kind,
            title: crate::data::truncate_utf8_with_note(&title.into(), MAX_TOAST_TITLE_BYTES),
            body: body
                .map(|body| crate::data::truncate_utf8_with_note(&body, MAX_TOAST_BODY_BYTES)),
            born: Instant::now(),
            ttl: Duration::from_secs(4),
        });
        let overflow = self.toasts.len().saturating_sub(5);
        if overflow > 0 {
            self.toasts.drain(0..overflow);
        }
    }

    /// 标题必须是本地固定文案，正文按外部输入处理；短 Key 命中时隐藏整条正文。
    fn push_untrusted_toast(&mut self, kind: ToastKind, title: impl Into<String>, body: String) {
        let body = crate::data::sanitize_untrusted_text(&body, &self.settings.tapehub_api_key);
        self.push_toast(kind, title, Some(body));
    }
}

impl eframe::App for ChartHubApp {
    // egui 0.37：App::update 更名为 App::ui，直接接收根 Ui；
    // 面板（egui::Panel）也改为在 Ui 内部显示。
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        self.process_dialogs();
        self.poll_tapehub_test();
        self.poll_tapehub_api_test();
        self.poll_health_poll();
        self.poll_market_tasks();
        self.poll_instrument_tasks();
        self.pump_network_tasks();

        let esc = ctx.input(|i| i.key_pressed(egui::Key::Escape));
        if esc && self.settings_open {
            self.close_settings();
        }

        navigation::show(self, ui);
        match self.nav {
            NavMode::Charts => chart_config::show(self, ui),
            NavMode::Favorites => favorites_ui::show(self, ui),
        }
        workspace::show(self, ui);

        if self.settings_open {
            settings_dialog::show(self, &ctx);
        }
        widgets::draw_toasts(&ctx, &mut self.toasts);

        // 关闭设置后焦点返回设置按钮。
        if self.focus_settings_btn {
            self.focus_settings_btn = false;
            if let Some(id) = self.settings_btn_id {
                ctx.memory_mut(|mem| mem.request_focus(id));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_app() -> ChartHubApp {
        ChartHubApp {
            egui_ctx: egui::Context::default(),
            tabs: vec![
                Tab::new(1, DraftConfig::new()),
                Tab::new(2, DraftConfig::new()),
            ],
            active: 0,
            tab_scroll_x: 0.0,
            tab_view_width: 0.0,
            next_tab_id: 3,
            next_data_id: 1,
            ohlcv_budget_bytes: MAX_OHLCV_BYTES,
            favorites: FavoriteStore::default(),
            favorites_query: String::new(),
            tapehub_status: TapeHubStatus::Offline,
            settings: Settings::default(),
            settings_sig: 0,
            nav: NavMode::Charts,
            panel_collapsed: false,
            settings_open: false,
            focus_settings_btn: false,
            settings_btn_id: None,
            toasts: Vec::new(),
            pf_cache: HashMap::new(),
            pf_cache_order: VecDeque::new(),
            last_pf_error: None,
            dialog: None,
            next_csv_request_id: 1,
            market_tasks: HashMap::new(),
            next_market_request_id: 1,
            instrument_tasks: HashMap::new(),
            network_queue: VecDeque::new(),
            retiring_network_workers: Vec::new(),
            instrument_results: HashMap::new(),
            next_instrument_request_id: 1,
            tapehub_url_draft: String::new(),
            tapehub_api_key_draft: String::new(),
            tapehub_test: None,
            tapehub_test_notify: false,
            tapehub_api_test: None,
            next_health_poll: None,
            settings_path: None,
            favorites_path: None,
            settings_backup_pending: false,
            favorites_backup_pending: false,
        }
    }

    fn run_chart_config_ui(
        app: &mut ChartHubApp,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 800.0),
                )),
                events,
                ..Default::default()
            },
            |ui| chart_config::show(app, ui),
        );
        output.textures_delta.clear();
        output
    }

    fn run_workspace_ui(app: &mut ChartHubApp, ctx: &egui::Context, events: Vec<egui::Event>) {
        let mut output = ctx.run_ui(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 800.0),
                )),
                events,
                ..Default::default()
            },
            |ui| workspace::show(app, ui),
        );
        output.textures_delta.clear();
    }

    fn click_events(pos: egui::Pos2) -> Vec<egui::Event> {
        vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: true,
                modifiers: egui::Modifiers::default(),
            },
            egui::Event::PointerButton {
                pos,
                button: egui::PointerButton::Primary,
                pressed: false,
                modifiers: egui::Modifiers::default(),
            },
        ]
    }

    fn text_center(
        output: &egui::FullOutput,
        predicate: impl Fn(&str) -> bool,
    ) -> Option<egui::Pos2> {
        output
            .shapes
            .iter()
            .find_map(|clipped| match &clipped.shape {
                egui::Shape::Text(text) if predicate(text.galley.text()) => {
                    Some(text.pos + text.galley.size() * 0.5)
                }
                _ => None,
            })
    }

    fn pending_csv(code: &str) -> PendingCsv {
        PendingCsv {
            filename: format!("{code}.csv"),
            candles: Arc::new(vec![crate::model::market::Candle {
                time: 1_717_372_800,
                open: 10.0,
                high: 11.0,
                low: 9.0,
                close: 10.5,
                volume: Some(100.0),
            }]),
            time_precision: crate::model::market::TimePrecision::DateTime,
            code: code.to_owned(),
            name: None,
            interval: crate::model::market::IntervalId::D1,
        }
    }

    fn apply_local_chart(app: &mut ChartHubApp, tab_id: u64, code: &str) {
        let mut draft = DraftConfig::new();
        draft.pending_csv = Some(pending_csv(code));
        let index = app.tabs.iter().position(|tab| tab.id == tab_id).unwrap();
        app.tabs[index].draft = draft.clone();
        app.apply_csv_config(tab_id, draft, true).unwrap();
    }

    fn tapehub_draft() -> DraftConfig {
        let mut draft = DraftConfig::new();
        draft.asset_type = Some(AssetType::Stock);
        draft.segment = Some(MarketSegment::CnStock);
        draft.exchange = Some(crate::model::market::Exchange::Sse);
        draft.code = "600519".to_owned();
        draft.interval = Some(crate::model::market::IntervalId::D1);
        draft.date_from = chrono::NaiveDate::from_ymd_opt(2026, 1, 1);
        draft.date_to = chrono::NaiveDate::from_ymd_opt(2026, 1, 2);
        draft
    }

    fn market_task(request_id: u64) -> MarketTask {
        let (_tx, rx) = mpsc::channel();
        MarketTask {
            request_id,
            draft: DraftConfig::new(),
            request: BarsRequest {
                provider: "auto".to_owned(),
                asset_type: "stock".to_owned(),
                instrument: "CN-SSE-600519".to_owned(),
                interval: "P1D".to_owned(),
                start: "2026-01-01T00:00:00+08:00".to_owned(),
                end: "2026-01-02T00:00:00+08:00".to_owned(),
            },
            quiet: true,
            rx: Some(rx),
            worker: None,
        }
    }

    fn market_job(request_id: u64) -> MarketTask {
        let mut task = market_task(request_id);
        task.rx = None;
        task
    }

    fn resolve_job(request_id: u64) -> ResolveTask {
        ResolveTask {
            request_id,
            query: "600519".to_owned(),
            rx: None,
            worker: None,
        }
    }

    fn fill_network_slots(app: &mut ChartHubApp) {
        for id in 1..=MAX_NETWORK_TASKS as u64 {
            if id as usize > app.tabs.len() {
                app.tabs.push(Tab::new(id, DraftConfig::new()));
            }
            let index = app.tabs.iter().position(|tab| tab.id == id).unwrap();
            app.tabs[index].market_request = Some(id);
            app.market_tasks.insert(id, market_task(id));
        }
        assert_eq!(app.active_network_tasks(), MAX_NETWORK_TASKS);
    }

    fn queue_csv(app: &mut ChartHubApp, tab_id: u64, request_id: u64, pending: PendingCsv) {
        let (tx, rx) = mpsc::channel();
        tx.send(DialogOutcome::CsvPicked(Ok(Some(pending))))
            .unwrap();
        app.dialog = Some(CsvImportTask {
            tab_id,
            request_id,
            rx,
        });
    }

    fn queued_market_provider(app: &ChartHubApp, tab_id: u64) -> Option<&str> {
        app.network_queue.iter().find_map(|job| match job {
            NetworkJob::Market { tab_id: id, task } if *id == tab_id => {
                Some(task.request.provider.as_str())
            }
            _ => None,
        })
    }

    #[test]
    fn csv_result_applies_to_originating_tab_after_active_tab_changes() {
        let mut app = test_app();
        app.tabs[0].csv_request = Some(9);
        app.active = 1;
        queue_csv(&mut app, 1, 9, pending_csv("LOCAL-A"));

        app.process_dialogs();

        let applied = app.tabs[0].applied.as_ref().unwrap();
        assert_eq!(applied.source, SourceId::LocalCsv);
        assert_eq!(applied.display_code, "LOCAL-A");
        assert!(app.tabs[1].applied.is_none());
        assert!(app.tabs[0].csv_request.is_none());
    }

    #[test]
    fn stale_csv_result_is_ignored() {
        let mut app = test_app();
        queue_csv(&mut app, 1, 9, pending_csv("STALE"));

        app.process_dialogs();

        assert!(app.tabs[0].applied.is_none());
        assert!(app.tabs[0].draft.pending_csv.is_none());
    }

    #[test]
    fn csv_result_for_closed_tab_is_ignored() {
        let mut app = test_app();
        app.tabs.remove(0);
        queue_csv(&mut app, 1, 9, pending_csv("CLOSED"));

        app.process_dialogs();

        assert!(app.tabs[0].applied.is_none());
        assert!(app.tabs[0].draft.pending_csv.is_none());
    }

    #[test]
    fn new_market_request_invalidates_pending_csv_result() {
        use std::io::{Read, Write};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 8192];
            let _ = stream.read(&mut buffer).unwrap();
            stream
                .write_all(b"HTTP/1.1 500 Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .unwrap();
        });
        let mut app = test_app();
        app.settings.tapehub_url = url;
        app.tabs[0].csv_request = Some(9);

        app.start_market_fetch(tapehub_draft(), true).unwrap();
        assert!(app.tabs[0].csv_request.is_none());
        queue_csv(&mut app, 1, 9, pending_csv("STALE"));
        app.process_dialogs();
        assert!(app.tabs[0].draft.pending_csv.is_none());
        assert!(app.tabs[0].applied.is_none());

        server.join().unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !app.market_tasks.is_empty() && Instant::now() < deadline {
            app.poll_market_tasks();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(app.market_tasks.is_empty());
    }

    #[test]
    fn local_import_invalidates_old_market_response() {
        let mut app = test_app();
        app.tabs[0].market_request = Some(7);
        app.market_tasks.insert(1, market_task(7));
        let mut draft = DraftConfig::new();
        draft.pending_csv = Some(pending_csv("LOCAL"));

        app.apply_csv_config(1, draft, true).unwrap();

        assert!(app.tabs[0].market_request.is_none());
        assert!(!app.market_tasks.contains_key(&1));
        let old_response = TapeHubBars {
            instrument: "CN-SSE-600519".to_owned(),
            provider: "akshare".to_owned(),
            variant: "akshare".to_owned(),
            received_at: "2026-01-01T00:00:00+08:00".to_owned(),
            partial: false,
            warnings: Vec::new(),
            candles: Vec::new(),
        };
        app.finish_market_task(1, market_task(7), Ok(old_response));
        assert_eq!(
            app.tabs[0].applied.as_ref().unwrap().source,
            SourceId::LocalCsv
        );
        assert_eq!(app.tabs[0].applied.as_ref().unwrap().display_code, "LOCAL");
    }

    #[test]
    fn data_budget_counts_shared_arc_once_and_allows_exact_limit() {
        let mut app = test_app();
        apply_local_chart(&mut app, 1, "SHARED");
        let tab = &app.tabs[0];
        let applied = tab.applied.as_ref().unwrap();
        let pending = tab.draft.pending_csv.as_ref().unwrap();
        assert!(Arc::ptr_eq(&applied.data, &pending.candles));

        let mut usage = HashMap::new();
        add_tab_data_usage(tab, &mut usage);
        let bytes = candle_buffer_bytes(&applied.data);
        assert_eq!(usage.len(), 1);
        assert_eq!(usage.values().copied().sum::<usize>(), bytes);

        app.ohlcv_budget_bytes = bytes;
        assert!(!app.would_exceed_data_budget(1, &applied.data));
        app.ohlcv_budget_bytes = bytes - 1;
        assert!(app.would_exceed_data_budget(1, &applied.data));
    }

    #[test]
    fn tapehub_over_budget_keeps_old_chart() {
        let mut app = test_app();
        apply_local_chart(&mut app, 1, "OLD");
        apply_local_chart(&mut app, 2, "OTHER");
        app.ohlcv_budget_bytes = candle_buffer_bytes(&app.tabs[1].applied.as_ref().unwrap().data);
        app.tabs[0].market_request = Some(7);
        let mut task = market_task(7);
        task.quiet = false;
        let result = TapeHubBars {
            instrument: "CN-SSE-600519".to_owned(),
            provider: "akshare".to_owned(),
            variant: "akshare".to_owned(),
            received_at: "2026-01-01T00:00:00+08:00".to_owned(),
            partial: false,
            warnings: Vec::new(),
            candles: pending_csv("NEW").candles.as_ref().clone(),
        };

        app.finish_market_task(1, task, Ok(result));

        assert_eq!(app.tabs[0].applied.as_ref().unwrap().display_code, "OLD");
        assert!(app.tabs[0].market_request.is_none());
        assert_eq!(app.tapehub_status, TapeHubStatus::Online);
        assert!(
            app.toasts
                .iter()
                .any(|toast| toast.title == "行情数据未应用")
        );
    }

    #[test]
    fn csv_over_budget_restores_previous_draft() {
        let mut app = test_app();
        apply_local_chart(&mut app, 1, "OLD");
        apply_local_chart(&mut app, 2, "OTHER");
        app.ohlcv_budget_bytes = candle_buffer_bytes(&app.tabs[1].applied.as_ref().unwrap().data);
        app.tabs[0].csv_request = Some(9);
        queue_csv(&mut app, 1, 9, pending_csv("NEW"));

        app.process_dialogs();

        assert_eq!(app.tabs[0].applied.as_ref().unwrap().display_code, "OLD");
        assert_eq!(
            app.tabs[0].draft.pending_csv.as_ref().unwrap().filename,
            "OLD.csv"
        );
        assert!(app.tabs[0].csv_request.is_none());
        assert!(app.toasts.iter().any(|toast| toast.title == "导入失败"));
    }

    #[test]
    fn closing_tab_releases_data_budget() {
        let mut app = test_app();
        apply_local_chart(&mut app, 1, "OLD");
        apply_local_chart(&mut app, 2, "OTHER");
        app.ohlcv_budget_bytes = candle_buffer_bytes(&app.tabs[1].applied.as_ref().unwrap().data);
        let new_data = pending_csv("NEW").candles;
        assert!(app.would_exceed_data_budget(1, &new_data));

        app.close_tab(1);

        assert!(!app.would_exceed_data_budget(1, &new_data));
    }

    #[test]
    fn market_requests_use_each_tabs_own_feed() {
        let mut app = test_app();
        fill_network_slots(&mut app);
        app.tabs.push(Tab::new(9, tapehub_draft()));
        app.tabs.push(Tab::new(10, tapehub_draft()));

        app.tabs[8].draft.feed = "tqsdk".to_owned();
        app.active = 8;
        let draft = app.tabs[8].draft.clone();
        app.start_market_fetch(draft, true).unwrap();

        app.tabs[9].draft.feed = "tiingo".to_owned();
        app.active = 9;
        let draft = app.tabs[9].draft.clone();
        app.start_market_fetch(draft, true).unwrap();

        assert_eq!(queued_market_provider(&app, 9), Some("tqsdk"));
        assert_eq!(queued_market_provider(&app, 10), Some("tiingo"));
        assert_eq!(app.tabs[8].draft.feed, "tqsdk");
        assert_eq!(app.tabs[9].draft.feed, "tiingo");
    }

    #[test]
    fn favorite_restore_only_changes_current_tab_feed() {
        let mut app = test_app();
        fill_network_slots(&mut app);
        app.tabs.push(Tab::new(9, DraftConfig::new()));
        app.tabs[1].draft.feed = "tiingo".to_owned();
        app.active = 8;
        let mut favorite = FavoriteStore::with_defaults().items.remove(0);
        favorite.feed = "tqsdk".to_owned();

        app.load_favorite(&favorite);

        assert_eq!(app.tabs[8].draft.feed, "tqsdk");
        assert_eq!(app.tabs[1].draft.feed, "tiingo");
        assert_eq!(queued_market_provider(&app, 9), Some("tqsdk"));
    }

    #[test]
    fn network_queue_preserves_fifo_across_job_types() {
        let mut app = test_app();
        fill_network_slots(&mut app);
        app.tabs.push(Tab::new(9, DraftConfig::new()));
        app.tabs.push(Tab::new(10, DraftConfig::new()));
        app.tabs[8].market_request = Some(9);
        app.tabs[9].instrument_request = Some(10);

        app.dispatch_network_job(NetworkJob::Market {
            tab_id: 9,
            task: Box::new(market_job(9)),
        });
        app.dispatch_network_job(NetworkJob::Resolve {
            tab_id: 10,
            task: resolve_job(10),
        });

        assert_eq!(app.network_queue.len(), 2);
        assert_eq!(app.network_queue.pop_front().unwrap().tab_id(), 9);
        assert_eq!(app.network_queue.pop_front().unwrap().tab_id(), 10);
    }

    #[test]
    fn queued_job_starts_only_after_a_slot_is_freed() {
        use std::io::{Read, Write};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.set_nonblocking(true).unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let mut app = test_app();
        app.settings.tapehub_url = url;
        fill_network_slots(&mut app);
        app.tabs.push(Tab::new(9, DraftConfig::new()));
        app.tabs[8].market_request = Some(9);
        app.dispatch_network_job(NetworkJob::Market {
            tab_id: 9,
            task: Box::new(market_job(9)),
        });
        assert_eq!(app.network_queue.len(), 1);
        assert!(listener.accept().is_err());

        listener.set_nonblocking(false).unwrap();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 8192];
            let _ = stream.read(&mut buffer).unwrap();
            stream
                .write_all(b"HTTP/1.1 500 Error\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .unwrap();
        });
        app.market_tasks.remove(&1);
        app.tabs[0].market_request = None;
        app.pump_network_tasks();

        assert!(app.network_queue.is_empty());
        assert!(app.market_tasks.contains_key(&9));
        assert_eq!(app.active_network_tasks(), MAX_NETWORK_TASKS);
        server.join().unwrap();
    }

    #[test]
    fn cancelled_worker_keeps_slot_until_it_exits() {
        let mut app = test_app();
        fill_network_slots(&mut app);
        let (result_tx, result_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let worker = std::thread::spawn(move || {
            let _ = release_rx.recv_timeout(Duration::from_secs(2));
            drop(result_tx);
        });
        let mut task = market_task(7);
        task.rx = Some(result_rx);
        task.worker = Some(worker);
        app.market_tasks.insert(1, task);

        app.cancel_tab_network_jobs(1);
        assert!(!app.market_tasks.contains_key(&1));
        assert_eq!(app.retiring_network_workers.len(), 1);
        assert_eq!(app.active_network_tasks(), MAX_NETWORK_TASKS);

        app.tabs.push(Tab::new(9, DraftConfig::new()));
        app.tabs[8].market_request = Some(9);
        app.dispatch_network_job(NetworkJob::Market {
            tab_id: 9,
            task: Box::new(market_job(9)),
        });
        assert_eq!(app.network_queue.len(), 1);
        app.tabs[8].market_request = None;
        app.pump_network_tasks();
        assert_eq!(app.network_queue.len(), 1, "退出中的线程仍占槽位");

        release_tx.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !app.retiring_network_workers.is_empty() && Instant::now() < deadline {
            app.poll_retiring_network_workers();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(app.retiring_network_workers.is_empty());
        assert_eq!(app.active_network_tasks(), MAX_NETWORK_TASKS - 1);

        app.pump_network_tasks();
        assert!(app.network_queue.is_empty(), "线程退出后队列继续推进");
    }

    #[test]
    fn close_tab_removes_queued_network_jobs() {
        let mut app = test_app();
        app.network_queue.push_back(NetworkJob::Market {
            tab_id: 1,
            task: Box::new(market_job(9)),
        });
        app.network_queue.push_back(NetworkJob::Resolve {
            tab_id: 2,
            task: resolve_job(10),
        });

        app.close_tab(0);

        assert_eq!(app.network_queue.len(), 1);
        assert_eq!(app.network_queue[0].tab_id(), 2);
    }

    #[test]
    fn url_change_invalidates_all_old_data_tasks() {
        use std::io::{Read, Write};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 2048];
            let _ = stream.read(&mut buffer).unwrap();
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .unwrap();
        });

        let mut app = test_app();
        app.settings.tapehub_url = "http://127.0.0.1:1".to_owned();
        app.tapehub_url_draft = url;
        app.tabs[0].market_request = Some(7);
        app.market_tasks.insert(1, market_task(7));
        app.tabs[1].instrument_request = Some(9);
        let (_tx, rx) = mpsc::channel();
        app.instrument_tasks.insert(
            2,
            ResolveTask {
                request_id: 9,
                query: "600519".to_owned(),
                rx: Some(rx),
                worker: None,
            },
        );
        app.instrument_results.insert(2, Vec::new());
        app.network_queue.push_back(NetworkJob::Market {
            tab_id: 2,
            task: Box::new(market_job(11)),
        });

        app.commit_tapehub_url();

        assert!(app.market_tasks.is_empty());
        assert!(app.instrument_tasks.is_empty());
        assert!(app.network_queue.is_empty());
        assert!(app.instrument_results.is_empty());
        assert!(app.tabs.iter().all(|tab| tab.market_request.is_none()));
        assert!(app.tabs.iter().all(|tab| tab.instrument_request.is_none()));

        let stale = TapeHubBars {
            instrument: "CN-SSE-600519".to_owned(),
            provider: "akshare".to_owned(),
            variant: "akshare".to_owned(),
            received_at: "2026-01-01T00:00:00+08:00".to_owned(),
            partial: false,
            warnings: Vec::new(),
            candles: Vec::new(),
        };
        app.finish_market_task(1, market_task(7), Ok(stale));
        assert!(app.tabs[0].applied.is_none());
        server.join().unwrap();
    }

    #[test]
    fn new_tab_inserts_left_and_preserves_task_identity() {
        let mut app = test_app();
        app.tabs[0].csv_request = Some(9);
        app.tab_scroll_x = 50.0;
        queue_csv(&mut app, 1, 9, pending_csv("OLD-TAB"));

        app.new_tab();

        assert_eq!(app.active, 0);
        assert_eq!(app.tab_scroll_x, 0.0);
        assert_eq!(
            app.tabs.iter().map(|tab| tab.id).collect::<Vec<_>>(),
            vec![3, 1, 2]
        );

        app.process_dialogs();
        assert!(app.tabs[0].applied.is_none());
        assert_eq!(
            app.tabs[1].applied.as_ref().unwrap().display_code,
            "OLD-TAB"
        );
    }

    #[test]
    fn new_tab_allows_ninety_nine_and_enforces_limit() {
        let mut app = test_app();
        for expected in 3..=MAX_TABS {
            app.new_tab();
            assert_eq!(app.tabs.len(), expected);
        }
        assert_eq!(app.active, 0);
        assert_eq!(app.tabs[0].id, 99);

        app.new_tab();

        assert_eq!(app.tabs.len(), MAX_TABS);
        assert!(
            app.toasts
                .last()
                .is_some_and(|toast| toast.title.contains("99"))
        );
    }

    #[test]
    fn new_tab_button_recovers_after_close() {
        let mut app = test_app();
        for _ in app.tabs.len()..MAX_TABS {
            app.new_tab();
        }
        assert!(!app.can_create_tab());

        app.close_tab(0);
        assert!(app.can_create_tab());

        app.new_tab();
        assert!(!app.can_create_tab());
        assert_eq!(app.tabs.len(), MAX_TABS);
    }

    #[test]
    fn market_finish_uses_current_chart_type_on_originating_tab() {
        let mut app = test_app();
        let mut task = market_task(41);
        task.draft = tapehub_draft();
        task.draft.chart_type = ChartType::Candlestick;
        app.tabs[1].draft = task.draft.clone();
        app.tabs[1].market_request = Some(41);
        app.active = 1;
        app.set_chart_type(ChartType::VolumeNumber);
        app.active = 0;

        app.finish_market_task(
            2,
            task,
            Ok(TapeHubBars {
                instrument: "CN-SSE-600519".to_owned(),
                provider: "test".to_owned(),
                variant: "test".to_owned(),
                received_at: "2026-11-23T22:05:00+08:00".to_owned(),
                partial: false,
                warnings: Vec::new(),
                candles: vec![crate::model::market::Candle {
                    time: 1_717_372_800,
                    open: 10.0,
                    high: 11.0,
                    low: 9.0,
                    close: 10.5,
                    volume: Some(100.0),
                }],
            }),
        );

        assert_eq!(app.tabs[1].draft.chart_type, ChartType::VolumeNumber);
        assert_eq!(
            app.tabs[1].applied.as_ref().unwrap().chart_type,
            ChartType::VolumeNumber
        );
        assert!(app.tabs[0].applied.is_none());
        assert!(app.tabs[1].market_request.is_none());
    }

    #[test]
    fn code_edit_undo_history_is_isolated_by_tab() {
        let mut app = test_app();
        app.tabs[1].draft.code = "AU".to_owned();
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        // 固定坐标：左侧面板「品种代码」代码输入框（实测矩形约 x 10..243、y 80..102）。
        // 本测试只绘制 chart_config，没有导航栏（68），左面板（宽 280、内边距 10）
        // 从 x = 0 起算；y 由代码框上方的标题行、分节线和小节标题堆叠决定。
        // 失效时重新定位：固定 x = 120 沿 y 逐点点击，取 focused() 非空的区间。
        let edit_pos = egui::pos2(120.0, 85.0);

        run_chart_config_ui(&mut app, &ctx, Vec::new());
        run_chart_config_ui(&mut app, &ctx, click_events(edit_pos));
        let tab_a_focus = ctx
            .memory(|memory| memory.focused())
            .expect("A 代码框应聚焦（点击坐标可能因布局变化而过期）");
        run_chart_config_ui(&mut app, &ctx, vec![egui::Event::Text("600519".to_owned())]);
        assert_eq!(app.tabs[0].draft.code, "600519");

        app.active = 1;
        run_chart_config_ui(&mut app, &ctx, Vec::new());
        run_chart_config_ui(&mut app, &ctx, click_events(edit_pos));
        let tab_b_focus = ctx
            .memory(|memory| memory.focused())
            .expect("B 代码框应聚焦（点击坐标可能因布局变化而过期）");
        assert_ne!(tab_a_focus, tab_b_focus);
        run_chart_config_ui(
            &mut app,
            &ctx,
            vec![egui::Event::Key {
                key: egui::Key::Z,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::CTRL,
            }],
        );

        assert_eq!(app.tabs[1].draft.code, "AU");
        assert_eq!(app.tabs[0].draft.code, "600519");
    }

    #[test]
    fn box_edit_undo_history_is_isolated_by_tab() {
        let mut app = test_app();
        app.tabs[1].pf.box_input = "0.25".to_owned();
        app.tabs[1].pf.update_box_from_input();
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        // edit_pos 先取占位值，命中后由扫描覆盖。扫描固定 y = 115：本测试只绘制
        // workspace，y = 标签栏 34 + 摘要栏 62 + 工具栏 38 / 2，即模式行垂直中线
        // （「格值」输入框实测 y 103..125）。x 在 160..=360 内每 20 取一点，命中
        // 「格值」输入框（实测 x 138.4..202.4）即聚焦；x 取决于其前方三个图表类型
        // 按钮、分隔线和「格值」文字的宽度。标签栏 / 摘要栏 / 工具栏高度或字体
        // 变化都会让它失效。失效时重新定位：把扫描扩成沿 y 逐行、沿 x 逐列点击，
        // 或打印 read_response(id).rect。
        let mut edit_pos = egui::pos2(0.0, 115.0);
        let mut tab_a_focus = None;

        run_workspace_ui(&mut app, &ctx, Vec::new());
        for x in (160..=360).step_by(20) {
            // 候选点：模式行中线上从左向右取的 x。
            let candidate = egui::pos2(x as f32, 115.0);
            run_workspace_ui(&mut app, &ctx, click_events(candidate));
            if let Some(id) = ctx.memory(|memory| memory.focused()) {
                edit_pos = candidate;
                tab_a_focus = Some(id);
                break;
            }
        }
        let tab_a_focus = tab_a_focus.expect("A 格值框应聚焦（点击坐标可能因布局变化而过期）");
        run_workspace_ui(&mut app, &ctx, vec![egui::Event::Text("0.5".to_owned())]);
        assert_eq!(app.tabs[0].pf.box_input, "0.5");

        app.active = 1;
        run_workspace_ui(&mut app, &ctx, Vec::new());
        run_workspace_ui(&mut app, &ctx, click_events(edit_pos));
        let tab_b_focus = ctx
            .memory(|memory| memory.focused())
            .expect("B 格值框应聚焦（点击坐标可能因布局变化而过期）");
        assert_ne!(tab_a_focus, tab_b_focus);
        run_workspace_ui(
            &mut app,
            &ctx,
            vec![egui::Event::Key {
                key: egui::Key::Z,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::CTRL,
            }],
        );

        assert_eq!(app.tabs[1].pf.box_input, "0.25");
        assert_eq!(app.tabs[0].pf.box_input, "0.5");
    }

    #[test]
    fn calendar_month_state_is_isolated_by_tab() {
        let mut app = test_app();
        app.tabs[0].draft.date_from = chrono::NaiveDate::from_ymd_opt(2026, 1, 15);
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);

        let output = run_chart_config_ui(&mut app, &ctx, Vec::new());
        let row =
            text_center(&output, |text| text.starts_with("开始日期")).expect("应绘制开始日期");
        // 固定 x = 120：「开始日期」日历行（左面板内容宽度的整行，行末 22 宽为清除区）。
        // 本测试只绘制 chart_config，没有导航栏（68），左面板（宽 280）从 x = 0 起算；
        // y 由「开始日期」文字中心动态取得。失效时重新定位：读取该行 Response 的
        // rect（id 由 ("ch_calendar", "ch_date_from") 加标签 id 派生），或沿 x 逐点点击。
        run_chart_config_ui(&mut app, &ctx, click_events(egui::pos2(120.0, row.y)));
        let output = run_chart_config_ui(&mut app, &ctx, Vec::new());
        let title = text_center(&output, |text| text == "2026年01月")
            .expect("A 日历应显示其日期所在月（点击坐标可能因布局变化而过期）");
        // 固定偏移 −84：月历弹窗导航行左端的「上一个月」按钮（22 × 22）。导航行宽
        // CALENDAR_GRID_W = 194（7 列 × 26 + 6 × 列距 2），标题居中，按钮占
        // title.x − 97..−75（中心 −86）。网格列宽、列距或箭头尺寸变化后按
        // 按钮中心 = title.x − (CALENDAR_GRID_W − 22) / 2 重算。
        let output = run_chart_config_ui(
            &mut app,
            &ctx,
            click_events(egui::pos2(title.x - 84.0, title.y)),
        );
        assert!(text_center(&output, |text| text == "2025年12月").is_some());

        app.active = 1;
        let output = run_chart_config_ui(&mut app, &ctx, Vec::new());
        let row =
            text_center(&output, |text| text.starts_with("开始日期")).expect("B 应绘制开始日期");
        // 同上：B 标签的「开始日期」行。
        run_chart_config_ui(&mut app, &ctx, click_events(egui::pos2(120.0, row.y)));
        let output = run_chart_config_ui(&mut app, &ctx, Vec::new());
        let today = crate::model::market::today_utc8();
        let current_month = today.format("%Y年%m月").to_string();
        assert!(text_center(&output, |text| text == current_month).is_some());
        assert!(text_center(&output, |text| text == "2025年12月").is_none());
    }

    #[test]
    fn close_settings_commits_focused_drafts() {
        let mut app = test_app();
        app.tapehub_url_draft = "127.0.0.1:2/".to_owned();
        app.tapehub_api_key_draft = "new-secret".to_owned();
        app.settings_open = true;

        app.close_settings();

        assert_eq!(app.settings.tapehub_url, "http://127.0.0.1:2");
        assert_eq!(app.settings.tapehub_api_key, "new-secret");
        assert_eq!(app.tapehub_url_draft, app.settings.tapehub_url);
        assert_eq!(app.tapehub_api_key_draft, app.settings.tapehub_api_key);
        assert!(!app.settings_open);
    }

    #[test]
    fn favorites_load_accepts_utf8_bom() {
        let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("tmp");
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join(format!("favorites_bom_{}.json", std::process::id()));
        let expected = FavoriteStore::default();
        let json = serde_json::to_string(&expected).unwrap();
        std::fs::write(&path, format!("\u{feff}{json}")).unwrap();
        let loaded = load_favorites(Some(&path));
        let _ = std::fs::remove_file(&path);
        assert_eq!(loaded.value, expected);
        assert!(loaded.note.is_none());
        assert!(!loaded.backup_pending);
    }

    #[test]
    fn trusted_toast_only_bounds_text_without_key_substitution() {
        for key in [" ", "a"] {
            let mut app = test_app();
            app.settings.tapehub_api_key = key.to_owned();
            app.push_toast(
                ToastKind::Success,
                "TapeHub 数据已加载",
                Some("本地 文本保持可读".to_owned()),
            );
            let toast = &app.toasts[0];
            assert_eq!(toast.title, "TapeHub 数据已加载");
            assert_eq!(toast.body.as_deref(), Some("本地 文本保持可读"));
        }

        let mut app = test_app();
        app.push_toast(ToastKind::Info, "标题", Some("x".repeat(10_000)));
        let toast = &app.toasts[0];
        assert!(toast.body.as_ref().unwrap().len() <= MAX_TOAST_BODY_BYTES + 32);
        assert!(toast.body.as_ref().unwrap().contains("已截断"));
    }

    #[test]
    fn untrusted_toast_redacts_long_keys_and_hides_short_key_matches() {
        let mut app = test_app();
        app.settings.tapehub_api_key = "current-secret".to_owned();
        app.push_untrusted_toast(
            ToastKind::Error,
            "外部错误",
            format!("current-secret:{}", "x".repeat(10_000)),
        );
        let toast = &app.toasts[0];
        assert_eq!(toast.title, "外部错误");
        let body = toast.body.as_ref().unwrap();
        assert!(body.len() <= MAX_TOAST_BODY_BYTES + 32);
        assert!(!body.contains("current-secret"));
        assert!(body.contains("[已脱敏]"));
        assert!(body.contains("已截断"));

        for key in [" ", "\t"] {
            let mut app = test_app();
            app.settings.tapehub_api_key = key.to_owned();
            let diagnostic = "第 12 行：open 不是合法数字（“abc”）";
            app.push_untrusted_toast(ToastKind::Error, "外部错误", diagnostic.to_owned());
            assert_eq!(app.toasts[0].body.as_deref(), Some(diagnostic));
        }

        let mut app = test_app();
        app.settings.tapehub_api_key = "a".to_owned();
        app.push_untrusted_toast(ToastKind::Error, "外部错误", "prefixasuffix".to_owned());
        assert_eq!(
            app.toasts[0].body.as_deref(),
            Some(crate::data::REDACTED_EXTERNAL_TEXT)
        );
    }

    #[test]
    fn favorites_io_error_is_reported() {
        let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("samples");
        let loaded = load_favorites(Some(&directory));
        assert_eq!(loaded.value, FavoriteStore::with_defaults());
        assert!(
            loaded
                .note
                .as_deref()
                .is_some_and(|note| note.contains("读取失败"))
        );
        assert!(loaded.backup_pending, "读取失败的原文件应标记待备份");
    }

    #[test]
    fn settings_preview_defers_disk_writes_until_commit() {
        let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("tmp");
        std::fs::create_dir_all(&directory).unwrap();
        let path = directory.join(format!("settings_preview_{}.json", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let mut app = test_app();
        app.settings_path = Some(path.clone());
        app.settings.tapehub_timeout_seconds = 20;

        app.on_settings_preview();
        assert!(!path.exists());
        assert_eq!(app.settings_sig, 0);
        app.on_settings_changed();
        assert!(path.exists());
        assert_ne!(app.settings_sig, 0);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn settings_signature_retries_after_save_failure() {
        let directory = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("tmp");
        std::fs::create_dir_all(&directory).unwrap();
        let blocked = directory.join(format!("settings_blocked_{}", std::process::id()));
        std::fs::create_dir_all(&blocked).unwrap();
        let valid = directory.join(format!("settings_valid_{}.json", std::process::id()));
        let mut app = test_app();
        app.settings.tapehub_timeout_seconds = 20;
        app.settings_path = Some(blocked.clone());

        app.on_settings_changed();
        assert_eq!(app.settings_sig, 0);
        app.settings_path = Some(valid.clone());
        app.on_settings_changed();
        assert_ne!(app.settings_sig, 0);

        let _ = std::fs::remove_file(&valid);
        let _ = std::fs::remove_file(blocked.with_extension("json.tmp"));
        let _ = std::fs::remove_dir(&blocked);
    }

    /// 本测试专用的临时目录：带进程号，避免与其他测试冲突；调用方负责清理。
    fn config_scratch(name: &str) -> PathBuf {
        let directory = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("target")
            .join("tmp")
            .join(format!("app_config_{name}_{}", std::process::id()));
        // 进程号可能复用：上次中途崩溃留下的同名目录先清掉。
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(&directory).unwrap();
        directory
    }

    /// 指定标题的最新一条提示的正文。
    fn toast_body<'a>(app: &'a ChartHubApp, title: &str) -> Option<&'a str> {
        app.toasts
            .iter()
            .rev()
            .find(|toast| toast.title == title)
            .and_then(|toast| toast.body.as_deref())
    }

    /// 版本号高于当前支持的收藏文件内容：JSON 合法，但应用不认这个版本。
    fn future_favorites_json() -> String {
        let mut future = serde_json::to_value(FavoriteStore::with_defaults()).unwrap();
        future["version"] = serde_json::json!(2);
        serde_json::to_string_pretty(&future).unwrap()
    }

    /// 目录里 `file` 的备份文件名（排序后）：形如 `file.<时间戳>.bak`。
    fn backup_names(directory: &std::path::Path, file: &str) -> Vec<String> {
        let prefix = format!("{file}.");
        let mut names: Vec<String> = std::fs::read_dir(directory)
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.starts_with(&prefix) && name.ends_with(".bak"))
            .collect();
        names.sort();
        names
    }

    /// 目录里唯一那份备份的路径。备份名带当时的时间戳，测试不能写死名字。
    fn single_backup(directory: &std::path::Path, file: &str) -> PathBuf {
        let names = backup_names(directory, file);
        assert_eq!(names.len(), 1, "目录里应恰好有一份备份：{names:?}");
        directory.join(&names[0])
    }

    #[test]
    fn unloaded_settings_file_is_backed_up_once_before_being_replaced() {
        let directory = config_scratch("settings_backup");
        let path = directory.join("settings.json");
        let original =
            "{\r\n  // 用户手写的注释\r\n  \"tapehub_api_key\": \"sk-用户手写的密钥\"\r\n}\r\n";
        std::fs::write(&path, original).unwrap();
        let loaded = settings::load(Some(&path));
        assert!(loaded.backup_pending);
        let mut app = test_app();
        app.settings_path = Some(path.clone());
        app.settings = loaded.value;
        app.settings_backup_pending = loaded.backup_pending;
        app.settings.tapehub_timeout_seconds = 30;

        app.on_settings_changed();

        let backup = single_backup(&directory, "settings.json");
        assert_eq!(
            std::fs::read_to_string(&backup).unwrap(),
            original,
            "第一次写入前应先把原文件原样备份"
        );
        let saved: Settings =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert_eq!(saved.tapehub_timeout_seconds, 30, "新内容应写入原路径");
        assert!(!app.settings_backup_pending, "备份并写入成功后恢复正常");
        assert!(
            toast_body(&app, "原设置已备份")
                .is_some_and(|body| body.contains(&backup.display().to_string())),
            "应提示备份路径"
        );

        app.settings.tapehub_timeout_seconds = 45;
        app.on_settings_changed();

        assert_eq!(
            std::fs::read_to_string(&backup).unwrap(),
            original,
            "第二次保存不再生成备份"
        );
        assert_eq!(backup_names(&directory, "settings.json").len(), 1);
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn unsupported_favorites_version_is_backed_up_once_before_being_replaced() {
        let directory = config_scratch("favorites_backup");
        let path = directory.join("favorites.json");
        let original = future_favorites_json();
        std::fs::write(&path, &original).unwrap();
        let loaded = load_favorites(Some(&path));
        assert_eq!(loaded.value, FavoriteStore::with_defaults());
        assert!(
            loaded
                .note
                .as_deref()
                .is_some_and(|note| note.contains("版本不受支持"))
        );
        assert!(loaded.backup_pending);
        let mut app = test_app();
        app.favorites_path = Some(path.clone());
        app.favorites = loaded.value;
        app.favorites_backup_pending = loaded.backup_pending;
        app.favorites.items.clear();

        app.persist_favorites();

        let backup = single_backup(&directory, "favorites.json");
        assert_eq!(
            std::fs::read_to_string(&backup).unwrap(),
            original,
            "第一次写入前应先把原文件原样备份"
        );
        let saved: FavoriteStore =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        assert!(saved.items.is_empty(), "新内容应写入原路径");
        assert!(!app.favorites_backup_pending, "备份并写入成功后恢复正常");
        assert!(
            toast_body(&app, "原收藏已备份")
                .is_some_and(|body| body.contains(&backup.display().to_string())),
            "应提示备份路径"
        );

        app.favorites
            .items
            .push(FavoriteStore::with_defaults().items.remove(0));
        app.persist_favorites();

        assert_eq!(
            std::fs::read_to_string(&backup).unwrap(),
            original,
            "第二次保存不再生成备份"
        );
        assert_eq!(backup_names(&directory, "favorites.json").len(), 1);
        let _ = std::fs::remove_dir_all(&directory);
    }

    /// 以不共享删除权限的句柄持有文件，模拟「原文件被别的进程占用」：此时改名会失败。
    /// 只有 Windows 提供这种占用方式，其余平台无法确定性地让备份这一步失败。
    #[cfg(windows)]
    fn hold_against_rename(path: &std::path::Path) -> std::fs::File {
        use std::os::windows::fs::OpenOptionsExt;

        // 1 = FILE_SHARE_READ：允许别的代码读取，但不允许删除或改名。
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(1)
            .open(path)
            .unwrap()
    }

    #[cfg(windows)]
    #[test]
    fn backup_failure_keeps_pending_state_and_retries_on_next_save() {
        let directory = config_scratch("backup_locked");
        // 设置：保存失败 → 签名不变、仍待备份 → 占用解除后，下一次设置变化重试并成功。
        let settings_path = directory.join("settings.json");
        let settings_original = "{\r\n  // 用户手写的注释\r\n}\r\n";
        std::fs::write(&settings_path, settings_original).unwrap();
        let loaded = settings::load(Some(&settings_path));
        let mut app = test_app();
        app.settings_path = Some(settings_path.clone());
        app.settings = loaded.value;
        app.settings_backup_pending = loaded.backup_pending;
        app.settings.tapehub_timeout_seconds = 30;
        let held_settings = hold_against_rename(&settings_path);

        app.on_settings_changed();

        let error = toast_body(&app, "设置保存失败").expect("应提示保存失败");
        assert!(error.contains("备份原文件失败"), "{error}");
        assert_eq!(
            std::fs::read_to_string(&settings_path).unwrap(),
            settings_original,
            "备份失败时不得改动原文件"
        );
        assert!(
            backup_names(&directory, "settings.json").is_empty(),
            "备份失败时不得留下备份"
        );
        assert_eq!(app.settings_sig, 0, "签名不变，下一次设置变化才会重试");
        assert!(app.settings_backup_pending);
        drop(held_settings);

        app.on_settings_changed();

        assert_ne!(app.settings_sig, 0);
        assert!(!app.settings_backup_pending);
        assert_eq!(
            std::fs::read_to_string(single_backup(&directory, "settings.json")).unwrap(),
            settings_original
        );

        // 收藏：保存失败 → 仍待备份 → 占用解除后，下一次收藏操作重试并成功。
        let favorites_path = directory.join("favorites.json");
        let favorites_original = future_favorites_json();
        std::fs::write(&favorites_path, &favorites_original).unwrap();
        let loaded = load_favorites(Some(&favorites_path));
        let mut app = test_app();
        app.favorites_path = Some(favorites_path.clone());
        app.favorites = loaded.value;
        app.favorites_backup_pending = loaded.backup_pending;
        let held_favorites = hold_against_rename(&favorites_path);

        app.persist_favorites();

        let error = toast_body(&app, "收藏保存失败").expect("应提示保存失败");
        assert!(error.contains("备份原文件失败"), "{error}");
        assert_eq!(
            std::fs::read_to_string(&favorites_path).unwrap(),
            favorites_original,
            "备份失败时不得改动原文件"
        );
        assert!(app.favorites_backup_pending);
        drop(held_favorites);

        app.persist_favorites();

        assert!(!app.favorites_backup_pending);
        assert_eq!(
            std::fs::read_to_string(single_backup(&directory, "favorites.json")).unwrap(),
            favorites_original
        );
        let _ = std::fs::remove_dir_all(&directory);
    }

    #[test]
    fn null_asset_candidate_requires_market_reselection() {
        let mut app = test_app();
        app.tabs[0].draft.asset_type = Some(AssetType::Stock);
        app.tabs[0].draft.segment = Some(MarketSegment::CnStock);
        app.tabs[0].draft.exchange = Some(crate::model::market::Exchange::Sse);
        app.tabs[0]
            .draft
            .select_interval(crate::model::market::IntervalId::D1);
        let selection = InstrumentRef {
            instrument: "HK-HKEX-00700".to_owned(),
            market: "HK".to_owned(),
            asset_type: None,
        };

        app.apply_instrument_selection(selection);

        let draft = &app.tabs[0].draft;
        assert_eq!(draft.code, "00700");
        assert_eq!(draft.asset_type, None);
        assert_eq!(draft.segment, None);
        assert_eq!(draft.exchange, None);
        assert_eq!(draft.confirmation_error(), Some("请选择资产类型"));
    }

    #[test]
    fn favorite_restore_uses_request_feed_instead_of_response_provider() {
        let store = FavoriteStore::with_defaults();
        let favorite = &store.items[0];
        assert_eq!(favorite.feed, "auto");
        assert_eq!(favorite.provider, "akshare");
        assert_eq!(ChartHubApp::favorite_feed(favorite).unwrap(), "auto");

        let mut explicit = favorite.clone();
        explicit.feed = "tqsdk".to_owned();
        assert_eq!(ChartHubApp::favorite_feed(&explicit).unwrap(), "tqsdk");
        explicit.feed = "unsupported".to_owned();
        assert!(ChartHubApp::favorite_feed(&explicit).is_err());
    }

    fn pf_key(data_id: u64) -> PfKey {
        PfKey {
            data_id,
            box_bits: 1.0f64.to_bits(),
            reversal: 1,
            precision: 2,
        }
    }

    fn pf_result() -> Arc<PointFigureResult> {
        Arc::new(PointFigureResult {
            columns: Vec::new(),
            box_value: 1.0,
            box_was_auto: false,
            reversal: 1,
            min_level: 0,
            max_level: 0,
            max_cell_volume: 0.0,
            max_column_volume: 0.0,
        })
    }

    #[test]
    fn data_ids_distinguish_same_length_datasets() {
        let mut app = test_app();
        let mut first = DraftConfig::new();
        first.pending_csv = Some(pending_csv("FIRST"));
        let mut second = DraftConfig::new();
        second.pending_csv = Some(pending_csv("SECOND"));

        app.apply_csv_config(1, first, true).unwrap();
        let first_id = app.tabs[0].applied.as_ref().unwrap().data_id;
        let first_len = app.tabs[0].applied.as_ref().unwrap().data.len();
        app.apply_csv_config(1, second, true).unwrap();
        let applied = app.tabs[0].applied.as_ref().unwrap();

        assert_eq!(applied.data.len(), first_len);
        assert_ne!(applied.data_id, first_id);
        assert_ne!(pf_key(applied.data_id), pf_key(first_id));
    }

    #[test]
    fn pf_failures_are_cached_until_parameter_identity_changes() {
        let mut app = test_app();
        let mut pending = pending_csv("TOO-MANY-ROWS");
        let valid = Arc::get_mut(&mut pending.candles).unwrap()[0];
        Arc::get_mut(&mut pending.candles)
            .unwrap()
            .push(crate::model::market::Candle {
                time: valid.time + 86_400,
                high: 300.0,
                ..valid
            });
        let mut draft = DraftConfig::new();
        draft.chart_type = ChartType::PointFigure;
        draft.pending_csv = Some(pending);
        app.apply_csv_config(1, draft, true).unwrap();
        app.tabs[0].pf.box_value = 1.0;
        let data_id = app.tabs[0].applied.as_ref().unwrap().data_id;

        assert!(app.pf_result_for_active().is_none());
        let failed_key = app.tabs[0]
            .pf
            .failed_calculation
            .as_ref()
            .unwrap()
            .0
            .clone();
        assert_eq!(failed_key.data_id, data_id);
        app.tabs[0].applied.as_mut().unwrap().data = Arc::new(vec![valid]);

        assert!(app.pf_result_for_active().is_none());
        assert_eq!(
            app.tabs[0].pf.failed_calculation.as_ref().unwrap().0,
            failed_key
        );
        app.tabs[0].pf.box_value = 2.0;
        assert!(app.pf_result_for_active().is_some());
        assert!(app.tabs[0].pf.failed_calculation.is_none());
    }

    #[test]
    fn volume_number_rejects_missing_volume_even_with_cached_columns() {
        let mut app = test_app();
        let mut pending = pending_csv("NO-VOLUME");
        Arc::get_mut(&mut pending.candles).unwrap()[0].volume = None;
        let mut draft = DraftConfig::new();
        draft.chart_type = ChartType::PointFigure;
        draft.pending_csv = Some(pending);
        app.apply_csv_config(1, draft, true).unwrap();
        assert!(!app.tabs[0].applied.as_ref().unwrap().volume_complete);

        app.tabs[0].pf.box_value = 1.0;
        assert!(app.pf_result_for_active().is_some());
        assert!(app.pf_result_for_active().is_some());

        app.set_chart_type(ChartType::VolumeNumber);
        assert!(app.pf_result_for_active().is_none());
        assert_eq!(app.last_pf_error, Some(PfError::MissingVolume.to_string()));
    }

    #[test]
    fn pf_cache_is_lru_bounded() {
        let mut app = test_app();
        let mut inserted_for_one = None;
        for id in 0..=MAX_PF_CACHE_ENTRIES as u64 {
            let result = pf_result();
            if id == 1 {
                inserted_for_one = Some(result.clone());
            }
            app.pf_cache_insert(pf_key(id), result);
        }
        assert_eq!(app.pf_cache.len(), MAX_PF_CACHE_ENTRIES);
        assert_eq!(app.pf_cache_order.len(), MAX_PF_CACHE_ENTRIES);
        assert!(!app.pf_cache.contains_key(&pf_key(0)));

        // 命中返回的是插入时的同一份结果（Arc 去重，不重新计算）。
        let inserted = inserted_for_one.expect("键 1 应已插入");
        let first = app.pf_cache_get(&pf_key(1)).expect("首次读取应命中");
        let second = app.pf_cache_get(&pf_key(1)).expect("二次读取应命中");
        assert!(Arc::ptr_eq(&first, &inserted));
        assert!(Arc::ptr_eq(&second, &inserted));
        app.pf_cache_insert(pf_key(MAX_PF_CACHE_ENTRIES as u64 + 1), pf_result());
        assert!(app.pf_cache.contains_key(&pf_key(1)));
        assert!(!app.pf_cache.contains_key(&pf_key(2)));
        assert_eq!(app.pf_cache.len(), MAX_PF_CACHE_ENTRIES);
    }

    fn stock_candidate() -> InstrumentCandidate {
        InstrumentCandidate {
            instrument: "CN-SSE-600519".to_owned(),
            market: "CN".to_owned(),
            exchange: "SSE".to_owned(),
            symbol: "600519".to_owned(),
            asset_type: Some("stock".to_owned()),
        }
    }

    /// 失效品种查询结果的共同断言：成功与失败两种回包都不得写入候选、改动状态点
    /// （保持 Checking）或弹出提示。除 `arrange` 制造的失效前提外其余条件均有效
    /// （标签存在、草稿代码与查询一致），`expected_request` 为回包处理后标签上
    /// 应留下的请求号。
    fn assert_instrument_result_dropped(
        arrange: impl Fn(&mut ChartHubApp),
        expected_request: Option<u64>,
    ) {
        for result in [
            Ok(vec![stock_candidate()]),
            Err(TapeHubError::Request("boom".to_owned())),
        ] {
            let mut app = test_app();
            app.tabs[0].draft.code = "600519".to_owned();
            arrange(&mut app);
            app.tapehub_status = TapeHubStatus::Checking;

            app.finish_instrument_task(1, resolve_job(9), result);

            assert_eq!(app.tabs[0].instrument_request, expected_request);
            assert!(app.instrument_results.is_empty(), "失效结果不得写入候选");
            assert!(app.toasts.is_empty(), "失效结果不得弹出提示");
            assert_eq!(
                app.tapehub_status,
                TapeHubStatus::Checking,
                "失效结果不得改动状态点"
            );
        }
    }

    #[test]
    fn current_instrument_result_populates_candidates() {
        let mut app = test_app();
        app.tabs[0].draft.code = "600519".to_owned();
        app.tabs[0].instrument_request = Some(9);
        app.tapehub_status = TapeHubStatus::Checking;

        app.finish_instrument_task(1, resolve_job(9), Ok(vec![stock_candidate()]));

        assert_eq!(app.tabs[0].instrument_request, None);
        let candidates = app.instrument_results.get(&1).expect("应写入候选");
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].symbol(), Some("600519"));
        assert_eq!(app.tapehub_status, TapeHubStatus::Online);
        assert!(app.toasts.is_empty());
    }

    #[test]
    fn stale_instrument_request_result_is_dropped() {
        // 标签上已是更新的请求 10：请求 9 的回包过期，不得清除请求 10。
        assert_instrument_result_dropped(|app| app.tabs[0].instrument_request = Some(10), Some(10));
    }

    #[test]
    fn instrument_result_is_dropped_after_code_changes() {
        // 查询发出后代码已改：本次查询结束（请求号清空），结果丢弃。
        assert_instrument_result_dropped(
            |app| {
                app.tabs[0].instrument_request = Some(9);
                app.tabs[0].draft.code = "AU".to_owned();
            },
            None,
        );
    }

    #[test]
    fn instrument_result_for_closed_tab_is_dropped() {
        assert_instrument_result_dropped(
            |app| {
                app.tabs[0].instrument_request = Some(9);
                app.tabs.remove(0);
            },
            None,
        );
    }

    #[test]
    fn disconnected_instrument_channel_clears_request_and_marks_offline() {
        let mut app = test_app();
        app.tabs[0].instrument_request = Some(9);
        let (tx, rx) = mpsc::channel();
        drop(tx);
        app.instrument_tasks.insert(
            1,
            ResolveTask {
                request_id: 9,
                query: "600519".to_owned(),
                rx: Some(rx),
                worker: None,
            },
        );
        app.tapehub_status = TapeHubStatus::Online;

        app.poll_instrument_tasks();

        assert!(app.instrument_tasks.is_empty());
        assert_eq!(app.tabs[0].instrument_request, None);
        assert_eq!(app.tapehub_status, TapeHubStatus::Offline);
        assert!(app.instrument_results.is_empty());
        assert!(
            app.toasts
                .iter()
                .any(|toast| toast.title == "品种查询后台任务异常退出")
        );
    }

    /// 行情请求失败的共同断言：状态点应变为 `expected`（`None` 表示保持原值；在线与离线
    /// 各验证一次），错误照常以 Toast 提示且不替换图表。返回最后一次断言后的应用。
    fn assert_market_failure(
        make_error: impl Fn() -> TapeHubError,
        expected: Option<TapeHubStatus>,
    ) -> ChartHubApp {
        let mut last = None;
        for initial in [TapeHubStatus::Online, TapeHubStatus::Offline] {
            let mut app = test_app();
            app.tapehub_status = initial;
            app.tabs[0].market_request = Some(7);
            let mut task = market_task(7);
            task.quiet = false;

            app.finish_market_task(1, task, Err(make_error()));

            assert_eq!(app.tabs[0].market_request, None);
            assert!(app.tabs[0].applied.is_none(), "失败不得替换图表");
            assert_eq!(
                app.tapehub_status,
                expected.unwrap_or(initial),
                "请求前状态点为 {initial:?}"
            );
            assert!(
                app.toasts
                    .iter()
                    .any(|toast| toast.title == "TapeHub 数据加载失败"),
                "失败应弹出提示"
            );
            last = Some(app);
        }
        last.expect("循环体至少执行一次")
    }

    /// 品种解析失败的共同断言，约定同 [`assert_market_failure`]。
    fn assert_instrument_failure(
        make_error: impl Fn() -> TapeHubError,
        expected: Option<TapeHubStatus>,
    ) -> ChartHubApp {
        let mut last = None;
        for initial in [TapeHubStatus::Online, TapeHubStatus::Offline] {
            let mut app = test_app();
            app.tapehub_status = initial;
            app.tabs[0].draft.code = "600519".to_owned();
            app.tabs[0].instrument_request = Some(9);

            app.finish_instrument_task(1, resolve_job(9), Err(make_error()));

            assert_eq!(app.tabs[0].instrument_request, None);
            assert_eq!(
                app.tapehub_status,
                expected.unwrap_or(initial),
                "请求前状态点为 {initial:?}"
            );
            assert!(
                app.toasts
                    .iter()
                    .any(|toast| toast.title == "TapeHub 品种查询失败"),
                "失败应弹出提示"
            );
            last = Some(app);
        }
        last.expect("循环体至少执行一次")
    }

    fn failure_body(app: &ChartHubApp) -> &str {
        app.toasts[0].body.as_deref().expect("失败提示应有正文")
    }

    #[test]
    fn bars_timeout_keeps_status_dot_and_reports_timeout() {
        let app = assert_market_failure(
            || TapeHubError::Timeout {
                seconds: 10,
                adjustable: true,
            },
            None,
        );
        // 提示直说超时，并指向可调整的设置项。
        let body = failure_body(&app);
        assert!(body.contains("超时"), "{body}");
        assert!(body.contains("数据查询超时"), "{body}");
    }

    #[test]
    fn instrument_timeout_keeps_status_dot() {
        let app = assert_instrument_failure(
            || TapeHubError::Timeout {
                seconds: 3,
                adjustable: false,
            },
            None,
        );
        assert!(
            failure_body(&app).contains("超时"),
            "{}",
            failure_body(&app)
        );
    }

    #[test]
    fn client_errors_keep_status_dot() {
        let client = || TapeHubError::Client("X-Api-Key 不是有效的 HTTP 请求头".to_owned());
        assert_market_failure(client, None);
        assert_instrument_failure(client, None);
    }

    #[test]
    fn connection_failure_marks_offline_and_server_errors_mark_online() {
        let unreachable = || TapeHubError::Request("error sending request".to_owned());
        assert_market_failure(unreachable, Some(TapeHubStatus::Offline));
        assert_instrument_failure(unreachable, Some(TapeHubStatus::Offline));

        let api_error = || TapeHubError::Api {
            code: "PROVIDER_DISABLED".to_owned(),
            message: "Remote provider is disabled.".to_owned(),
            request_id: "req_test".to_owned(),
        };
        assert_market_failure(api_error, Some(TapeHubStatus::Online));
        assert_instrument_failure(api_error, Some(TapeHubStatus::Online));

        // 数据错误同样说明服务可达。
        assert_market_failure(
            || TapeHubError::InvalidData("响应身份与请求不一致".to_owned()),
            Some(TapeHubStatus::Online),
        );
    }

    #[test]
    fn successful_requests_mark_online() {
        let mut app = test_app();
        app.tapehub_status = TapeHubStatus::Offline;
        app.tabs[0].market_request = Some(7);
        let mut task = market_task(7);
        task.draft = tapehub_draft();
        app.finish_market_task(
            1,
            task,
            Ok(TapeHubBars {
                instrument: "CN-SSE-600519".to_owned(),
                provider: "test".to_owned(),
                variant: "test".to_owned(),
                received_at: "2026-11-23T22:05:00+08:00".to_owned(),
                partial: false,
                warnings: Vec::new(),
                candles: vec![crate::model::market::Candle {
                    time: 1_717_372_800,
                    open: 10.0,
                    high: 11.0,
                    low: 9.0,
                    close: 10.5,
                    volume: Some(100.0),
                }],
            }),
        );
        assert_eq!(app.tapehub_status, TapeHubStatus::Online);

        let mut app = test_app();
        app.tapehub_status = TapeHubStatus::Offline;
        app.tabs[0].draft.code = "600519".to_owned();
        app.tabs[0].instrument_request = Some(9);
        app.finish_instrument_task(1, resolve_job(9), Ok(vec![stock_candidate()]));
        assert_eq!(app.tapehub_status, TapeHubStatus::Online);
    }

    #[test]
    fn health_probe_timeout_marks_offline() {
        use std::io::{Read, Write};

        // /health 探针固定 3 秒：服务端迟迟不响应时探针自身失败，状态点置红，
        // 与 bars / 品种解析超时保持原值的规则不同。
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 2048];
            let _ = stream.read(&mut buffer).unwrap();
            std::thread::sleep(Duration::from_millis(3500));
            let _ = stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        });
        let mut app = test_app();
        app.settings.tapehub_url = url;
        app.tapehub_status = TapeHubStatus::Online;

        app.start_tapehub_probe(true, true);
        assert_eq!(app.tapehub_status, TapeHubStatus::Checking);
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.tapehub_test.is_some() && Instant::now() < deadline {
            app.poll_tapehub_test();
            std::thread::sleep(Duration::from_millis(10));
        }
        server.join().unwrap();

        assert!(app.tapehub_test.is_none(), "探针应在超时后返回结果");
        assert_eq!(app.tapehub_status, TapeHubStatus::Offline);
        let toast = app
            .toasts
            .iter()
            .find(|toast| toast.title == "TapeHub 测试失败")
            .expect("应提示测试失败");
        let body = toast.body.as_deref().expect("测试失败提示应有正文");
        assert!(body.contains("请求超时"), "{body}");
    }

    #[test]
    fn url_change_discards_in_flight_health_and_api_key_results() {
        use std::io::{Read, Write};

        // 对照：地址不变时，在飞的健康检查与 Key 验证结果照常回传并提示。
        let mut app = test_app();
        let (health_tx, health_rx) = mpsc::channel();
        let (api_tx, api_rx) = mpsc::channel();
        app.tapehub_test = Some(health_rx);
        app.tapehub_test_notify = true;
        app.tapehub_api_test = Some(api_rx);
        health_tx.send(Err("旧地址失败".to_owned())).unwrap();
        api_tx.send(Ok(())).unwrap();
        app.poll_tapehub_test();
        app.poll_tapehub_api_test();
        assert_eq!(app.tapehub_status, TapeHubStatus::Offline);
        assert!(
            app.toasts
                .iter()
                .any(|toast| toast.title == "TapeHub 测试失败")
        );
        assert!(
            app.toasts
                .iter()
                .any(|toast| toast.title == "X-Api-Key 验证通过")
        );

        // 地址变化：旧地址的接收端被同步丢弃，旧线程稍后回传的结果无人接收。
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 2048];
            let _ = stream.read(&mut buffer).unwrap();
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                .unwrap();
        });
        let mut app = test_app();
        app.settings.tapehub_url = "http://127.0.0.1:1".to_owned();
        app.tapehub_url_draft = url;
        let (health_tx, health_rx) = mpsc::channel();
        let (api_tx, api_rx) = mpsc::channel();
        app.tapehub_test = Some(health_rx);
        app.tapehub_test_notify = true;
        app.tapehub_api_test = Some(api_rx);

        app.commit_tapehub_url();

        assert_eq!(app.settings.tapehub_url, app.tapehub_url_draft);
        assert!(
            health_tx.send(Err("旧地址失败".to_owned())).is_err(),
            "旧健康检查的接收端应已丢弃"
        );
        assert!(api_tx.send(Ok(())).is_err(), "旧 Key 验证的接收端应已丢弃");
        assert!(!app.tapehub_test_notify, "旧检查的提示标记应清除");
        assert!(app.tapehub_api_test.is_none());
        assert_eq!(
            app.tapehub_status,
            TapeHubStatus::Checking,
            "应立即转入新地址的检查"
        );
        app.poll_tapehub_test();
        app.poll_tapehub_api_test();
        for stale in [
            "TapeHub 测试失败",
            "TapeHub 连接正常",
            "X-Api-Key 验证通过",
            "X-Api-Key 验证失败",
        ] {
            assert!(
                app.toasts.iter().all(|toast| toast.title != stale),
                "旧结果不得弹出提示：{stale}"
            );
        }
        server.join().unwrap();
    }

    #[test]
    fn silent_health_poll_keeps_status_dot_color() {
        use std::io::{Read, Write};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            for _ in 0..2 {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buffer = [0u8; 2048];
                let _ = stream.read(&mut buffer).unwrap();
                stream
                    .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 0\r\nConnection: close\r\n\r\n")
                    .unwrap();
            }
        });
        let mut app = test_app();
        app.settings.tapehub_url = url.clone();
        app.tapehub_status = TapeHubStatus::Online;
        app.schedule_health_poll();

        // 未到点不发起检查。
        app.poll_health_poll();
        assert!(app.tapehub_test.is_none(), "未到轮询时刻不应发起检查");
        assert_eq!(app.tapehub_status, TapeHubStatus::Online);

        // 到点：后台静默检查，状态点保持原色，不切入黄色，也不产生提示。
        app.next_health_poll = Some(Instant::now());
        app.poll_health_poll();

        assert!(app.next_health_poll.is_none());
        assert!(app.tapehub_test.is_some(), "到点应发起后台检查");
        assert!(!app.tapehub_test_notify, "静默轮询不弹提示");
        assert_eq!(
            app.tapehub_status,
            TapeHubStatus::Online,
            "静默轮询不得把状态点切成黄色"
        );
        assert!(app.toasts.is_empty());

        // 对照：手动测试在结果返回前切入黄色并开启提示。
        let mut manual = test_app();
        manual.settings.tapehub_url = url;
        manual.tapehub_status = TapeHubStatus::Online;
        manual.start_tapehub_test();
        assert_eq!(manual.tapehub_status, TapeHubStatus::Checking);
        assert!(manual.tapehub_test_notify);
        server.join().unwrap();
    }

    #[test]
    fn health_poll_is_not_scheduled_when_interval_is_zero_or_url_is_empty() {
        let mut app = test_app();
        app.next_health_poll = Some(Instant::now());
        app.settings.tapehub_health_poll_seconds = 0;

        app.on_settings_preview();

        assert!(app.next_health_poll.is_none(), "轮询间隔为 0 时不调度");

        // 对照：间隔非零且地址非空时按间隔调度。
        app.settings.tapehub_health_poll_seconds = 60;
        app.on_settings_preview();
        let next = app.next_health_poll.expect("间隔 60 秒应调度轮询");
        assert!(next > Instant::now());

        app.next_health_poll = Some(Instant::now());
        app.settings.tapehub_url = String::new();
        app.on_settings_preview();
        assert!(app.next_health_poll.is_none(), "地址为空时不调度");
    }
}
