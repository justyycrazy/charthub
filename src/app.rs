//! 应用编排：状态流转、数据缓存、标签页、收藏、设置、CSV 后台任务与 Toast。
//!
//! 设计要点：
//! - 草稿（DraftConfig）与已应用配置（AppliedChart）严格分离；
//! - Mock OHLCV 按缓存键复用，不在每帧重复生成；
//! - 文件对话框与 CSV 读写全部在后台线程执行，通过 channel 送回 UI 线程；
//! - 点数列结果按（数据身份 + 箱格 + 反转 + 精度）缓存。

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{mpsc, Arc};
use std::time::{Duration, Instant};

use crate::charts::point_figure::{compute_point_figure, PointFigureParams, PointFigureResult};
use crate::data::mock_tapehub::MockTapeHub;
use crate::data::MarketProvider;
use crate::model::favorite::{FavoriteChart, FavoriteStore};
use crate::model::market::{
    now_ts, ts_date_utc8, AssetType, Candle, ChartType, Exchange, IntervalId, MarketSegment,
    SourceId,
};
use crate::model::settings::{self, Settings};
use crate::state::{
    infer_precision, AppliedChart, CandleView, DataKey, DraftConfig, PendingCsv, PfKey,
    ProviderKind, Tab, Toast, ToastKind, MAX_TABS,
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

pub struct ChartHubApp {
    pub mock: MockTapeHub,
    pub tabs: Vec<Tab>,
    pub active: usize,
    pub next_tab_id: u64,
    pub favorites: FavoriteStore,
    pub favorites_query: String,
    /// TapeHub 数据通道单选状态（默认 auto）。
    pub tapehub_feed: &'static str,
    pub settings: Settings,
    pub settings_sig: u64,
    pub nav: NavMode,
    pub panel_collapsed: bool,
    pub settings_open: bool,
    pub focus_settings_btn: bool,
    pub settings_btn_id: Option<egui::Id>,
    pub toasts: Vec<Toast>,
    pub cache: HashMap<DataKey, Arc<Vec<Candle>>>,
    pub pf_cache: HashMap<PfKey, Arc<PointFigureResult>>,
    pub last_pf_error: Option<String>,
    pub dialog: Option<(DialogKind, mpsc::Receiver<DialogOutcome>)>,
    pub settings_path: Option<PathBuf>,
    pub favorites_path: Option<PathBuf>,
}

fn load_favorites(path: Option<&std::path::Path>) -> (FavoriteStore, Option<String>) {
    let Some(path) = path else {
        return (FavoriteStore::with_defaults(), None);
    };
    match std::fs::read_to_string(path) {
        Ok(text) => match serde_json::from_str::<FavoriteStore>(&text) {
            Ok(store) => (store, None),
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
        let _ = cc;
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
        let mut mock = MockTapeHub::new();
        mock.available = !settings.mock_tapehub_unavailable;

        let mut app = Self {
            mock,
            tabs: Vec::new(),
            active: 0,
            next_tab_id: 1,
            favorites,
            favorites_query: String::new(),
            tapehub_feed: DEFAULT_TAPEHUB_FEED,
            settings_sig: 0,
            settings,
            nav: NavMode::Charts,
            panel_collapsed: false,
            settings_open: false,
            focus_settings_btn: false,
            settings_btn_id: None,
            toasts: Vec::new(),
            cache: HashMap::new(),
            pf_cache: HashMap::new(),
            last_pf_error: None,
            dialog: None,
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
        app
    }

    fn bootstrap_tabs(&mut self) {
        let defaults = [
            (
                ChartType::Candlestick,
                AssetType::Stock,
                "600519",
                IntervalId::D1,
            ),
            (
                ChartType::PointFigure,
                AssetType::Crypto,
                "BTCUSDT",
                IntervalId::M60,
            ),
            (
                ChartType::VolumeNumber,
                AssetType::Commodity,
                "AU9999",
                IntervalId::D1,
            ),
        ];
        let (default_from, default_to) = crate::state::default_date_range();
        for (chart_type, asset_type, code, interval) in defaults {
            let draft = DraftConfig {
                chart_type,
                asset_type,
                segment: MarketSegment::default_for(asset_type),
                exchange: Exchange::default_exchange(MarketSegment::default_for(asset_type)),
                provider: ProviderKind::TapeHub,
                date_from: Some(default_from),
                date_to: Some(default_to),
                code: code.to_owned(),
                interval,
                pending_csv: None,
            };
            let tab = self.new_tab_obj(draft);
            self.tabs.push(tab);
        }
        for index in 0..self.tabs.len() {
            self.active = index;
            let _ = self.apply_config(true);
        }
        self.active = 0;
    }

    fn new_tab_obj(&mut self, draft: DraftConfig) -> Tab {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        Tab::new(id, draft, &self.settings)
    }

    // ------------------------------------------------------------------
    // 数据
    // ------------------------------------------------------------------

    /// 获取（或生成并缓存）Mock OHLCV。通过 `MarketProvider` trait 调用，
    /// 相同（品种, 周期, seed）命中缓存，不在每帧重复生成。
    fn get_or_gen_candles(
        &mut self,
        asset: AssetType,
        code: &str,
        interval: IntervalId,
        seed: u64,
    ) -> Result<Arc<Vec<Candle>>, String> {
        let key = DataKey {
            instrument: code.to_owned(),
            interval,
            seed,
        };
        if let Some(hit) = self.cache.get(&key) {
            return Ok(hit.clone());
        }
        let candles = self
            .mock
            .candles(asset, code, interval, seed)
            .map_err(|e| e.to_string())?;
        let arc = Arc::new(candles);
        self.cache.insert(key, arc.clone());
        Ok(arc)
    }

    /// 点数列结果（带缓存；数据身份或参数变化时才重新计算）。
    pub fn pf_result_for_active(&mut self) -> Option<Arc<PointFigureResult>> {
        let (data, box_value, reversal, precision) = {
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
            )
        };
        let key = PfKey {
            ptr: Arc::as_ptr(&data) as usize,
            len: data.len(),
            box_bits: box_value.to_bits(),
            reversal,
            precision,
        };
        {
            let tab = &mut self.tabs[self.active];
            let data_id = (key.ptr, key.len);
            if tab.pf.data_id != Some(data_id) {
                tab.pf.data_id = Some(data_id);
                tab.pf.scroll_to_latest = true;
            }
        }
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
        let seed = self.tabs[self.active].refresh_seed;
        let loaded_at = now_ts();
        let outcome = (|| -> Result<AppliedChart, String> {
            if let Some(csv) = &draft.pending_csv {
                let precision = infer_precision(csv.candles.as_ref());
                let data = crate::model::market::filter_by_date_range(
                    csv.candles.clone(),
                    draft.date_from,
                    draft.date_to,
                );
                Ok(AppliedChart {
                    source: SourceId::LocalCsv,
                    provider: "Local",
                    instrument_id: csv.code.clone(),
                    display_code: csv.code.clone(),
                    name: csv.name.clone().unwrap_or_else(|| csv.filename.clone()),
                    market: "本地文件".to_owned(),
                    segment: draft.segment,
                    exchange: Exchange::default_exchange(draft.segment),
                    chart_type: draft.chart_type,
                    interval: csv.interval,
                    precision,
                    data,
                    csv_file: Some(csv.filename.clone()),
                    loaded_at,
                })
            } else {
                let code = draft.normalized_code();
                if code.is_empty() {
                    return Err("请输入品种代码".to_owned());
                }
                if !self.mock.available() {
                    return Err("TapeHub 数据源不可用".to_owned());
                }
                let info = self.mock.instrument(draft.asset_type, &code);
                let display = MockTapeHub::display_code(draft.asset_type, &code);
                let data = crate::model::market::filter_by_date_range(
                    self.get_or_gen_candles(draft.asset_type, &code, draft.interval, seed)?,
                    draft.date_from,
                    draft.date_to,
                );
                Ok(AppliedChart {
                    source: SourceId::TapeHub,
                    provider: self.mock.id(),
                    instrument_id: code,
                    display_code: display,
                    name: info.name,
                    market: info.market,
                    segment: draft.segment,
                    exchange: Exchange::default_exchange(draft.segment),
                    chart_type: draft.chart_type,
                    interval: draft.interval,
                    precision: info.precision,
                    data,
                    csv_file: None,
                    loaded_at,
                })
            }
        })();

        match outcome {
            Ok(applied) => {
                let tab = &mut self.tabs[self.active];
                tab.applied = Some(applied);
                tab.candle = CandleView::from_settings(&self.settings);
                tab.pf.volume_pane = self.settings.default_volume_pane;
                tab.pf.data_id = None;
                tab.pf.scroll_to_latest = true;
                if !quiet {
                    self.push_toast(ToastKind::Success, "已应用配置并绘图", None);
                }
                Ok(())
            }
            Err(message) => {
                if !quiet {
                    self.push_toast(ToastKind::Error, "无法应用配置", Some(message.clone()));
                }
                Err(message)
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
        let asset = self.tabs[self.active].draft.asset_type;
        let tab = self.new_tab_obj(DraftConfig::new(asset));
        self.tabs.push(tab);
        self.active = self.tabs.len() - 1;
    }

    pub fn close_tab(&mut self, index: usize) {
        if self.tabs.len() <= 1 || index >= self.tabs.len() {
            return;
        }
        self.tabs.remove(index);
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
        let fav = FavoriteChart {
            source: applied.source,
            instrument_id: applied.instrument_id.clone(),
        };
        let describe = applied.name.clone();
        if self.favorites.toggle(fav) {
            self.push_toast(ToastKind::Success, "已收藏", Some(describe));
        } else {
            self.push_toast(ToastKind::Info, "已取消收藏", Some(describe));
        }
        self.persist_favorites();
    }

    pub fn remove_favorite(&mut self, fav: &FavoriteChart) {
        let describe = fav.instrument_id.clone();
        self.favorites.remove(fav);
        self.persist_favorites();
        self.push_toast(ToastKind::Info, "已删除收藏", Some(describe));
    }

    /// 点击收藏条目：只载入图表类型、品种与默认周期到草稿（主图不变）。
    /// 数据资产行：切换数据资产类型。
    /// 换类型时清空代码、重置为该类型默认周期，并把子市场段重置为默认档。
    pub fn select_data_asset(&mut self, asset: AssetType) {
        let tab = &mut self.tabs[self.active];
        if tab.draft.asset_type != asset {
            tab.draft.code.clear();
            tab.draft.interval = IntervalId::default_for(asset);
            tab.draft.asset_type = asset;
        }
        let segment = MarketSegment::default_for(asset);
        tab.draft.segment = segment;
        tab.draft.exchange = Exchange::default_exchange(segment);
    }

    /// 子市场段：切换段并同步默认交易所。
    pub fn select_segment(&mut self, segment: MarketSegment) {
        let tab = &mut self.tabs[self.active];
        tab.draft.segment = Some(segment);
        tab.draft.exchange = Exchange::default_exchange(Some(segment));
    }

    pub fn load_favorite(&mut self, fav: &FavoriteChart) {
        let fallback = self.tabs[self.active].draft.asset_type;
        let asset = MockTapeHub::asset_of(&fav.instrument_id).unwrap_or(fallback);
        let segment = MarketSegment::default_for(asset);
        let tab = &mut self.tabs[self.active];
        tab.draft.pending_csv = None;
        tab.draft.provider = ProviderKind::TapeHub;
        tab.draft.asset_type = asset;
        tab.draft.segment = segment;
        tab.draft.exchange = Exchange::default_exchange(segment);
        tab.draft.code = fav.instrument_id.clone();
        tab.draft.interval = IntervalId::default_for(asset);
        self.push_toast(
            ToastKind::Info,
            "已载入草稿",
            Some("点击「确认并绘图」后生效，主图暂不改变".to_owned()),
        );
    }

    pub fn clear_favorites(&mut self) {
        self.favorites = FavoriteStore::empty();
        self.persist_favorites();
        self.push_toast(
            ToastKind::Success,
            "已清空本地收藏",
            Some("三个分类仍显示，内容为空".to_owned()),
        );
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
        crate::data::mock_tapehub::fnv1a64(
            serde_json::to_vec(&self.settings)
                .unwrap_or_default()
                .as_slice(),
        )
    }

    /// 设置变化：即时生效 + 同步到全部标签的工具默认项 + 持久化。
    pub fn on_settings_changed(&mut self) {
        self.mock.available = !self.settings.mock_tapehub_unavailable;
        for tab in &mut self.tabs {
            tab.candle.grid = self.settings.default_grid;
            tab.candle.crosshair = self.settings.default_crosshair;
            tab.candle.volume_pane = self.settings.default_volume_pane;
            // 点数图 / 量数图的网格为固有呈现（常开），无独立开关。
            tab.pf.volume_pane = self.settings.default_volume_pane;
        }
        let signature = self.settings_signature();
        if signature != self.settings_sig {
            self.settings_sig = signature;
            if let Err(e) = settings::save(self.settings_path.as_deref(), &self.settings) {
                self.push_toast(ToastKind::Error, "设置保存失败", Some(e));
            }
        }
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
        let tab = &mut self.tabs[self.active];
        tab.draft.pending_csv = None;
        tab.draft.provider = ProviderKind::TapeHub;
        // 日期范围恢复全局默认（导入本地文件时会被设为文件首末日期）。
        let (from, to) = crate::state::default_date_range();
        tab.draft.date_from = Some(from);
        tab.draft.date_to = Some(to);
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
