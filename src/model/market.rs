//! 行情领域基础类型：图表类型、品种类型、周期、K 线与品种信息，
//! 以及代码规范化与通用格式化工具。

use chrono::{DateTime, FixedOffset};
use serde::{Deserialize, Serialize};

/// 图表类型：K 线图、点数图、量数图。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ChartType {
    Candlestick,
    PointFigure,
    VolumeNumber,
}

impl ChartType {
    pub fn label(self) -> &'static str {
        match self {
            Self::Candlestick => "K线图",
            Self::PointFigure => "点数图",
            Self::VolumeNumber => "量数图",
        }
    }

    pub fn short(self) -> &'static str {
        match self {
            Self::Candlestick => "K线",
            Self::PointFigure => "点数",
            Self::VolumeNumber => "量数",
        }
    }
}

pub const CHART_TYPES: [ChartType; 3] = [
    ChartType::Candlestick,
    ChartType::PointFigure,
    ChartType::VolumeNumber,
];

/// 品种类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AssetType {
    Stock,
    Commodity,
    Forex,
    Crypto,
}

pub const ASSET_TYPES: [AssetType; 4] = [
    AssetType::Stock,
    AssetType::Commodity,
    AssetType::Forex,
    AssetType::Crypto,
];

impl AssetType {
    /// 数据资产行的显示名（第二项按行情语境称为“期货”）。
    pub fn label(self) -> &'static str {
        match self {
            Self::Stock => "股票",
            Self::Commodity => "期货",
            Self::Forex => "外汇",
            Self::Crypto => "加密货币",
        }
    }

    pub fn code_hint(self) -> &'static str {
        match self {
            Self::Stock => "例如 600519",
            Self::Commodity => "例如 AU2506",
            Self::Forex => "例如 EURUSD",
            Self::Crypto => "例如 BTCUSDT",
        }
    }
}

/// 时间周期。
/// `Custom`（“未定义”）为时间周期行的可选档位之一，同时用于本地导入
/// 文件中无法识别的周期。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum IntervalId {
    M5,
    M15,
    M30,
    M60,
    M120,
    M240,
    D1,
    W1,
    MO1,
    Custom,
}

/// 数据资产下的子市场段（仅股票与期货有）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MarketSegment {
    CnStock,
    CnIndex,
    CnEtf,
    HkStock,
    HkIndex,
    HkEtf,
    UsStock,
    UsIndex,
    UsEtf,
    CnContract,
    CnMain,
    CnWeighted,
}

impl MarketSegment {
    pub fn label(self) -> &'static str {
        match self {
            Self::CnStock => "CN·Stock",
            Self::CnIndex => "CN·Index",
            Self::CnEtf => "CN·ETF",
            Self::HkStock => "HK·Stock",
            Self::HkIndex => "HK·Index",
            Self::HkEtf => "HK·ETF",
            Self::UsStock => "US·Stock",
            Self::UsIndex => "US·Index",
            Self::UsEtf => "US·ETF",
            Self::CnContract => "CN·合约",
            Self::CnMain => "CN·主连",
            Self::CnWeighted => "CN·加权",
        }
    }

    /// 该段所属的数据资产（供测试与后续扩展使用）。
    #[allow(dead_code)]
    pub fn asset(self) -> AssetType {
        match self {
            Self::CnContract | Self::CnMain | Self::CnWeighted => AssetType::Commodity,
            _ => AssetType::Stock,
        }
    }

    /// 某数据资产的默认段（外汇 / 加密货币无段）。
    pub fn default_for(asset: AssetType) -> Option<Self> {
        match asset {
            AssetType::Stock => Some(Self::CnStock),
            AssetType::Commodity => Some(Self::CnContract),
            _ => None,
        }
    }

    /// 股票的分段行：CN / HK / US 各一行。
    pub const STOCK_GROUPS: [&'static [MarketSegment]; 3] = [
        &[Self::CnStock, Self::CnIndex, Self::CnEtf],
        &[Self::HkStock, Self::HkIndex, Self::HkEtf],
        &[Self::UsStock, Self::UsIndex, Self::UsEtf],
    ];

    /// 期货的分段行：一行。
    pub const FUTURES_GROUPS: [&'static [MarketSegment]; 1] =
        [&[Self::CnContract, Self::CnMain, Self::CnWeighted]];

    /// 某数据资产的分段行列表（外汇 / 加密货币为空）。
    pub fn groups_for(asset: AssetType) -> &'static [&'static [MarketSegment]] {
        match asset {
            AssetType::Stock => &Self::STOCK_GROUPS,
            AssetType::Commodity => &Self::FUTURES_GROUPS,
            _ => &[],
        }
    }
}

