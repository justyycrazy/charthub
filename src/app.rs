//! 应用编排：状态流转、真实行情后台任务、标签页、收藏、设置、CSV 与 Toast。
//!
//! - 草稿（DraftConfig）与已应用配置（AppliedChart）严格分离；
//! - 网络、文件对话框与 CSV 读写全部在后台线程执行，通过 channel 送回 UI 线程；
//! - 点数列结果按（数据身份 + 箱格 + 反转 + 精度）缓存。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use crate::charts::point_figure::{
    compute_point_figure, validate_volume_number_data, PointFigureParams, PointFigureResult,
};
use crate::data::tapehub_http::{
    build_bars_request, BarsRequest, InstrumentCandidate, TapeHubBars, TapeHubError,
    TapeHubHttpClient,
};
use crate::model::favorite::{FavoriteItem, FavoriteStore};
use crate::model::market::{
    now_ts, ts_date_utc8, AssetType, ChartType, InstrumentRef, MarketSegment, SourceId,
    TimePrecision,
};
use crate::model::settings::{self, Settings};
use crate::state::{
    infer_precision, AppliedChart, CandleView, DraftConfig, PendingCsv, PfKey, ProviderKind, Tab,
    Toast, ToastKind, MAX_TABS,
};
use crate::theme;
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

/// 默认数据通道。
pub const DEFAULT_TAPEHUB_FEED: &str = "auto";

pub enum DialogKind {
    #[allow(dead_code)]
    CsvImport,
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

struct MarketTask {
    request_id: u64,
    draft: DraftConfig,
    request: BarsRequest,
    quiet: bool,
    rx: mpsc::Receiver<Result<TapeHubBars, TapeHubError>>,
}

struct ResolveTask {
    request_id: u64,
    query: String,
    rx: mpsc::Receiver<Result<Vec<InstrumentCandidate>, TapeHubError>>,
}

pub struct ChartHubApp {
    pub egui_ctx: egui::Context,
    pub tabs: Vec<Tab>,
    pub active: usize,
    pub next_tab_id: u64,
    pub favorites: FavoriteStore,
    pub favorites_query: String,
    /// TapeHub 数据通道单选状态（默认 auto）。
    pub tapehub_feed: &'static str,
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
    pub last_pf_error: Option<String>,
    pub dialog: Option<(DialogKind, mpsc::Receiver<DialogOutcome>)>,
    market_tasks: HashMap<u64, MarketTask>,
    next_market_request_id: u64,
    instrument_tasks: HashMap<u64, ResolveTask>,
    instrument_results: HashMap<u64, Vec<InstrumentRef>>,
    next_instrument_request_id: u64,
    /// 设置界面 TapeHub 地址输入框的草稿（失焦 / 点击测试时提交到设置）。
    pub tapehub_url_draft: String,
    /// 设置界面 X-Api-Key 输入框的草稿（失焦 / 点击验证时提交到设置）。
    pub tapehub_api_key_draft: String,
    /// 进行中的 TapeHub 连接测试（后台线程经 channel 回传结果）。
    pub tapehub_test: Option<mpsc::Receiver<Result<(), String>>>,
    tapehub_test_notify: bool,
    /// 进行中的 X-Api-Key 验证。
    pub tapehub_api_test: Option<mpsc::Receiver<Result<(), String>>>,
    next_health_poll: Option<Instant>,
    pub settings_path: Option<PathBuf>,
    pub favorites_path: Option<PathBuf>,
}

fn load_favorites(path: Option<&std::path::Path>) -> (FavoriteStore, Option<String>) {
    let Some(path) = path else {
        return (FavoriteStore::with_defaults(), None);
    };
    match std::fs::read_to_string(path) {
        Ok(text) => match serde_json::from_str::<FavoriteStore>(&text) {
            Ok(store) if store.version == crate::model::favorite::FAVORITE_STORE_VERSION => {
                (store, None)
            }
            Ok(_) => (
                FavoriteStore::with_defaults(),
                Some("收藏版本不受支持，已回退到默认收藏".to_owned()),
            ),
            Err(_) => (
                FavoriteStore::with_defaults(),
                Some("收藏文件损坏，已回退到默认收藏".to_owned()),
            ),
        },
        Err(_) => (FavoriteStore::with_defaults(), None),
    }
}

impl ChartHubApp {
    pub fn new(cc: &eframe::CreationContext<'_>) -> Self {
        let config_dir = directories::ProjectDirs::from("dev", "charthub", "ChartHub")
            .map(|dirs| dirs.config_dir().to_path_buf());
        let (settings_path, favorites_path, persist_note) = match &config_dir {
            Some(dir) => {
                let _ = std::fs::create_dir_all(dir);
                (
                    Some(dir.join("settings.json")),
                    Some(dir.join("favorites.json")),
                    None,
                )
            }
            None => (
                None,
                None,
                Some("无法确定本地配置目录，设置与收藏不会被持久化".to_owned()),
            ),
        };
        let (settings, settings_note) = settings::load(settings_path.as_deref());
        let (favorites, favorites_note) = load_favorites(favorites_path.as_deref());
        let tapehub_status = TapeHubStatus::Checking;

        let mut app = Self {
            egui_ctx: cc.egui_ctx.clone(),
            tabs: Vec::new(),
            active: 0,
            next_tab_id: 1,
            favorites,
            favorites_query: String::new(),
            tapehub_feed: DEFAULT_TAPEHUB_FEED,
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
            last_pf_error: None,
            dialog: None,
            market_tasks: HashMap::new(),
            next_market_request_id: 1,
            instrument_tasks: HashMap::new(),
            instrument_results: HashMap::new(),
            next_instrument_request_id: 1,
            settings_path,
            favorites_path,
        };
        app.settings_sig = app.settings_signature();
        app.bootstrap_tabs();
        for note in [settings_note, favorites_note, persist_note]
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

    // ------------------------------------------------------------------
    // 数据
    // ------------------------------------------------------------------

    /// 点数列结果（带缓存；数据身份或参数变化时才重新计算）。
    pub fn pf_result_for_active(&mut self) -> Option<Arc<PointFigureResult>> {
        let (data, box_value, reversal, precision, volume_number) = {
            let tab = &self.tabs[self.active];
            let applied = tab.applied.as_ref()?;
            if !matches!(
                applied.chart_type,
                ChartType::PointFigure | ChartType::VolumeNumber
            ) {
                return None;
            }
            (
                applied.data.clone(),
                tab.pf.box_value,
                tab.pf.reversal,
                applied.precision,
                applied.chart_type == ChartType::VolumeNumber,
            )
        };
        if volume_number {
            if let Err(error) = validate_volume_number_data(&data) {
                self.last_pf_error = Some(error.to_string());
                return None;
            }
        }
        let key = PfKey {
            ptr: Arc::as_ptr(&data) as usize,
            len: data.len(),
            box_bits: box_value.to_bits(),
            reversal,
            precision,
        };
        self.tabs[self.active].pf.sync_view_key(key.clone());
        if let Some(hit) = self.pf_cache.get(&key) {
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
                self.pf_cache.insert(key, arc.clone());
                self.last_pf_error = None;
                Some(arc)
            }
            Err(e) => {
                self.last_pf_error = Some(e.to_string());
                None
            }
        }
    }

