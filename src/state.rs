//! 应用状态：草稿 / 已应用配置、标签页、图表视图参数与数据缓存。

use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Datelike;
use egui::Vec2;

use crate::model::favorite::FavoriteChart;
use crate::model::market::{ChartType, Exchange, IntervalId, MarketSegment, SourceId};
use crate::model::settings::Settings;

/// 最大标签数。
pub const MAX_TABS: usize = 6;

/// 一年前的同月同日；不存在（如闰日 02-29）时向前钳制 1 日（02-28）。
pub fn one_year_before(date: chrono::NaiveDate) -> chrono::NaiveDate {
    let y = date.year() - 1;
    chrono::NaiveDate::from_ymd_opt(y, date.month(), date.day())
        .or_else(|| chrono::NaiveDate::from_ymd_opt(y, date.month(), date.day() - 1))
        .expect("同月同日或其前一日必为有效日期")
}

/// 日期范围默认值：结束为当日（UTC+8），开始为一年前的当日。
pub fn default_date_range() -> (chrono::NaiveDate, chrono::NaiveDate) {
    let today = crate::model::market::today_utc8();
    (one_year_before(today), today)
}

/// 待确认的本地数据文件（选择文件后进入 pending，确认后才替换图表数据）。
#[derive(Debug, Clone)]
pub struct PendingCsv {
    pub filename: String,
    pub candles: Arc<Vec<crate::model::market::Candle>>,
    /// 品种代码：通达信取标题行括号内；MT4 取文件名去掉尾部分钟数后缀。
    pub code: String,
    /// 品种名称：仅通达信标题行提供。
    pub name: Option<String>,
    /// 周期：MT4 从文件名后缀推断；无法识别时（含通达信——文件内无周期信息）
    /// 为 [`IntervalId::Custom`] 占位（显示“未定义”）。
    pub interval: IntervalId,
}

/// 草稿配置（配置过程中可自由修改，不影响右侧已应用图表）。
#[derive(Debug, Clone)]
pub struct DraftConfig {
    pub chart_type: ChartType,
    pub asset_type: crate::model::market::AssetType,
    /// 数据资产下的子市场段（外汇 / 加密货币为 None）。
    pub segment: Option<MarketSegment>,
    /// 交易所（外汇 / 加密货币固定 GLOBAL）。
    pub exchange: Option<Exchange>,
    pub provider: ProviderKind,
    pub code: String,
    pub interval: IntervalId,
    /// 日期范围开始（UTC+8 日期，含端点；None 表示不限）。
    pub date_from: Option<chrono::NaiveDate>,
    /// 日期范围结束（UTC+8 日期，含端点；None 表示不限）。
    pub date_to: Option<chrono::NaiveDate>,
    pub pending_csv: Option<PendingCsv>,
}

/// 草稿中的提供方：TapeHub 或本地 CSV。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ProviderKind {
    TapeHub,
    Local,
}

impl DraftConfig {
    pub fn new(asset_type: crate::model::market::AssetType) -> Self {
        let segment = MarketSegment::default_for(asset_type);
        let (date_from, date_to) = default_date_range();
        Self {
            // 工具栏左中右切换控件的默认档位：右侧量数图。
            chart_type: ChartType::VolumeNumber,
            asset_type,
            segment,
            exchange: Exchange::default_exchange(segment),
            provider: ProviderKind::TapeHub,
            code: String::new(),
            interval: IntervalId::default_for(asset_type),
            date_from: Some(date_from),
            date_to: Some(date_to),
            pending_csv: None,
        }
    }

    /// 规范化后的品种代码。
    pub fn normalized_code(&self) -> String {
        crate::model::market::normalize_code(self.asset_type, &self.code)
    }

    /// 写入代码（即时规范化：去空白、大写、按品种移除斜杠）。
    pub fn set_code(&mut self, raw: &str) {
        self.code = crate::model::market::normalize_code(self.asset_type, raw);
    }
}

/// 已应用配置（只在点击“确认并绘图”时整体替换）。
#[derive(Debug, Clone)]
pub struct AppliedChart {
    pub source: SourceId,
    pub provider: &'static str,
    pub instrument_id: String,
    pub display_code: String,
    pub name: String,
    pub market: String,
    /// 数据资产下的子市场段（外汇 / 加密货币为 None）。
    pub segment: Option<MarketSegment>,
    /// 交易所（外汇 / 加密货币固定 GLOBAL）。
    pub exchange: Option<Exchange>,
    pub chart_type: ChartType,
    pub interval: IntervalId,
    pub precision: u32,
    pub data: Arc<Vec<crate::model::market::Candle>>,
    pub csv_file: Option<String>,
    pub loaded_at: i64,
}

impl AppliedChart {
    pub fn is_favorite(&self, favorites: &crate::model::favorite::FavoriteStore) -> bool {
        favorites.contains(&FavoriteChart {
            source: self.source,
            instrument_id: self.instrument_id.clone(),
        })
    }
}

