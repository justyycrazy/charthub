//! 应用状态：草稿 / 已应用配置、标签页、图表视图参数与数据缓存。

use std::sync::Arc;
use std::time::{Duration, Instant};

use chrono::Datelike;
use egui::Vec2;

use crate::model::market::{
    AssetType, ChartType, Exchange, IntervalId, MarketSegment, SourceId, TimePrecision, fmt_ts,
};

/// 最大标签数。
pub const MAX_TABS: usize = 99;
/// 新标签的默认 TapeHub 数据通道。
pub const DEFAULT_TAPEHUB_FEED: &str = "auto";

fn days_in_month(year: i32, month: u32) -> u32 {
    let (next_year, next_month) = if month == 12 {
        (year + 1, 1)
    } else {
        (year, month + 1)
    };
    chrono::NaiveDate::from_ymd_opt(next_year, next_month, 1)
        .and_then(|date| date.pred_opt())
        .map(|date| date.day())
        .expect("有效月份必有末日")
}

pub fn date_months_before(date: chrono::NaiveDate, months: u32) -> chrono::NaiveDate {
    let month_index = date.year() * 12 + date.month0() as i32 - months as i32;
    let year = month_index.div_euclid(12);
    let month = month_index.rem_euclid(12) as u32 + 1;
    let day = date.day().min(days_in_month(year, month));
    chrono::NaiveDate::from_ymd_opt(year, month, day).expect("钳制后的日期必有效")
}

pub fn default_date_range_for_interval(
    interval: IntervalId,
    today: chrono::NaiveDate,
) -> (Option<chrono::NaiveDate>, Option<chrono::NaiveDate>) {
    let months = match interval {
        IntervalId::M5 | IntervalId::M15 | IntervalId::M30 => 1,
        IntervalId::M60 | IntervalId::M120 | IntervalId::M240 => 3,
        IntervalId::D1 => 12,
        IntervalId::W1 => 60,
        IntervalId::MO1 => 240,
        IntervalId::Custom => return (None, None),
    };
    (Some(date_months_before(today, months)), Some(today))
}

/// 已选择的本地数据文件（选择成功后立即应用；清除时恢复初始面板并保留当前图表）。
#[derive(Debug, Clone)]
pub struct PendingCsv {
    pub filename: String,
    pub candles: Arc<Vec<crate::model::market::Candle>>,
    pub time_precision: TimePrecision,
    /// 品种代码：通达信取标题行括号内；MT4 仅在与内容周期一致时去掉文件名后缀。
    pub code: String,
    /// 品种名称：仅通达信标题行提供。
    pub name: Option<String>,
    /// 周期：由文件前两行内容保守识别；无法确认或不支持时为
    /// [`IntervalId::Custom`]（显示“未定义”）。
    pub interval: IntervalId,
}

/// 草稿配置（配置过程中可自由修改，不影响右侧已应用图表）。
#[derive(Debug, Clone)]
pub struct DraftConfig {
    pub chart_type: ChartType,
    pub asset_type: Option<crate::model::market::AssetType>,
    /// 股票/期货尚未选择分段时为 None；外汇/加密没有该层级。
    pub segment: Option<MarketSegment>,
    /// 尚未选择交易所时为 None；外汇/加密选定资产后固定 GLOBAL。
    pub exchange: Option<Exchange>,
    pub provider: ProviderKind,
    /// 当前标签请求使用的 TapeHub 数据通道。
    pub feed: String,
    pub code: String,
    pub interval: Option<IntervalId>,
    /// 日期范围开始（UTC+8 日期，含端点；TapeHub 确认前必填）。
    pub date_from: Option<chrono::NaiveDate>,
    /// 日期范围结束（UTC+8 日期，含端点；TapeHub 确认前必填）。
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
    pub fn new() -> Self {
        Self {
            // 工具栏左中右切换控件的默认档位：右侧量数图。
            chart_type: ChartType::VolumeNumber,
            asset_type: None,
            segment: None,
            exchange: None,
            provider: ProviderKind::TapeHub,
            feed: DEFAULT_TAPEHUB_FEED.to_owned(),
            code: String::new(),
            interval: None,
            date_from: None,
            date_to: None,
            pending_csv: None,
        }
    }

