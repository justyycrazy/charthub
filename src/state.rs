//! 应用状态：草稿 / 已应用配置、标签页、图表视图参数与数据缓存。

use std::sync::Arc;
use std::time::{Duration, Instant};

use egui::Vec2;
use time::{Date, Month};

use crate::model::market::{
    AssetType, ChartType, Exchange, IntervalId, MarketSegment, SourceId, TimePrecision,
};
use crate::model::timestamp::{
    TsFormat, date_from_ymd, fmt_date, fmt_ts, month_number, today_utc8,
};

/// 最大标签数。
pub const MAX_TABS: usize = 99;
/// 新标签的默认 TapeHub 数据通道。
pub const DEFAULT_TAPEHUB_FEED: &str = "auto";

/// 从 `date` 往前推 `months` 个月，日对日；目标月份没有这一天时取该月最后一天。
/// 超出可表示的年份范围（±9999 年）时钳制到最早日期（调用方传的是今天往前推
/// 1～240 个月，不会触及）。
pub fn date_months_before(date: Date, months: u32) -> Date {
    let (year, month, day) = date.to_calendar_date();
    // 以公元 0 年 1 月为原点把年月折成总月数，跨年的进位交给除法。
    let total_months = i64::from(year) * 12 + i64::from(u8::from(month)) - 1 - i64::from(months);
    let target_year = i32::try_from(total_months.div_euclid(12)).unwrap_or(i32::MIN);
    let target_month = u8::try_from(total_months.rem_euclid(12) + 1)
        .ok()
        .and_then(|m| Month::try_from(m).ok());
    // 先确认目标年月可表示，再取该月的最后一天作为日的上限。
    let target = target_month.and_then(|month| {
        Date::from_calendar_date(target_year, month, 1).ok()?;
        let last_day = month.length(target_year);
        date_from_ymd(
            target_year,
            month_number(month),
            u32::from(day.min(last_day)),
        )
    });
    target.unwrap_or(Date::MIN)
}

pub fn default_date_range_for_interval(
    interval: IntervalId,
    today: Date,
) -> (Option<Date>, Option<Date>) {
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
    /// 周期：由起始几根 K 线的相邻间隔识别（任一对满足条件即可）；
    /// 无法确认或不支持时为 [`IntervalId::Custom`]（显示“未定义”）。
    pub interval: IntervalId,
}

/// 已通过完整性校验的 TapeHub 查询选择：由 [`DraftConfig::confirmed`] 产出，
/// 字段不再是 `Option`，行情请求只能由它发起。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfirmedSelection {
    pub asset_type: AssetType,
    pub segment: Option<MarketSegment>,
    pub exchange: Exchange,
    pub interval: IntervalId,
    pub date_from: Date,
    pub date_to: Date,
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
    pub date_from: Option<Date>,
    /// 日期范围结束（UTC+8 日期，含端点；TapeHub 确认前必填）。
    pub date_to: Option<Date>,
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
        let (from, to) = default_date_range_for_interval(interval, today_utc8());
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

    /// 校验确认所需的全部选择，按界面从上到下的顺序返回第一项缺失的提示。
    pub fn confirmed(&self) -> Result<ConfirmedSelection, &'static str> {
        if self.code.trim().is_empty() {
            return Err("请输入品种代码");
        }
        let interval = self.interval.ok_or("请选择时间周期")?;
        let date_from = self.date_from.ok_or("请选择开始日期")?;
        let date_to = self.date_to.ok_or("请选择结束日期")?;
        let asset_type = self.asset_type.ok_or("请选择资产类型")?;
        // 外汇 / 加密货币没有市场分段这一层。
        let segment = match asset_type {
            AssetType::Stock | AssetType::Commodity => Some(self.segment.ok_or("请选择市场分段")?),
            AssetType::Forex | AssetType::Crypto => None,
        };
        let exchange = self.exchange.ok_or("请选择交易所")?;
        Ok(ConfirmedSelection {
            asset_type,
            segment,
            exchange,
            interval,
            date_from,
            date_to,
        })
    }

    /// 确认前还缺什么；`None` 表示可以确认。
    pub fn confirmation_error(&self) -> Option<&'static str> {
        self.confirmed().err()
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
    pub date_from: Option<Date>,
    pub date_to: Option<Date>,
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
        let boundary = |date: Option<Date>| date.map_or_else(|| "不限".to_owned(), fmt_date);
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
        let format = match self.interval {
            IntervalId::D1 | IntervalId::W1 | IntervalId::MO1 => TsFormat::Date,
            IntervalId::Custom => match self.time_precision {
                TimePrecision::Date => TsFormat::Date,
                TimePrecision::DateTime => TsFormat::Minute,
            },
            _ => TsFormat::Minute,
        };
        Some(format!(
            "{} ~ {}",
            fmt_ts(first.time, format),
            fmt_ts(last.time, format)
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
mod tests;