    // ------------------------------------------------------------------
    // 配置应用（草稿 → 已应用）
    // ------------------------------------------------------------------

    pub fn apply_config(&mut self, quiet: bool) -> Result<(), String> {
        let draft = self.tabs[self.active].draft.clone();
        if draft.pending_csv.is_some() {
            self.apply_csv_config(draft, quiet)
        } else {
            self.start_market_fetch(draft, quiet)
        }
    }

    fn apply_csv_config(&mut self, draft: DraftConfig, quiet: bool) -> Result<(), String> {
        let csv = draft.pending_csv.as_ref().expect("CSV 分支必有数据");
        let precision = infer_precision(csv.candles.as_ref());
        let data = crate::model::market::filter_by_date_range(
            csv.candles.clone(),
            draft.date_from,
            draft.date_to,
        );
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
            data,
            time_precision: csv.time_precision,
            csv_file: Some(csv.filename.clone()),
            loaded_at: now_ts(),
            data_notice: None,
        };
        let tab = &mut self.tabs[self.active];
        tab.applied = Some(applied);
        tab.candle = CandleView::default();
        tab.pf.data_id = None;
        tab.pf.scroll_to_latest = true;
        if !quiet {
            self.push_toast(ToastKind::Success, "已应用配置并绘图", None);
        }
        Ok(())
    }