    pub fn set_code(&mut self, raw: &str) {
        self.code = crate::model::market::sanitize_code_input(raw);
    }

    /// 选择周期并恢复默认日期；再次选择当前周期也会重置自定义日期。
    pub fn select_interval(&mut self, interval: IntervalId) {
        self.interval = Some(interval);
        let (from, to) =
            default_date_range_for_interval(interval, crate::model::market::today_utc8());
        self.date_from = from;
        self.date_to = to;
    }

    pub fn select_asset(&mut self, asset: AssetType) {
        if self.asset_type == Some(asset) {
            return;
        }
        self.asset_type = Some(asset);
        self.segment = None;
        self.exchange = match asset {
            AssetType::Forex | AssetType::Crypto => Some(Exchange::Global),
            AssetType::Stock | AssetType::Commodity => None,
        };
    }

    pub fn confirmation_error(&self) -> Option<&'static str> {
        if self.code.trim().is_empty() {
            return Some("请输入品种代码");
        }
        if self.interval.is_none() {
            return Some("请选择时间周期");
        }
        if self.date_from.is_none() {
            return Some("请选择开始日期");
        }
        if self.date_to.is_none() {
            return Some("请选择结束日期");
        }
        match self.asset_type {
            None => Some("请选择资产类型"),
            Some(AssetType::Stock | AssetType::Commodity) => {
                if self.segment.is_none() {
                    Some("请选择市场分段")
                } else if self.exchange.is_none() {
                    Some("请选择交易所")
                } else {
                    None
                }
            }
            Some(AssetType::Forex | AssetType::Crypto) => {
                if self.exchange.is_none() {
                    Some("请选择交易所")
                } else {
                    None
                }
            }
        }
    }
}

/// 已应用配置（只在点击“确认并绘图”时整体替换）。
#[derive(Debug, Clone)]
pub struct AppliedChart {
    pub source: SourceId,
    pub provider: String,
    pub requested_provider: Option<String>,
    pub asset_type: Option<AssetType>,
    pub display_code: String,
    pub name: String,
    /// 数据资产下的子市场段（外汇 / 加密货币为 None）。
    pub segment: Option<MarketSegment>,
    /// 交易所（外汇 / 加密货币固定 GLOBAL）。
    pub exchange: Option<Exchange>,
    pub chart_type: ChartType,
    pub interval: IntervalId,
    pub date_from: Option<chrono::NaiveDate>,
    pub date_to: Option<chrono::NaiveDate>,
    pub precision: u32,
    /// 数据代次：每次成功替换 OHLCV 数据时分配新值，用于缓存和视图身份。
    pub data_id: u64,
    pub data: Arc<Vec<crate::model::market::Candle>>,
    /// 所有数据行均有成交量；空数据按完整处理，由点数列算法单独报告空态。
    pub volume_complete: bool,
    pub time_precision: TimePrecision,
    pub csv_file: Option<String>,
    pub loaded_at: i64,
    pub data_notice: Option<String>,
}

impl AppliedChart {
    pub fn is_favorite(&self, favorites: &crate::model::favorite::FavoriteStore) -> bool {
        self.source == SourceId::TapeHub
            && favorites.contains(
                &self.display_code,
                self.interval,
                self.date_from,
                self.date_to,
            )
    }

    pub fn period_label(&self) -> String {
        let boundary = |date: Option<chrono::NaiveDate>| {
            date.map_or_else(
                || "不限".to_owned(),
                |date| date.format("%Y-%m-%d").to_string(),
            )
        };
        format!(
            "{} | {} ~ {}",
            self.interval.label(),
            boundary(self.date_from),
            boundary(self.date_to)
        )
    }