/// K 线图视图参数（固定柱宽、全量渲染，水平滚动浏览）。
#[derive(Debug, Clone)]
pub struct CandleView {
    pub crosshair: bool,
    pub grid: bool,
    pub volume_pane: bool,
    /// 当前可见根数（每帧由绘制回写，供状态栏显示）。
    pub visible_count: usize,
    /// 水平滚动偏移（像素；0 = 最早期数据端）。
    pub scroll_x: f32,
    /// 上次绘制的数据根数；变化时滚动锚定到最新一端。
    pub data_len: usize,
}

impl CandleView {
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            crosshair: settings.default_crosshair,
            grid: settings.default_grid,
            volume_pane: settings.default_volume_pane,
            visible_count: 0,
            scroll_x: 0.0,
            data_len: 0,
        }
    }
}

/// 选区 / 测量的参数身份快照（格值位级, 转向值, 数据身份），不符即整体失效。
pub type PfSelParams = (u64, u32, Option<(usize, usize)>);

/// 点数图 / 量数图状态与参数。
#[derive(Debug, Clone)]
pub struct PfState {
    pub box_input: String,
    pub box_value: f64,
    pub box_error: Option<String>,
    pub reversal: u32,
    pub volume_pane: bool,
    pub scroll: Vec2,
    pub scroll_to_latest: bool,
    pub data_id: Option<(usize, usize)>,
    /// 框选格矩形（左键拖拽标记，测量输入；右键菜单触发投射）。
    pub selection: Option<crate::charts::point_figure::PfSelection>,
    /// 框选拖拽进行中的起点格（列, level）。
    pub selection_anchor: Option<(usize, i32)>,
    /// 最近一次测量结果（目标位叠加绘制）。
    pub measurement: Option<crate::charts::point_figure::PfMeasurement>,
    /// 选区 / 测量创建时的参数身份（见 [`PfSelParams`]）。
    pub sel_params: Option<PfSelParams>,
}

impl PfState {
    pub fn from_settings(settings: &Settings) -> Self {
        Self {
            box_input: String::new(),
            box_value: 0.0,
            box_error: None,
            reversal: crate::charts::point_figure::DEFAULT_REVERSAL,
            volume_pane: settings.default_volume_pane,
            scroll: Vec2::ZERO,
            scroll_to_latest: true,
            data_id: None,
            selection: None,
            selection_anchor: None,
            measurement: None,
            sel_params: None,
        }
    }

    /// 解析箱格值输入：留空或 0 表示自动；非法输入记录错误信息。
    pub fn update_box_from_input(&mut self) {
        let text = self.box_input.trim();
        if text.is_empty() || text == "0" || text == "0.0" {
            self.box_value = 0.0;
            self.box_error = None;
            return;
        }
        match text.parse::<f64>() {
            Ok(v) if v.is_finite() && v > 0.0 => {
                self.box_value = v;
                self.box_error = None;
            }
            Ok(v) => {
                self.box_error = Some(format!("箱格值需为大于 0 的数值（当前 {v}）"));
            }
            Err(_) => {
                self.box_error = Some("箱格值需为数字，留空或 0 表示自动".to_owned());
            }
        }
    }
}

/// 一个标签页：草稿、已应用配置与图表状态彼此隔离。
#[derive(Debug, Clone)]
pub struct Tab {
    pub id: u64,
    pub draft: DraftConfig,
    pub applied: Option<AppliedChart>,
    pub candle: CandleView,
    pub pf: PfState,
    pub refresh_seed: u64,
}

impl Tab {
    pub fn new(id: u64, draft: DraftConfig, settings: &Settings) -> Self {
        Self {
            id,
            draft,
            applied: None,
            candle: CandleView::from_settings(settings),
            pf: PfState::from_settings(settings),
            refresh_seed: 0,
        }
    }

    pub fn title(&self) -> String {
        match &self.applied {
            Some(applied) => format!(
                "{}/ {}/ {}",
                applied.name,
                applied.interval.label(),
                applied.chart_type.short()
            ),
            None => "新标签".to_owned(),
        }
    }
}

/// 点数图缓存键：数据身份（指针 + 长度）+ 箱格 + 反转 + 精度。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PfKey {
    pub ptr: usize,
    pub len: usize,
    pub box_bits: u64,
    pub reversal: u32,
    pub precision: u32,
}

/// Mock 行情缓存键。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct DataKey {
    pub instrument: String,
    pub interval: IntervalId,
    pub seed: u64,
}