/// 交易所（子市场段之下；外汇 / 加密货币固定为 GLOBAL）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Exchange {
    Sse,
    Szse,
    Bse,
    Hkex,
    Nyse,
    Nasdaq,
    Cboe,
    Shfe,
    Ine,
    Dce,
    Czce,
    Gfex,
    Cffex,
    Global,
}

impl Exchange {
    pub fn label(self) -> &'static str {
        match self {
            Self::Sse => "SSE",
            Self::Szse => "SZSE",
            Self::Bse => "BSE",
            Self::Hkex => "HKEX",
            Self::Nyse => "NYSE",
            Self::Nasdaq => "NASDAQ",
            Self::Cboe => "CBOE",
            Self::Shfe => "SHFE",
            Self::Ine => "INE",
            Self::Dce => "DCE",
            Self::Czce => "CZCE",
            Self::Gfex => "GFEX",
            Self::Cffex => "CFFEX",
            Self::Global => "GLOBAL",
        }
    }

    /// 子市场段对应的交易所分组行（期货为两行）。
    pub fn rows_for_segment(segment: MarketSegment) -> &'static [&'static [Exchange]] {
        match segment {
            MarketSegment::CnStock | MarketSegment::CnIndex | MarketSegment::CnEtf => {
                &[&[Self::Sse, Self::Szse, Self::Bse]]
            }
            MarketSegment::HkStock | MarketSegment::HkIndex | MarketSegment::HkEtf => {
                &[&[Self::Hkex]]
            }
            MarketSegment::UsStock | MarketSegment::UsIndex | MarketSegment::UsEtf => {
                &[&[Self::Nyse, Self::Nasdaq, Self::Cboe]]
            }
            MarketSegment::CnContract | MarketSegment::CnMain | MarketSegment::CnWeighted => &[
                &[Self::Shfe, Self::Ine, Self::Dce, Self::Czce, Self::Gfex],
                &[Self::Cffex],
            ],
        }
    }

    /// 外汇 / 加密货币（无子市场段）：单一 GLOBAL。
    pub fn global_rows() -> &'static [&'static [Exchange]] {
        &[&[Self::Global]]
    }

    /// 子市场段的默认交易所。
    pub fn default_for_segment(segment: MarketSegment) -> Self {
        match segment {
            MarketSegment::CnStock | MarketSegment::CnIndex | MarketSegment::CnEtf => Self::Sse,
            MarketSegment::HkStock | MarketSegment::HkIndex | MarketSegment::HkEtf => Self::Hkex,
            MarketSegment::UsStock | MarketSegment::UsIndex | MarketSegment::UsEtf => Self::Nyse,
            MarketSegment::CnContract | MarketSegment::CnMain | MarketSegment::CnWeighted => {
                Self::Shfe
            }
        }
    }

    /// 由（可选）子市场段推导默认交易所；外汇 / 加密货币为 GLOBAL。
    pub fn default_exchange(segment: Option<MarketSegment>) -> Option<Self> {
        Some(match segment {
            Some(seg) => Self::default_for_segment(seg),
            None => Self::Global,
        })
    }
}

impl IntervalId {
    /// 日内周期行（全部数据资产统一）。
    pub const INTRADAY_ROW: [IntervalId; 6] = [
        Self::M5,
        Self::M15,
        Self::M30,
        Self::M60,
        Self::M120,
        Self::M240,
    ];

    /// 日历周期行；`Custom`（“未定义”）为普通可选档位。
    pub const CALENDAR_ROW: [IntervalId; 4] = [Self::D1, Self::W1, Self::MO1, Self::Custom];

    /// 可选周期列表（全部数据资产统一，含 `Custom`）。
    pub const SELECTABLE: [IntervalId; 10] = [
        Self::M5,
        Self::M15,
        Self::M30,
        Self::M60,
        Self::M120,
        Self::M240,
        Self::D1,
        Self::W1,
        Self::MO1,
        Self::Custom,
    ];