    fn data_time_range_label(&self) -> Option<String> {
        let first = self.data.first()?;
        let last = self.data.last()?;
        let pattern = match self.interval {
            IntervalId::D1 | IntervalId::W1 | IntervalId::MO1 => "%Y-%m-%d",
            IntervalId::Custom => match self.time_precision {
                TimePrecision::Date => "%Y-%m-%d",
                TimePrecision::DateTime => "%Y-%m-%d %H:%M",
            },
            _ => "%Y-%m-%d %H:%M",
        };
        Some(format!(
            "{} ~ {}",
            fmt_ts(first.time, pattern),
            fmt_ts(last.time, pattern)
        ))
    }

    pub fn status_label(&self) -> String {
        let rows = self.data.len();
        let time_range = self
            .data_time_range_label()
            .map_or_else(String::new, |range| format!(" | {range}"));
        match self.source {
            SourceId::TapeHub => {
                let asset = match (self.asset_type, self.segment) {
                    (Some(asset), Some(segment)) => {
                        format!("{} | {}", asset.label(), segment.label())
                    }
                    (Some(asset), None) => asset.label().to_owned(),
                    (None, _) => "—".to_owned(),
                };
                let exchange = self
                    .exchange
                    .map_or_else(|| "—".to_owned(), |exchange| exchange.label().to_owned());
                format!(
                    "{} | {asset} | {exchange} | 数据 {rows} 行{time_range}",
                    self.provider
                )
            }
            SourceId::LocalCsv => {
                let filename = self.csv_file.as_deref().unwrap_or("本地文件");
                format!("{filename} | 数据 {rows} 行{time_range}")
            }
        }
    }
}

/// K 线图视图参数（固定柱宽、可见切片渲染，水平滚动浏览）。
/// 成交量副图恒为显示；十字光标默认关闭，可用工具栏「十字」按钮开启。
#[derive(Debug, Clone)]
pub struct CandleView {
    pub crosshair: bool,
    /// 当前可见根数（每帧由绘制回写，供状态栏显示）。
    pub visible_count: usize,
    /// 水平滚动偏移（像素；0 = 最早期数据端）。
    pub scroll_x: f32,
    /// 上次绘制的数据根数；变化时滚动锚定到最新一端。
    pub data_len: usize,
}

impl Default for CandleView {
    fn default() -> Self {
        Self {
            crosshair: false,
            visible_count: 0,
            scroll_x: 0.0,
            data_len: 0,
        }
    }
}

/// 选区 / 测量的参数身份快照（格值位级, 转向值, 数据身份），不符即整体失效。
pub type PfSelParams = (u64, u32, Option<u64>);

/// 点数图 / 量数图状态与参数。
#[derive(Debug, Clone)]
pub struct PfState {
    pub box_input: String,
    pub box_value: f64,
    pub box_error: Option<String>,
    pub reversal: u32,
    pub scroll: Vec2,
    pub scroll_to_latest: bool,
    pub data_id: Option<u64>,
    pub view_key: Option<PfKey>,
    /// 最近一次确定性计算失败；同键不重复进入点数列状态机。
    pub failed_calculation: Option<(PfKey, String)>,
    /// 框选格矩形（左键拖拽标记，测量输入；右键菜单触发投射）。
    pub selection: Option<crate::charts::point_figure::PfSelection>,
    /// 框选首尾格（拖拽起点 / 终点格，列, level）：判定首尾标记类型一致性。
    pub selection_ends: Option<((usize, i32), (usize, i32))>,
    /// 框选拖拽进行中的起点格（列, level）。
    pub selection_anchor: Option<(usize, i32)>,
    /// 最近一次测量结果（目标位叠加绘制）。
    pub measurement: Option<crate::charts::point_figure::PfMeasurement>,
    /// 选区 / 测量创建时的参数身份（见 [`PfSelParams`]）。
    pub sel_params: Option<PfSelParams>,
}

impl Default for PfState {
    fn default() -> Self {
        Self {
            box_input: String::new(),
            box_value: 0.0,
            box_error: None,
            reversal: crate::charts::point_figure::DEFAULT_REVERSAL,
            scroll: Vec2::ZERO,
            scroll_to_latest: true,
            data_id: None,
            view_key: None,
            failed_calculation: None,
            selection: None,
            selection_ends: None,
            selection_anchor: None,
            measurement: None,
            sel_params: None,
        }
    }
}

