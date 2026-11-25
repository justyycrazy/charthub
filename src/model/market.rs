//! 行情领域基础类型：图表类型、品种类型、周期、K 线与品种信息，
//! 以及通用格式化工具。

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
}

/// 时间周期。
/// `Custom`（“未定义”）不在面板可选档位中，仅用于本地导入文件中
/// 无法识别的周期（左侧面板以禁用形式显示）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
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

    pub fn tapehub_asset_type(self) -> &'static str {
        match self {
            Self::CnStock | Self::HkStock | Self::UsStock => "stock",
            Self::CnIndex | Self::HkIndex | Self::UsIndex => "index",
            Self::CnEtf | Self::HkEtf | Self::UsEtf => "etf",
            Self::CnContract => "contract",
            Self::CnMain => "continuous",
            Self::CnWeighted => "weighted-index",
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

    pub fn tapehub_market(self) -> Option<&'static str> {
        match self {
            Self::Sse
            | Self::Szse
            | Self::Bse
            | Self::Shfe
            | Self::Ine
            | Self::Dce
            | Self::Czce
            | Self::Gfex
            | Self::Cffex => Some("CN"),
            Self::Hkex => Some("HK"),
            Self::Nyse | Self::Nasdaq | Self::Cboe => Some("US"),
            Self::Global => None,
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
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct InstrumentRef {
    pub instrument: String,
    pub market: String,
    pub asset_type: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChartSelection {
    pub asset: AssetType,
    pub segment: Option<MarketSegment>,
    pub exchange: Exchange,
}

#[derive(Debug, thiserror::Error)]
pub enum InstrumentSelectionError {
    #[error("品种候选未提供 asset_type，请手动选择资产类型")]
    MissingAssetType,
    #[error("标准品种代码与 market 不一致")]
    InvalidInstrument,
    #[error("当前界面不支持该资产类型：{0}")]
    UnsupportedAssetType(String),
    #[error("当前界面不支持该交易所：{0}")]
    UnsupportedExchange(String),
}

impl InstrumentRef {
    #[cfg(test)]
    pub fn new(instrument: &str, market: &str, asset_type: Option<&str>) -> Self {
        Self {
            instrument: instrument.to_owned(),
            market: market.to_owned(),
            asset_type: asset_type.map(str::to_owned),
        }
    }

    pub fn symbol(&self) -> Option<&str> {
        self.instrument.splitn(3, '-').nth(2)
    }

    pub fn chart_selection(&self) -> Result<ChartSelection, InstrumentSelectionError> {
        let mut parts = self.instrument.splitn(3, '-');
        let market = parts
            .next()
            .ok_or(InstrumentSelectionError::InvalidInstrument)?;
        let exchange_code = parts
            .next()
            .ok_or(InstrumentSelectionError::InvalidInstrument)?;
        let symbol = parts
            .next()
            .ok_or(InstrumentSelectionError::InvalidInstrument)?;
        if symbol.is_empty() || market != self.market {
            return Err(InstrumentSelectionError::InvalidInstrument);
        }
        let kind = self
            .asset_type
            .as_deref()
            .ok_or(InstrumentSelectionError::MissingAssetType)?;
        let (asset, segment) = match kind {
            "stock" | "index" | "etf" => {
                let segment = match (market, kind) {
                    ("CN", "stock") => MarketSegment::CnStock,
                    ("CN", "index") => MarketSegment::CnIndex,
                    ("CN", "etf") => MarketSegment::CnEtf,
                    ("HK", "stock") => MarketSegment::HkStock,
                    ("HK", "index") => MarketSegment::HkIndex,
                    ("HK", "etf") => MarketSegment::HkEtf,
                    ("US", "stock") => MarketSegment::UsStock,
                    ("US", "index") => MarketSegment::UsIndex,
                    ("US", "etf") => MarketSegment::UsEtf,
                    _ => return Err(InstrumentSelectionError::InvalidInstrument),
                };
                (AssetType::Stock, Some(segment))
            }
            "contract" if market == "CN" => (AssetType::Commodity, Some(MarketSegment::CnContract)),
            "continuous" if market == "CN" => (AssetType::Commodity, Some(MarketSegment::CnMain)),
            "weighted-index" if market == "CN" => {
                (AssetType::Commodity, Some(MarketSegment::CnWeighted))
            }
            "forex" if market == "GLOBAL" && exchange_code == "OTC" => (AssetType::Forex, None),
            "crypto" if market == "GLOBAL" && exchange_code == "CRYPTO" => {
                (AssetType::Crypto, None)
            }
            _ => {
                if matches!(
                    kind,
                    "stock"
                        | "index"
                        | "etf"
                        | "contract"
                        | "continuous"
                        | "weighted-index"
                        | "forex"
                        | "crypto"
                ) {
                    return Err(InstrumentSelectionError::InvalidInstrument);
                }
                return Err(InstrumentSelectionError::UnsupportedAssetType(
                    kind.to_owned(),
                ));
            }
        };
        let exchange = if matches!(asset, AssetType::Forex | AssetType::Crypto) {
            Exchange::Global
        } else {
            match exchange_code {
                "SSE" => Exchange::Sse,
                "SZSE" => Exchange::Szse,
                "BSE" => Exchange::Bse,
                "HKEX" => Exchange::Hkex,
                "NYSE" => Exchange::Nyse,
                "NASDAQ" => Exchange::Nasdaq,
                "CBOE" => Exchange::Cboe,
                "SHFE" => Exchange::Shfe,
                "INE" => Exchange::Ine,
                "DCE" => Exchange::Dce,
                "CZCE" => Exchange::Czce,
                "GFEX" => Exchange::Gfex,
                "CFFEX" => Exchange::Cffex,
                other => {
                    return Err(InstrumentSelectionError::UnsupportedExchange(
                        other.to_owned(),
                    ));
                }
            }
        };
        if let Some(segment) = segment
            && !Exchange::rows_for_segment(segment)
                .iter()
                .flat_map(|row| row.iter())
                .any(|candidate| *candidate == exchange)
        {
            return Err(InstrumentSelectionError::UnsupportedExchange(
                exchange_code.to_owned(),
            ));
        }
        Ok(ChartSelection {
            asset,
            segment,
            exchange,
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

    /// 日历周期行；不含 `Custom`（“未定义”仅本地文件无法识别周期时以
    /// 禁用形式显示，不作为可选档位）。
    pub const CALENDAR_ROW: [IntervalId; 3] = [Self::D1, Self::W1, Self::MO1];

    /// 有效周期列表，仅供确定性测试夹具与映射测试使用。
    #[cfg(test)]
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

    #[cfg(test)]
    pub fn intervals_for(_asset: AssetType) -> &'static [IntervalId] {
        &Self::SELECTABLE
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

    /// ASCII 周期代码，用于导出文件名（例如 `600519.SH_1d.csv`、`BTCUSD_60m.csv`）。
    #[cfg(test)]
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

    pub fn tapehub_code(self) -> Option<&'static str> {
        match self {
            Self::M5 => Some("PT5M"),
            Self::M15 => Some("PT15M"),
            Self::M30 => Some("PT30M"),
            Self::M60 => Some("PT1H"),
            Self::M120 => Some("PT2H"),
            Self::M240 => Some("PT4H"),
            Self::D1 => Some("P1D"),
            Self::W1 => Some("P1W"),
            Self::MO1 => Some("P1M"),
            Self::Custom => None,
        }
    }

    #[cfg(test)]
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

    /// 由分钟数反查周期（文件名后缀与内容周期识别共用）；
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

/// 原始数据的时间精度，用于保留仅日期与带时间数据的显示差异。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimePrecision {
    Date,
    DateTime,
}

/// 一根 OHLCV；部分外汇和加密数据源不提供成交量。
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Candle {
    pub time: i64,
    pub open: f64,
    pub high: f64,
    pub low: f64,
    pub close: f64,
    pub volume: Option<f64>,
}

impl Candle {
    /// 校验 OHLC 关系与数值合法性（有限、大于零，已有成交量非负）。
    pub fn is_valid(&self) -> bool {
        let prices_ok = [self.open, self.high, self.low, self.close]
            .iter()
            .all(|v| v.is_finite() && *v > 0.0);
        prices_ok
            && self.volume.is_none_or(|v| v.is_finite() && v >= 0.0)
            && self.high >= self.open.max(self.close)
            && self.low <= self.open.min(self.close)
            && self.time >= 0
    }
}

/// 输入框代码：裁剪左右空白、ASCII 大写，只保留字母、数字、`.`、`-`。
pub fn sanitize_code_input(raw: &str) -> String {
    raw.trim()
        .chars()
        .map(|c| c.to_ascii_uppercase())
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-'))
        .collect()
}

/// UTC+8 固定偏移（秒）。
pub const UTC8_OFFSET_SECONDS: i32 = 8 * 3600;

/// 价格按精度格式化；会被定点格式舍入为零的非零极小值改用科学计数法。
pub fn fmt_price(v: f64, precision: u32) -> String {
    if !v.is_finite() {
        return "—".to_owned();
    }
    let width = precision as usize;
    let formatted = format!("{v:.width$}");
    if v != 0.0
        && formatted
            .bytes()
            .all(|byte| matches!(byte, b'0' | b'.' | b'-'))
    {
        format!("{v:.width$e}")
    } else {
        formatted
    }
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
    let covers_all = candles
        .first()
        .zip(candles.last())
        .and_then(|(first, last)| ts_date_utc8(first.time).zip(ts_date_utc8(last.time)))
        .is_some_and(|(first, last)| {
            from.is_none_or(|date| date <= first) && to.is_none_or(|date| date >= last)
        });
    if candles.is_empty() || covers_all {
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

/// 当前 Unix 时间戳（秒）；行情时间解析与格式化由 chrono 负责。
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
    fn instrument_reference_projects_without_changing_identity() {
        let reference = InstrumentRef::new("CN-SHFE-AU", "CN", Some("continuous"));
        let selection = reference.chart_selection().unwrap();
        assert_eq!(reference.symbol(), Some("AU"));
        assert_eq!(reference.asset_type.as_deref(), Some("continuous"));
        assert_eq!(selection.asset, AssetType::Commodity);
        assert_eq!(selection.segment, Some(MarketSegment::CnMain));
        assert_eq!(selection.exchange, Exchange::Shfe);

        let option = InstrumentRef::new("CN-DCE-M2701-C-3500", "CN", Some("commodity-option"));
        assert_eq!(option.symbol(), Some("M2701-C-3500"));
    }

    #[test]
    fn instrument_reference_rejects_inconsistent_market() {
        let reference = InstrumentRef::new("CN-SSE-600519", "HK", Some("stock"));
        assert!(matches!(
            reference.chart_selection(),
            Err(InstrumentSelectionError::InvalidInstrument)
        ));
    }

    #[test]
    fn instrument_reference_rejects_cross_market_exchange_and_namespace() {
        let cross_market = InstrumentRef::new("HK-SSE-0001", "HK", Some("stock"));
        assert!(matches!(
            cross_market.chart_selection(),
            Err(InstrumentSelectionError::UnsupportedExchange(code)) if code == "SSE"
        ));

        let wrong_namespace = InstrumentRef::new("GLOBAL-CRYPTO-BTCUSD", "GLOBAL", Some("forex"));
        assert!(matches!(
            wrong_namespace.chart_selection(),
            Err(InstrumentSelectionError::InvalidInstrument)
        ));

        let unknown = InstrumentRef::new("CN-SSE-0001", "CN", Some("unknown-kind"));
        assert!(matches!(
            unknown.chart_selection(),
            Err(InstrumentSelectionError::UnsupportedAssetType(kind)) if kind == "unknown-kind"
        ));
    }

    #[test]
    fn code_input_uppercases_trims_and_filters_to_whitelist() {
        assert_eq!(sanitize_code_input(" \t au/26_01.-x? "), "AU2601.-X");
        assert_eq!(sanitize_code_input(" a u "), "AU");
        assert_eq!(sanitize_code_input(" 黄au "), "AU");
        assert_eq!(sanitize_code_input(" -br.k- "), "-BR.K-");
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
        // 两行布局：日内 6 个，日历 3 个；「未定义」不在可选行。
        assert_eq!(IntervalId::INTRADAY_ROW.len(), 6);
        assert_eq!(IntervalId::CALENDAR_ROW.len(), 3);
        assert!(!IntervalId::CALENDAR_ROW.contains(&IntervalId::Custom));
    }

    #[test]
    fn ascii_interval_codes_for_export_filenames() {
        assert_eq!(IntervalId::D1.ascii(), "1d");
        assert_eq!(IntervalId::M60.ascii(), "60m");
        assert_eq!(IntervalId::M240.ascii(), "240m");
        assert_eq!(IntervalId::Custom.ascii(), "custom");
    }

    #[test]
    fn price_format_preserves_nonzero_values_below_fixed_precision() {
        assert_eq!(fmt_price(1.234567, 6), "1.234567");
        assert_eq!(fmt_price(0.0, 6), "0.000000");
        assert_eq!(fmt_price(1.235e-7, 6), "1.235000e-7");
        assert_eq!(fmt_price(-1.235e-7, 6), "-1.235000e-7");
        assert_eq!(fmt_price(8.0e-6, 6), "0.000008");
    }

    #[test]
    fn candle_validity_checks_ohlc_relations() {
        let ok = Candle {
            time: 1_717_372_800,
            open: 10.0,
            high: 11.0,
            low: 9.5,
            close: 10.5,
            volume: Some(100.0),
        };
        assert!(ok.is_valid());
        let bad_high = Candle { high: 9.0, ..ok };
        assert!(!bad_high.is_valid());
        let bad_low = Candle { low: 10.6, ..ok };
        assert!(!bad_low.is_valid());
        let negative_volume = Candle {
            volume: Some(-1.0),
            ..ok
        };
        assert!(!negative_volume.is_valid());
        let missing_volume = Candle { volume: None, ..ok };
        assert!(missing_volume.is_valid());
        let nan = Candle {
            close: f64::NAN,
            ..ok
        };
        assert!(!nan.is_valid());
    }

    #[test]
    fn date_filter_reuses_arc_when_range_covers_all_data() {
        let timestamp = |value| DateTime::parse_from_rfc3339(value).unwrap().timestamp();
        let first = Candle {
            time: timestamp("2024-06-03T09:30:00+08:00"),
            open: 10.0,
            high: 11.0,
            low: 9.0,
            close: 10.5,
            volume: Some(100.0),
        };
        let candles = std::sync::Arc::new(vec![
            first,
            Candle {
                time: timestamp("2024-06-04T09:30:00+08:00"),
                ..first
            },
        ]);
        let from = ts_date_utc8(candles[0].time);
        let to = ts_date_utc8(candles[1].time);

        let full = filter_by_date_range(candles.clone(), from, to);
        assert!(std::sync::Arc::ptr_eq(&full, &candles));

        let partial = filter_by_date_range(candles.clone(), from, from);
        assert!(!std::sync::Arc::ptr_eq(&partial, &candles));
        assert_eq!(partial.len(), 1);
        assert_eq!(partial[0].time, candles[0].time);

        let empty = std::sync::Arc::new(Vec::new());
        let filtered_empty = filter_by_date_range(empty.clone(), from, to);
        assert!(std::sync::Arc::ptr_eq(&filtered_empty, &empty));
    }
}