    /// 可选周期列表（全部数据资产统一，含 `Custom`）。
    pub fn intervals_for(_asset: AssetType) -> &'static [IntervalId] {
        &Self::SELECTABLE
    }

    /// 默认周期：日线（所有内置 Mock 品种均有日线，符合“默认使用日线”规则）。
    pub fn default_for(_asset: AssetType) -> Self {
        Self::D1
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::M5 => "5分",
            Self::M15 => "15分",
            Self::M30 => "30分",
            Self::M60 => "60分",
            Self::M120 => "120分",
            Self::M240 => "240分",
            Self::D1 => "日",
            Self::W1 => "周",
            Self::MO1 => "月",
            Self::Custom => "未定义",
        }
    }

    /// ASCII 周期代码，用于导出文件名（例如 `600519.SH_1d.csv`、`BTCUSDT_60m.csv`）。
    pub fn ascii(self) -> &'static str {
        match self {
            Self::M5 => "5m",
            Self::M15 => "15m",
            Self::M30 => "30m",
            Self::M60 => "60m",
            Self::M120 => "120m",
            Self::M240 => "240m",
            Self::D1 => "1d",
            Self::W1 => "1w",
            Self::MO1 => "1M",
            Self::Custom => "custom",
        }
    }

    pub fn seconds(self) -> i64 {
        match self {
            Self::M5 => 300,
            Self::M15 => 900,
            Self::M30 => 1_800,
            Self::M60 => 3_600,
            Self::M120 => 7_200,
            Self::M240 => 14_400,
            Self::D1 => 86_400,
            Self::W1 => 604_800,
            Self::MO1 => 2_592_000,
            // “未定义”取独立大间隔，不与任何已知周期重合。
            Self::Custom => 999_999_999,
        }
    }

    /// 由分钟数反查周期（用于从 MT 系导出文件名后缀推断周期）；
    /// 无对应可选变体（如通达信的 45 分钟）返回 None。
    pub fn from_minutes(mins: i64) -> Option<Self> {
        Some(match mins {
            5 => Self::M5,
            15 => Self::M15,
            30 => Self::M30,
            60 => Self::M60,
            120 => Self::M120,
            240 => Self::M240,
            1_440 => Self::D1,
            10_080 => Self::W1,
            43_200 => Self::MO1,
            _ => return None,
        })
    }
}

/// 行情来源。本地 CSV 属于文件来源，不是第二个网络数据源。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SourceId {
    TapeHub,
    LocalCsv,
}

impl SourceId {
    pub fn short(self) -> &'static str {
        match self {
            Self::TapeHub => "TapeHub",
            Self::LocalCsv => "本地",
        }
    }
}

/// 一根 OHLCV。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Candle {
    pub time: i64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: f64,
}

impl Candle {
    /// 校验 OHLC 关系与数值合法性（有限、大于零、量非负）。
    pub fn is_valid(&self) -> bool {
        let prices_ok = [self.open, self.high, self.low, self.close]
            .iter()
            .all(|v| v.is_finite() && *v > 0.0);
        prices_ok
            && self.volume.is_finite()
            && self.volume >= 0.0
            && self.high >= self.open.max(self.close)
            && self.low <= self.open.min(self.close)
            && self.time >= 0
    }
}

/// 品种信息（Mock 与未来真实数据源共用）。
#[derive(Debug, Clone)]
pub struct InstrumentInfo {
    pub id: String,
    pub name: String,
    pub market: String,
    /// 品种所属类型（保留在信息结构中，供未来数据源与展示使用）。
    #[allow(dead_code)]
    pub asset: AssetType,
    pub base_price: f64,
    pub precision: u32,
    pub base_volume: f64,
}

/// 品种代码规范化：
/// - 去除首尾与内部所有空白；
/// - 统一转为大写；
/// - 外汇与加密货币移除斜杠（EUR/USD → EURUSD）。
pub fn normalize_code(asset: AssetType, raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect::<String>()
        .to_uppercase();
    match asset {
        AssetType::Forex | AssetType::Crypto => cleaned.replace('/', ""),
        _ => cleaned,
    }
}

/// UTC+8 固定偏移（秒）。
pub const UTC8_OFFSET_SECONDS: i32 = 8 * 3600;

/// 价格按精度格式化。
pub fn fmt_price(v: f64, precision: u32) -> String {
    if !v.is_finite() {
        return "—".to_owned();
    }
    format!("{v:.width$}", width = precision as usize)
}

/// 成交量格式化（中文单位）。
pub fn fmt_volume(v: f64) -> String {
    if !v.is_finite() || v < 0.0 {
        return "—".to_owned();
    }
    if v >= 1e8 {
        format!("{:.2}亿", v / 1e8)
    } else if v >= 1e4 {
        format!("{:.2}万", v / 1e4)
    } else if v >= 1.0 {
        format!("{v:.0}")
    } else {
        format!("{v:.2}")
    }
}

/// Unix 时间戳按 UTC+8 格式化。
pub fn fmt_ts(ts: i64, pattern: &str) -> String {
    let offset = match FixedOffset::east_opt(UTC8_OFFSET_SECONDS) {
        Some(o) => o,
        None => return "—".to_owned(),
    };
    match DateTime::from_timestamp(ts, 0) {
        Some(dt) => dt.with_timezone(&offset).format(pattern).to_string(),
        None => "—".to_owned(),
    }
}