    fn start_market_fetch(&mut self, draft: DraftConfig, quiet: bool) -> Result<(), String> {
        let tab = &self.tabs[self.active];
        if tab.market_request.is_some() {
            return Err("当前标签已有行情请求进行中".to_owned());
        }
        let tab_id = tab.id;
        if let Some(message) = draft.market_selection_error() {
            let message = message.to_owned();
            if !quiet {
                self.push_toast(ToastKind::Error, "无法应用配置", Some(message.clone()));
            }
            return Err(message);
        }
        let request = build_bars_request(
            self.tapehub_feed,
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
        let request_id = self.next_market_request_id;
        self.next_market_request_id = self.next_market_request_id.wrapping_add(1);
        let url = self.settings.tapehub_url.clone();
        let api_key = self.settings.tapehub_api_key.clone();
        let timeout_seconds = self.settings.tapehub_timeout_seconds;
        let thread_request = request.clone();
        let ctx = self.egui_ctx.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let result = TapeHubHttpClient::new(url, &api_key)
                .and_then(|client| client.fetch_candles(&thread_request, timeout_seconds));
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        self.tabs[self.active].market_request = Some(request_id);
        self.market_tasks.insert(
            tab_id,
            MarketTask {
                request_id,
                draft,
                request: request.clone(),
                quiet,
                rx,
            },
        );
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
            match task.rx.try_recv() {
                Ok(result) => {
                    let task = self.market_tasks.remove(&tab_id).expect("任务刚刚仍存在");
                    self.finish_market_task(tab_id, task, result);
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    let task = self.market_tasks.remove(&tab_id).expect("任务刚刚仍存在");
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
                let applied = AppliedChart {
                    source: SourceId::TapeHub,
                    provider: provider.clone(),
                    requested_provider: Some(requested_provider),
                    asset_type: draft.asset_type,
                    display_code: result.instrument.clone(),
                    name: result.instrument,
                    segment: draft.segment,
                    exchange: draft.exchange,
                    chart_type: draft.chart_type,
                    interval: draft.interval.expect("周期完整性已校验"),
                    date_from: draft.date_from,
                    date_to: draft.date_to,
                    precision: infer_precision(&result.candles),
                    data: Arc::new(result.candles),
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
                self.tapehub_status = match &error {
                    TapeHubError::Client(_) | TapeHubError::Request(_) => TapeHubStatus::Offline,
                    _ => TapeHubStatus::Online,
                };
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
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) {
            if tab.market_request == Some(request_id) {
                tab.market_request = None;
            }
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
        let url = self.settings.tapehub_url.clone();
        let api_key = self.settings.tapehub_api_key.clone();
        let thread_query = query.clone();
        let ctx = self.egui_ctx.clone();
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let result = TapeHubHttpClient::new(url, &api_key)
                .and_then(|client| client.resolve_instruments(&thread_query));
            let _ = tx.send(result);
            ctx.request_repaint();
        });
        self.tabs[self.active].instrument_request = Some(request_id);
        self.instrument_tasks.insert(
            tab_id,
            ResolveTask {
                request_id,
                query,
                rx,
            },
        );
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
            self.push_toast(ToastKind::Info, "请补充品种选择", Some(error));
        }
    }

    fn poll_instrument_tasks(&mut self) {
        let tab_ids: Vec<u64> = self.instrument_tasks.keys().copied().collect();
        for tab_id in tab_ids {
            let Some(task) = self.instrument_tasks.get(&tab_id) else {
                continue;
            };
            match task.rx.try_recv() {
                Ok(result) => {
                    let task = self
                        .instrument_tasks
                        .remove(&tab_id)
                        .expect("任务刚刚仍存在");
                    self.finish_instrument_task(tab_id, task, result);
                }
                Err(mpsc::TryRecvError::Empty) => {}
                Err(mpsc::TryRecvError::Disconnected) => {
                    let task = self
                        .instrument_tasks
                        .remove(&tab_id)
                        .expect("任务刚刚仍存在");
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
                self.tapehub_status = match &error {
                    TapeHubError::Client(_) | TapeHubError::Request(_) => TapeHubStatus::Offline,
                    _ => TapeHubStatus::Online,
                };
                self.push_toast(
                    ToastKind::Error,
                    "TapeHub 品种查询失败",
                    Some(error.to_string()),
                );
            }
        }
    }

    fn clear_instrument_request(&mut self, tab_id: u64, request_id: u64) {
        if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) {
            if tab.instrument_request == Some(request_id) {
                tab.instrument_request = None;
            }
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

    pub fn new_tab(&mut self) {
        if self.tabs.len() >= MAX_TABS {
            self.push_toast(ToastKind::Info, "标签数量已达上限（6 个）", None);
            return;
        }
        let tab = self.new_tab_obj(DraftConfig::new());
        self.tabs.push(tab);
        self.active = self.tabs.len() - 1;
    }

    pub fn close_tab(&mut self, index: usize) {
        if index >= self.tabs.len() || !self.tabs[index].can_close(self.tabs.len()) {
            return;
        }
        let is_only = self.tabs.len() == 1;
        let tab_id = self.tabs[index].id;
        self.market_tasks.remove(&tab_id);
        self.instrument_tasks.remove(&tab_id);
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
        let provider = fav
            .provider
            .split(" / ")
            .next()
            .unwrap_or(&fav.provider)
            .trim();
        let feed = TAPEHUB_FEEDS
            .iter()
            .copied()
            .find(|feed| feed.eq_ignore_ascii_case(provider))
            .or_else(|| {
                TAPEHUB_FEEDS
                    .iter()
                    .copied()
                    .find(|feed| feed.eq_ignore_ascii_case(&fav.feed))
            });
        let Some(feed) = feed else {
            self.push_toast(
                ToastKind::Error,
                "收藏 Provider 不受支持",
                Some(fav.provider.clone()),
            );
            return;
        };

        let tab_id = self.tabs[self.active].id;
        self.market_tasks.remove(&tab_id);
        self.instrument_tasks.remove(&tab_id);
        self.instrument_results.remove(&tab_id);
        let chart_type = self.tabs[self.active].draft.chart_type;
        let mut draft = DraftConfig::new();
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
        self.tapehub_feed = feed;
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
                let tmp = path.with_extension("json.tmp");
                std::fs::write(&tmp, text).map_err(|e| e.to_string())?;
                std::fs::rename(&tmp, path).map_err(|e| e.to_string())
            });
        if let Err(e) = result {
            self.push_toast(ToastKind::Error, "收藏保存失败", Some(e));
        }
    }

    // ------------------------------------------------------------------
    // 设置
    // ------------------------------------------------------------------

    pub fn open_settings(&mut self) {
        self.settings_open = true;
    }

    pub fn close_settings(&mut self) {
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

    /// 设置变化：即时生效 + 持久化。
    pub fn on_settings_changed(&mut self) {
        self.settings.normalize();
        let signature = self.settings_signature();
        if signature != self.settings_sig {
            self.settings_sig = signature;
            if let Err(e) = settings::save(self.settings_path.as_deref(), &self.settings) {
                self.push_toast(ToastKind::Error, "设置保存失败", Some(e));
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
        let (tx, rx) = mpsc::channel();
        self.dialog = Some((DialogKind::CsvImport, rx));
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
        });
    }

    pub fn clear_pending_csv(&mut self) {
        let tab_id = self.tabs[self.active].id;
        self.instrument_tasks.remove(&tab_id);
        self.instrument_results.remove(&tab_id);
        self.tabs[self.active].reset_draft();
        self.push_toast(ToastKind::Info, "已清除", None);
    }

    fn process_dialogs(&mut self) {
        let Some((kind, rx)) = self.dialog.take() else {
            return;
        };
        match rx.try_recv() {
            Ok(DialogOutcome::CsvPicked(result)) => match result {
                Ok(Some(pending)) => {
                    let rows = pending.candles.len();
                    let filename = pending.filename.clone();
                    // 日期范围设为文件首末 K 线的日期（UTC+8），
                    // 避免全局默认的一年窗口把更早的历史数据静默截掉。
                    let date_from = pending.candles.first().and_then(|c| ts_date_utc8(c.time));
                    let date_to = pending.candles.last().and_then(|c| ts_date_utc8(c.time));
                    let tab = &mut self.tabs[self.active];
                    tab.draft.pending_csv = Some(pending);
                    tab.draft.provider = ProviderKind::Local;
                    tab.draft.date_from = date_from;
                    tab.draft.date_to = date_to;
                    // 导入后自动应用配置，在当前标签页直接绘图。
                    match self.apply_config(true) {
                        Ok(()) => self.push_toast(
                            ToastKind::Success,
                            format!("已导入 {filename}"),
                            Some(format!("{rows} 行数据，已绘图")),
                        ),
                        Err(message) => {
                            self.push_toast(ToastKind::Error, "导入失败", Some(message))
                        }
                    }
                }
                Ok(None) => self.push_toast(ToastKind::Info, "已取消选择文件", None),
                Err(e) => self.push_toast(ToastKind::Error, "数据文件导入失败", Some(e)),
            },
            Err(mpsc::TryRecvError::Empty) => {
                self.dialog = Some((kind, rx));
            }
            Err(mpsc::TryRecvError::Disconnected) => {
                self.push_toast(ToastKind::Error, "后台任务异常退出", None);
            }
        }
    }

    // ------------------------------------------------------------------
    // TapeHub 连接测试与 API Key 验证（后台线程发 HTTP，channel 回传结果）
    // ------------------------------------------------------------------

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

    pub fn push_toast(&mut self, kind: ToastKind, title: impl Into<String>, body: Option<String>) {
        self.toasts.push(Toast {
            kind,
            title: title.into(),
            body,
            born: Instant::now(),
            ttl: Duration::from_secs(4),
        });
        let overflow = self.toasts.len().saturating_sub(5);
        if overflow > 0 {
            self.toasts.drain(0..overflow);
        }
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
        theme::apply(&ctx);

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