impl PfState {
    pub fn sync_view_key(&mut self, key: PfKey) {
        if self.data_id != Some(key.data_id) {
            self.data_id = Some(key.data_id);
            self.scroll_to_latest = true;
        }
        if self.view_key.as_ref() != Some(&key) {
            self.view_key = Some(key);
            self.scroll_to_latest = true;
        }
    }

    /// 解析箱格值输入：留空或 0 表示自动；非法输入记录错误信息。
    pub fn update_box_from_input(&mut self) {
        let text = self.box_input.trim();
        if text.is_empty() {
            self.box_value = 0.0;
            self.box_error = None;
            return;
        }
        match text.parse::<f64>() {
            Ok(v) if v.is_finite() && v > 0.0 => {
                self.box_value = v;
                self.box_error = None;
            }
            // 浮点字面量模式按数值相等匹配，-0 同样归入自动。
            Ok(0.0) => {
                self.box_value = 0.0;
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
    pub market_request: Option<u64>,
    pub instrument_request: Option<u64>,
    pub csv_request: Option<u64>,
}

impl Tab {
    pub fn new(id: u64, draft: DraftConfig) -> Self {
        Self {
            id,
            draft,
            applied: None,
            candle: CandleView::default(),
            pf: PfState::default(),
            market_request: None,
            instrument_request: None,
            csv_request: None,
        }
    }

    pub fn reset_draft(&mut self) {
        let chart_type = self
            .applied
            .as_ref()
            .map_or(self.draft.chart_type, |applied| applied.chart_type);
        self.draft = DraftConfig::new();
        self.draft.chart_type = chart_type;
        self.instrument_request = None;
        self.csv_request = None;
    }

    pub fn title(&self) -> String {
        match &self.applied {
            Some(applied) => format!("{} / {}", applied.display_code, applied.interval.label()),
            None => "新标签页".to_owned(),
        }
    }

    pub fn can_close(&self, tab_count: usize) -> bool {
        tab_count > 1 || self.applied.is_some()
    }
}

/// 点数图缓存键：数据代次 + 箱格 + 反转 + 精度。
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct PfKey {
    pub data_id: u64,
    pub box_bits: u64,
    pub reversal: u32,
    pub precision: u32,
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

/// 从 K 线数据推断价格精度（小数位数，最多 6）。
pub fn infer_precision(candles: &[crate::model::market::Candle]) -> u32 {
    fn decimals_of(v: f64) -> u32 {
        if !v.is_finite() {
            return 0;
        }
        let mut scaled = v;
        let mut p = 0u32;
        while p < 8 {
            let rounded = scaled.round();
            let tolerance = 8.0 * f64::EPSILON * scaled.abs().max(1.0);
            if (scaled == 0.0 || rounded != 0.0) && (scaled - rounded).abs() <= tolerance {
                return p.min(6);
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
    use crate::model::market::{ASSET_TYPES, AssetType, Candle, ChartType, SourceId};
    use std::sync::Arc;

    #[test]
    fn interval_defaults_cover_all_periods() {
        let d = |y, m, day| chrono::NaiveDate::from_ymd_opt(y, m, day).unwrap();
        let today = d(2026, 11, 24);
        for (interval, expected) in [
            (IntervalId::M5, d(2026, 10, 24)),
            (IntervalId::M15, d(2026, 10, 24)),
            (IntervalId::M30, d(2026, 10, 24)),
            (IntervalId::M60, d(2026, 8, 24)),
            (IntervalId::M120, d(2026, 8, 24)),
            (IntervalId::M240, d(2026, 8, 24)),
            (IntervalId::D1, d(2025, 11, 24)),
            (IntervalId::W1, d(2021, 11, 24)),
            (IntervalId::MO1, d(2006, 11, 24)),
        ] {
            assert_eq!(
                default_date_range_for_interval(interval, today),
                (Some(expected), Some(today))
            );
        }
    }

    #[test]
    fn reselecting_current_interval_intentionally_resets_dates() {
        let mut draft = DraftConfig::new();
        draft.select_interval(IntervalId::D1);
        draft.date_from = chrono::NaiveDate::from_ymd_opt(2026, 1, 1);
        draft.date_to = chrono::NaiveDate::from_ymd_opt(2026, 1, 2);

        let before = crate::model::market::today_utc8();
        draft.select_interval(IntervalId::D1);
        let after = crate::model::market::today_utc8();
        let actual = (draft.date_from, draft.date_to);
        assert!(
            actual == default_date_range_for_interval(IntervalId::D1, before)
                || actual == default_date_range_for_interval(IntervalId::D1, after)
        );
    }

    #[test]
    fn month_subtraction_clamps_to_target_month_end() {
        let d = |y, m, day| chrono::NaiveDate::from_ymd_opt(y, m, day).unwrap();
        assert_eq!(date_months_before(d(2025, 12, 31), 1), d(2025, 11, 30));
        assert_eq!(date_months_before(d(2024, 3, 31), 1), d(2024, 2, 29));
        assert_eq!(date_months_before(d(2024, 2, 29), 12), d(2023, 2, 28));
    }

    fn sample_candles() -> Arc<Vec<Candle>> {
        Arc::new(vec![Candle {
            time: 1_717_372_800,
            open: 10.0,
            high: 11.0,
            low: 9.0,
            close: 10.5,
            volume: Some(100.0),
        }])
    }

    fn applied(chart_type: ChartType) -> AppliedChart {
        AppliedChart {
            source: SourceId::TapeHub,
            provider: "TapeHub".to_owned(),
            requested_provider: Some("auto".to_owned()),
            asset_type: Some(AssetType::Stock),
            display_code: "CN-SSE-600519".to_owned(),
            name: "CN-SSE-600519".to_owned(),
            segment: Some(crate::model::market::MarketSegment::CnStock),
            exchange: Some(crate::model::market::Exchange::Sse),
            chart_type,
            interval: IntervalId::D1,
            date_from: chrono::NaiveDate::from_ymd_opt(2025, 11, 24),
            date_to: chrono::NaiveDate::from_ymd_opt(2026, 11, 24),
            precision: 2,
            data_id: 1,
            data: sample_candles(),
            volume_complete: true,
            time_precision: TimePrecision::DateTime,
            csv_file: None,
            loaded_at: 0,
            data_notice: None,
        }
    }

    fn stock_tab() -> Tab {
        let mut draft = DraftConfig::new();
        draft.asset_type = Some(AssetType::Stock);
        draft.chart_type = ChartType::Candlestick;
        draft.code = "600519".to_owned();
        draft.interval = Some(IntervalId::D1);
        Tab::new(1, draft)
    }

    #[test]
    fn asset_changes_preserve_code_interval_and_dates() {
        let mut draft = DraftConfig::new();
        draft.set_code("au");
        draft.select_asset(AssetType::Commodity);
        assert_eq!(draft.code, "AU");
        draft.segment = Some(MarketSegment::CnMain);
        draft.exchange = Some(Exchange::Shfe);
        draft.select_interval(IntervalId::D1);
        draft.date_from = chrono::NaiveDate::from_ymd_opt(2026, 1, 1);
        draft.date_to = chrono::NaiveDate::from_ymd_opt(2026, 1, 2);

        draft.select_asset(AssetType::Stock);
        assert_eq!(draft.code, "AU");
        assert_eq!(draft.segment, None);
        assert_eq!(draft.exchange, None);
        assert_eq!(draft.interval, Some(IntervalId::D1));
        assert_eq!(draft.date_from, chrono::NaiveDate::from_ymd_opt(2026, 1, 1));
        assert_eq!(draft.date_to, chrono::NaiveDate::from_ymd_opt(2026, 1, 2));

        draft.segment = Some(MarketSegment::CnStock);
        draft.exchange = Some(Exchange::Sse);
        draft.select_asset(AssetType::Stock);
        assert_eq!(draft.code, "AU");
        assert_eq!(draft.segment, Some(MarketSegment::CnStock));
        assert_eq!(draft.exchange, Some(Exchange::Sse));
    }

    #[test]
    fn confirmation_validation_follows_field_order() {
        let mut draft = DraftConfig::new();
        assert_eq!(draft.confirmation_error(), Some("请输入品种代码"));

        draft.set_code("600519");
        assert_eq!(draft.confirmation_error(), Some("请选择时间周期"));
        draft.interval = Some(IntervalId::D1);
        assert_eq!(draft.confirmation_error(), Some("请选择开始日期"));
        draft.date_from = chrono::NaiveDate::from_ymd_opt(2026, 1, 1);
        assert_eq!(draft.confirmation_error(), Some("请选择结束日期"));
        draft.date_to = chrono::NaiveDate::from_ymd_opt(2026, 1, 2);
        assert_eq!(draft.confirmation_error(), Some("请选择资产类型"));

        draft.asset_type = Some(AssetType::Commodity);
        assert_eq!(draft.confirmation_error(), Some("请选择市场分段"));
        draft.segment = Some(MarketSegment::CnMain);
        assert_eq!(draft.confirmation_error(), Some("请选择交易所"));
        draft.exchange = Some(Exchange::Shfe);
        assert_eq!(draft.confirmation_error(), None);
    }

    #[test]
    fn blank_code_is_incomplete_even_when_other_fields_are_set() {
        let mut draft = DraftConfig::new();
        draft.asset_type = Some(AssetType::Stock);
        draft.segment = Some(MarketSegment::CnStock);
        draft.exchange = Some(Exchange::Sse);
        draft.select_interval(IntervalId::D1);
        draft.code = "   ".to_owned();
        assert_eq!(draft.confirmation_error(), Some("请输入品种代码"));
    }

    #[test]
    fn forex_and_crypto_only_require_global_exchange() {
        for asset in [AssetType::Forex, AssetType::Crypto] {
            let mut draft = DraftConfig::new();
            draft.set_code("TEST");
            draft.select_interval(IntervalId::D1);
            draft.asset_type = Some(asset);
            assert_eq!(draft.confirmation_error(), Some("请选择交易所"));
            draft.exchange = Some(Exchange::Global);
            assert_eq!(draft.confirmation_error(), None);
        }
    }

    #[test]
    fn pf_view_key_reanchors_latest_for_box_and_reversal_changes() {
        let key = PfKey {
            data_id: 1,
            box_bits: 1.0f64.to_bits(),
            reversal: 1,
            precision: 2,
        };
        let mut state = PfState {
            scroll_to_latest: false,
            ..Default::default()
        };
        state.sync_view_key(key.clone());
        assert!(state.scroll_to_latest);
        state.scroll_to_latest = false;
        state.sync_view_key(key.clone());
        assert!(!state.scroll_to_latest);

        let mut larger_box = key.clone();
        larger_box.box_bits = 2.0f64.to_bits();
        let mut smaller_box = key.clone();
        smaller_box.box_bits = 0.5f64.to_bits();
        let mut reversal_three = key.clone();
        reversal_three.reversal = 3;
        let mut reversal_five = key.clone();
        reversal_five.reversal = 5;
        for changed in [larger_box, smaller_box, reversal_three, reversal_five, key] {
            state.scroll_to_latest = false;
            state.sync_view_key(changed);
            assert!(state.scroll_to_latest);
        }
    }

    #[test]
    fn blank_tab_title_is_new_tab_page() {
        assert_eq!(stock_tab().title(), "新标签页");
    }

    #[test]
    fn only_tab_is_closable_after_data_is_applied() {
        let mut tab = stock_tab();
        assert!(!tab.can_close(1));
        tab.applied = Some(applied(ChartType::Candlestick));
        assert!(tab.can_close(1));
        assert!(tab.can_close(2));
    }

    #[test]
    fn favorite_state_uses_interval_and_date_range() {
        let chart = applied(ChartType::Candlestick);
        let favorites = crate::model::favorite::FavoriteStore::with_defaults();
        assert!(chart.is_favorite(&favorites));

        let mut other_interval = chart.clone();
        other_interval.interval = IntervalId::M15;
        assert!(!other_interval.is_favorite(&favorites));

        let mut other_dates = chart.clone();
        other_dates.date_from = chrono::NaiveDate::from_ymd_opt(2026, 1, 1);
        assert!(!other_dates.is_favorite(&favorites));
    }

    #[test]
    fn tab_title_and_period_use_applied_standard_metadata() {
        let mut tab = stock_tab();
        tab.applied = Some(applied(ChartType::Candlestick));
        assert_eq!(tab.title(), "CN-SSE-600519 / 日");
        assert_eq!(
            tab.applied.as_ref().unwrap().period_label(),
            "日 | 2025-11-24 ~ 2026-11-24"
        );
        assert_eq!(
            tab.applied.as_ref().unwrap().status_label(),
            "TapeHub | 股票 | CN·Stock | SSE | 数据 1 行 | 2024-06-03 ~ 2024-06-03"
        );
    }

    #[test]
    fn daily_status_uses_date_only_even_when_source_has_time() {
        let mut local = applied(ChartType::Candlestick);
        local.source = SourceId::LocalCsv;
        local.csv_file = Some("demo.csv".to_owned());
        local.time_precision = TimePrecision::DateTime;
        assert_eq!(
            local.status_label(),
            "demo.csv | 数据 1 行 | 2024-06-03 ~ 2024-06-03"
        );
    }

    #[test]
    fn custom_interval_status_uses_source_time_precision() {
        let mut chart = applied(ChartType::Candlestick);
        chart.interval = IntervalId::Custom;
        chart.time_precision = TimePrecision::DateTime;
        assert!(
            chart
                .status_label()
                .ends_with("2024-06-03 08:00 ~ 2024-06-03 08:00")
        );

        chart.time_precision = TimePrecision::Date;
        assert!(chart.status_label().ends_with("2024-06-03 ~ 2024-06-03"));
    }

    #[test]
    fn status_time_range_uses_first_and_last_rows() {
        let mut chart = applied(ChartType::Candlestick);
        chart.interval = IntervalId::M5;
        let timestamp = |value| {
            chrono::DateTime::parse_from_rfc3339(value)
                .unwrap()
                .timestamp()
        };
        let mut data = sample_candles().as_ref().clone();
        data[0].time = timestamp("2024-06-03T09:30:00+08:00");
        let mut last = data[0];
        last.time = timestamp("2024-06-04T15:05:00+08:00");
        data.push(last);
        chart.data = Arc::new(data);

        assert!(
            chart
                .status_label()
                .ends_with("数据 2 行 | 2024-06-03 09:30 ~ 2024-06-04 15:05")
        );
    }

    #[test]
    fn empty_data_status_omits_time_range() {
        let mut chart = applied(ChartType::Candlestick);
        chart.data = Arc::new(Vec::new());
        assert_eq!(
            chart.status_label(),
            "TapeHub | 股票 | CN·Stock | SSE | 数据 0 行"
        );
    }

    #[test]
    fn draft_edits_do_not_change_applied_config() {
        let mut tab = stock_tab();
        tab.applied = Some(applied(ChartType::Candlestick));

        // 修改草稿：代码、周期、图表类型。
        tab.draft.set_code(" 9999 ");
        tab.draft.interval = Some(IntervalId::M5);
        tab.draft.chart_type = ChartType::PointFigure;

        assert_eq!(tab.draft.code, "9999");
        assert_eq!(tab.draft.interval, Some(IntervalId::M5));
        assert_eq!(tab.draft.chart_type, ChartType::PointFigure);

        // 已应用配置保持不变。
        let applied = tab.applied.as_ref().expect("已应用");
        assert_eq!(applied.display_code, "CN-SSE-600519");
        assert_eq!(applied.interval, IntervalId::D1);
        assert_eq!(applied.chart_type, ChartType::Candlestick);
    }

    #[test]
    fn reset_draft_restores_initial_panel_and_preserves_applied_chart() {
        let mut tab = stock_tab();
        tab.draft.pending_csv = Some(PendingCsv {
            filename: "demo.csv".to_owned(),
            candles: sample_candles(),
            time_precision: TimePrecision::Date,
            code: "DEMO".to_owned(),
            name: None,
            interval: IntervalId::Custom,
        });
        tab.draft.provider = ProviderKind::Local;
        tab.instrument_request = Some(9);
        tab.applied = Some(applied(ChartType::Candlestick));

        tab.reset_draft();

        assert_eq!(tab.draft.chart_type, ChartType::Candlestick);
        assert_eq!(
            tab.draft.chart_type,
            tab.applied.as_ref().unwrap().chart_type
        );
        assert_eq!(tab.draft.provider, ProviderKind::TapeHub);
        assert_eq!(tab.draft.feed, DEFAULT_TAPEHUB_FEED);
        assert!(tab.draft.code.is_empty());
        assert_eq!(tab.draft.asset_type, None);
        assert_eq!(tab.draft.segment, None);
        assert_eq!(tab.draft.exchange, None);
        assert_eq!(tab.draft.interval, None);
        assert_eq!(tab.draft.date_from, None);
        assert_eq!(tab.draft.date_to, None);
        assert!(tab.draft.pending_csv.is_none());
        assert_eq!(tab.instrument_request, None);
        assert_eq!(tab.applied.as_ref().unwrap().display_code, "CN-SSE-600519");
    }

    #[test]
    fn box_input_parsing() {
        let mut pf = PfState {
            box_input: " 0.42 ".to_owned(),
            ..Default::default()
        };
        pf.update_box_from_input();
        assert!((pf.box_value - 0.42).abs() < 1e-12);
        assert!(pf.box_error.is_none());

        pf.box_input = "abc".to_owned();
        pf.update_box_from_input();
        assert!(pf.box_error.is_some());

        // 解析为 0 的各种写法均表示自动：清掉上一步的错误并复位格值，
        // 输入 0.5 的中途（"0" → "0." → "0.5"）不会短暂报错。
        for text in [" 0 ", "0.", "0.00", "00", "-0"] {
            pf.box_input = text.to_owned();
            pf.update_box_from_input();
            assert_eq!(pf.box_value, 0.0, "{text:?} 表示自动");
            assert!(pf.box_error.is_none(), "{text:?} 不应报错");
        }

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
                volume: Some(0.0),
            },
            Candle {
                time: 1,
                open: 1.0845,
                high: 1.0851,
                low: 1.0844,
                close: 1.0848,
                volume: Some(0.0),
            },
        ];
        assert_eq!(infer_precision(&candles), 4);
        let integer = vec![Candle {
            time: 0,
            open: 73200.0,
            high: 73300.0,
            low: 73100.0,
            close: 73250.0,
            volume: Some(1.0),
        }];
        assert_eq!(infer_precision(&integer), 0);

        let seven = vec![Candle {
            time: 0,
            open: 1.2345678,
            high: 1.2345679,
            low: 1.2345677,
            close: 1.2345678,
            volume: Some(1.0),
        }];
        assert_eq!(infer_precision(&seven), 6, "精度封顶 6 位");
        let six = vec![Candle {
            time: 0,
            open: 1.234567,
            high: 1.234568,
            low: 1.234566,
            close: 1.234567,
            volume: Some(1.0),
        }];
        assert_eq!(infer_precision(&six), 6, "6 位小数不受封顶影响");

        for value in [1.0e-7, 1.2e-6, 8.0e-6] {
            let tiny = vec![Candle {
                time: 0,
                open: value,
                high: value,
                low: value,
                close: value,
                volume: Some(1.0),
            }];
            let precision = infer_precision(&tiny);
            assert_eq!(precision, 6, "微小非零价格 {value}");
            let formatted = crate::model::market::fmt_price(value, precision);
            assert_ne!(formatted.parse::<f64>().unwrap(), 0.0, "{formatted}");
        }

        let large = vec![Candle {
            time: 0,
            open: 1_000_000_000.01,
            high: 1_000_000_000.01,
            low: 1_000_000_000.01,
            close: 1_000_000_000.01,
            volume: Some(1.0),
        }];
        assert_eq!(infer_precision(&large), 2, "大价格仍保留实际两位小数");
    }

    #[test]
    fn asset_types_listed() {
        assert_eq!(ASSET_TYPES.len(), 4);
    }
}
