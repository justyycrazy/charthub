//! 应用编排：状态流转、真实行情后台任务、标签页、收藏、设置、本地文件与 Toast。
//!
//! - 草稿（DraftConfig）与已应用配置（AppliedChart）严格分离；
//! - 网络、文件对话框与本地文件导入全部在后台线程执行，通过 channel 送回 UI 线程；
//! - 点数列结果按（数据代次 + 箱格 + 反转 + 精度）缓存，最多保留 16 项 LRU；
//! - 行情与品种任务的活动及退出中工作线程共享 8 个物理槽位，其余按 FIFO 排队；
//! - OHLCV 缓冲区按 Arc 去重，预算为 512 MiB，超限保留旧图。
//!
//! 按职责分文件：[`market`]（行情与品种请求）、[`local_import`]（本地导入）、
//! [`favorites`]（收藏）、[`settings`]（设置与连接探测）。`ChartHubApp` 的方法
//! 分布在这些文件的 `impl` 块里。

mod favorites;
mod local_import;
mod market;
mod settings;

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::{Arc, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::charts::point_figure::{
    PfError, PfKey, PointFigureParams, PointFigureResult, compute_point_figure,
};
use crate::model::favorite::FavoriteStore;
use crate::model::market::{ChartType, InstrumentRef};
// 子模块 `settings` 占用了这个名字，模型模块用别名。
use crate::model::settings::{self as model_settings, Settings};
use crate::state::{DraftConfig, MAX_TABS, Tab, Toast, ToastKind};
use crate::ui::{
    chart_config, favorites as favorites_ui, navigation, settings_dialog, widgets, workspace,
};

// 对外路径保持 `crate::app::X` 不变（ui 模块与测试这样引用）。
pub(crate) use favorites::load_favorites;
#[cfg(test)]
pub use local_import::LocalImportOutcome;
pub use local_import::LocalImportTask;
pub(crate) use market::{NetworkJob, RunningMarket, RunningResolve};
// 仅测试直接构造排队中的任务。
#[cfg(test)]
pub(crate) use market::{MAX_NETWORK_TASKS, PendingMarket, PendingResolve};
pub(crate) use settings::Probe;

/// 左侧导航当前模式（设置不属于面板模式，是模态窗口）。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NavMode {
    Charts,
    Favorites,
}

/// 正在写入的是哪一类配置文件。
#[derive(Clone, Copy)]
pub(crate) enum ConfigFile {
    Settings,
    Favorites,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Feedback {
    Toast,
    Quiet,
}

/// 把后台线程的结果送回 UI 线程。发送失败只可能是请求已取消、接收端已丢弃，
/// 这时没有需要重绘的一方。
pub(crate) fn send_back<T>(tx: mpsc::SyncSender<T>, value: T, ctx: &egui::Context) {
    if tx.send(value).is_ok() {
        ctx.request_repaint();
    }
}

/// 本地数据导入格式（定义与分发逻辑在数据层，此处再导出保持引用路径不变）。
pub use crate::data::local_import::ImportFormat;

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
const MAX_OHLCV_BYTES: usize = 512 * 1024 * 1024;
const MAX_TOAST_TITLE_BYTES: usize = 512;
const MAX_TOAST_BODY_BYTES: usize = 2048;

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
    pub dialog: Option<LocalImportTask>,
    next_local_import_request_id: u64,
    market_tasks: HashMap<u64, RunningMarket>,
    next_market_request_id: u64,
    instrument_tasks: HashMap<u64, RunningResolve>,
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
    if let Some(pending) = &tab.draft.local_import {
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
        let loaded_settings = model_settings::load(settings_path.as_deref());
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
            next_local_import_request_id: 1,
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
        app.start_tapehub_probe(Probe::Reconnect);
        app
    }

    /// 确认当前标签的草稿：本地文件直接应用，TapeHub 则发起行情请求。
    pub fn apply_config(&mut self) -> Result<(), String> {
        let tab_id = self.tabs[self.active].id;
        let draft = self.tabs[self.active].draft.clone();
        match draft.local_import.as_ref() {
            Some(imported) => self.apply_local_import(tab_id, &draft, imported, Feedback::Toast),
            None => self.start_market_fetch(draft, Feedback::Toast),
        }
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
            return Some(hit);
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

    /// 配置文件写入成功的收尾：解除待备份状态；这次真的做了备份时，提示旧数据去了哪里。
    /// 写入失败时不走到这里，待备份状态和（设置的）签名保持不变，下一次保存会重试。
    pub(super) fn config_file_written(&mut self, backup: Option<PathBuf>, file: ConfigFile) {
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
mod tests;