/// Toast 提示。
#[derive(Debug, Clone)]
pub struct Toast {
    pub kind: ToastKind,
    pub title: String,
    pub body: Option<String>,
    pub born: Instant,
    pub ttl: Duration,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToastKind {
    Success,
    Error,
    Info,
}

/// 从 CSV 数据推断价格精度（小数位数，最多 6）。
pub fn infer_precision(candles: &[crate::model::market::Candle]) -> u32 {
    fn decimals_of(v: f64) -> u32 {
        if !v.is_finite() {
            return 0;
        }
        let mut scaled = v;
        let mut p = 0u32;
        while p < 8 {
            if (scaled - scaled.round()).abs() < 1e-6 {
                return p;
            }
            scaled *= 10.0;
            p += 1;
        }
        p.min(6)
    }
    candles
        .iter()
        .flat_map(|c| [c.open, c.high, c.low, c.close])
        .map(decimals_of)
        .max()
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::market::{AssetType, Candle, ChartType, SourceId, ASSET_TYPES};
    use std::sync::Arc;

    #[test]
    fn one_year_before_handles_leap_day_and_boundaries() {
        let d = |y, m, day| chrono::NaiveDate::from_ymd_opt(y, m, day).unwrap();
        // 常规：前一年同月同日存在。
        assert_eq!(one_year_before(d(2026, 11, 22)), d(2025, 11, 22));
        // 前一年无闰日：向前钳制 1 日（2023 年 2 月无 29 日 → 28 日）。
        assert_eq!(one_year_before(d(2024, 2, 29)), d(2023, 2, 28));
        // 年初边界。
        assert_eq!(one_year_before(d(2024, 1, 1)), d(2023, 1, 1));
    }

    fn sample_candles() -> Arc<Vec<Candle>> {
        Arc::new(vec![Candle {
            time: 1_717_372_800,
            open: 10.0,
            high: 11.0,
            low: 9.0,
            close: 10.5,
            volume: 100.0,
        }])
    }

    fn applied(chart_type: ChartType) -> AppliedChart {
        AppliedChart {
            source: SourceId::TapeHub,
            provider: "TapeHub",
            instrument_id: "600519".to_owned(),
            display_code: "600519.SH".to_owned(),
            name: "贵州茅台".to_owned(),
            market: "A股 · 沪市".to_owned(),
            segment: crate::model::market::MarketSegment::default_for(AssetType::Stock),
            exchange: crate::model::market::Exchange::default_exchange(
                crate::model::market::MarketSegment::default_for(AssetType::Stock),
            ),
            chart_type,
            interval: IntervalId::D1,
            precision: 2,
            data: sample_candles(),
            csv_file: None,
            loaded_at: 0,
        }
    }

    fn stock_tab() -> Tab {
        let mut draft = DraftConfig::new(AssetType::Stock);
        draft.chart_type = ChartType::Candlestick;
        draft.code = "600519".to_owned();
        draft.interval = IntervalId::D1;
        Tab::new(1, draft, &Settings::default())
    }

    #[test]
    fn draft_edits_do_not_change_applied_config() {
        let mut tab = stock_tab();
        tab.applied = Some(applied(ChartType::Candlestick));

        // 修改草稿：代码、周期、图表类型。
        tab.draft.set_code(" 9999 ");
        tab.draft.interval = IntervalId::M5;
        tab.draft.chart_type = ChartType::PointFigure;

        assert_eq!(tab.draft.code, "9999");
        assert_eq!(tab.draft.interval, IntervalId::M5);
        assert_eq!(tab.draft.chart_type, ChartType::PointFigure);

        // 已应用配置保持不变。
        let applied = tab.applied.as_ref().expect("已应用");
        assert_eq!(applied.instrument_id, "600519");
        assert_eq!(applied.interval, IntervalId::D1);
        assert_eq!(applied.chart_type, ChartType::Candlestick);
    }

    #[test]
    fn box_input_parsing() {
        let mut pf = PfState::from_settings(&Settings::default());
        pf.box_input = " 0.42 ".to_owned();
        pf.update_box_from_input();
        assert!((pf.box_value - 0.42).abs() < 1e-12);
        assert!(pf.box_error.is_none());

        pf.box_input = " 0 ".to_owned();
        pf.update_box_from_input();
        assert_eq!(pf.box_value, 0.0, "0 表示自动");
        assert!(pf.box_error.is_none());

        pf.box_input = "abc".to_owned();
        pf.update_box_from_input();
        assert!(pf.box_error.is_some());

        pf.box_input = "-1".to_owned();
        pf.update_box_from_input();
        assert!(pf.box_error.is_some());
    }

    #[test]
    fn infer_precision_from_candles() {
        let candles = vec![
            Candle {
                time: 0,
                open: 1.0842,
                high: 1.085,
                low: 1.0838,
                close: 1.0845,
                volume: 0.0,
            },
            Candle {
                time: 1,
                open: 1.0845,
                high: 1.0851,
                low: 1.0844,
                close: 1.0848,
                volume: 0.0,
            },
        ];
        assert_eq!(infer_precision(&candles), 4);
        let integer = vec![Candle {
            time: 0,
            open: 73200.0,
            high: 73300.0,
            low: 73100.0,
            close: 73250.0,
            volume: 1.0,
        }];
        assert_eq!(infer_precision(&integer), 0);
    }

    #[test]
    fn asset_types_listed() {
        assert_eq!(ASSET_TYPES.len(), 4);
    }
}