/// 时间戳对应的 UTC+8 日期（与 [`fmt_ts`] 显示一致）。
pub fn ts_date_utc8(ts: i64) -> Option<chrono::NaiveDate> {
    let offset = FixedOffset::east_opt(UTC8_OFFSET_SECONDS)?;
    DateTime::from_timestamp(ts, 0).map(|dt| dt.with_timezone(&offset).date_naive())
}

/// 当前 UTC+8 日期（与数据 / 状态栏日期口径一致）。
pub fn today_utc8() -> chrono::NaiveDate {
    (chrono::Utc::now() + chrono::Duration::hours(8)).date_naive()
}

/// 按日期范围（UTC+8 日期，含端点）过滤 K 线；端点为 None 表示不限制。
/// 范围内无数据时返回空集，图表显示空态提示。
pub fn filter_by_date_range(
    candles: std::sync::Arc<Vec<Candle>>,
    from: Option<chrono::NaiveDate>,
    to: Option<chrono::NaiveDate>,
) -> std::sync::Arc<Vec<Candle>> {
    if from.is_none() && to.is_none() {
        return candles;
    }
    std::sync::Arc::new(
        candles
            .iter()
            .filter(|c| match ts_date_utc8(c.time) {
                Some(d) => from.is_none_or(|f| d >= f) && to.is_none_or(|t| d <= t),
                None => false,
            })
            .cloned()
            .collect(),
    )
}

/// 当前 Unix 时间戳（秒）。用 std::time 获取，chrono 无需启用 clock 特性（减小体积）。
pub fn now_ts() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalize_forex_removes_slash_and_spaces() {
        assert_eq!(normalize_code(AssetType::Forex, " EUR/USD "), "EURUSD");
        assert_eq!(normalize_code(AssetType::Forex, "eur/usd"), "EURUSD");
        assert_eq!(normalize_code(AssetType::Forex, " e ur /u sd "), "EURUSD");
    }

    #[test]
    fn normalize_crypto_removes_slash() {
        assert_eq!(normalize_code(AssetType::Crypto, "BTC/USDT"), "BTCUSDT");
        assert_eq!(normalize_code(AssetType::Crypto, " btc / usdt "), "BTCUSDT");
    }

    #[test]
    fn normalize_stock_keeps_code_uppercased() {
        assert_eq!(normalize_code(AssetType::Stock, " 600519 "), "600519");
        assert_eq!(normalize_code(AssetType::Stock, "60 0519"), "600519");
        assert_eq!(normalize_code(AssetType::Commodity, " au2506 "), "AU2506");
    }

    #[test]
    fn intervals_are_unified_across_asset_types() {
        // 全部数据资产共用同一套可选周期。
        let expected = &[
            IntervalId::M5,
            IntervalId::M15,
            IntervalId::M30,
            IntervalId::M60,
            IntervalId::M120,
            IntervalId::M240,
            IntervalId::D1,
            IntervalId::W1,
            IntervalId::MO1,
            IntervalId::Custom,
        ];
        for asset in ASSET_TYPES {
            assert_eq!(IntervalId::intervals_for(asset), expected);
        }
        // 默认周期为日线。
        for asset in ASSET_TYPES {
            assert_eq!(IntervalId::default_for(asset), IntervalId::D1);
        }
        // 两行布局：日内 6 个，日历 4 个（含“未定义”）。
        assert_eq!(IntervalId::INTRADAY_ROW.len(), 6);
        assert_eq!(IntervalId::CALENDAR_ROW.len(), 4);
    }

    #[test]
    fn ascii_interval_codes_for_export_filenames() {
        assert_eq!(IntervalId::D1.ascii(), "1d");
        assert_eq!(IntervalId::M60.ascii(), "60m");
        assert_eq!(IntervalId::M240.ascii(), "240m");
        assert_eq!(IntervalId::Custom.ascii(), "custom");
    }

    #[test]
    fn candle_validity_checks_ohlc_relations() {
        let ok = Candle {
            time: 1_717_372_800,
            open: 10.0,
            high: 11.0,
            low: 9.5,
            close: 10.5,
            volume: 100.0,
        };
        assert!(ok.is_valid());
        let bad_high = Candle { high: 9.0, ..ok };
        assert!(!bad_high.is_valid());
        let bad_low = Candle { low: 10.6, ..ok };
        assert!(!bad_low.is_valid());
        let negative_volume = Candle { volume: -1.0, ..ok };
        assert!(!negative_volume.is_valid());
        let nan = Candle {
            close: f64::NAN,
            ..ok
        };
        assert!(!nan.is_valid());
    }
}
