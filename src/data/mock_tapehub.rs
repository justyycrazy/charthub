//! MockTapeHub：确定性模拟行情数据源。
//!
//! - 每次生成约 150 根 OHLCV；
//! - 以「品种代码 | 周期 | refresh_seed」构造确定性随机种子，相同输入生成相同数据；
//! - 支持未知代码：按代码哈希生成稳定的 Mock 品种；
//! - 不发任何网络请求。

use crate::data::{DataError, MarketProvider};
use crate::model::market::{normalize_code, AssetType, Candle, InstrumentInfo, IntervalId};

/// Mock 行情 K 线数量。
pub const CANDLE_COUNT: usize = 150;

/// 生成时间轴的固定基准时间：2024-06-03 00:00:00 UTC（周一）。
pub const BASE_TS: i64 = 1_717_372_800;

// ---------------------------------------------------------------------------
// 确定性随机：FNV-1a 哈希 + SplitMix64（不引入 rand，保证跨平台确定性）
// ---------------------------------------------------------------------------

pub fn fnv1a64(bytes: &[u8]) -> u64 {
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in bytes {
        hash ^= b as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

pub struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    pub fn new(seed: u64) -> Self {
        Self { state: seed }
    }

    pub fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    pub fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
}

// ---------------------------------------------------------------------------
// 内置品种与品种解析
// ---------------------------------------------------------------------------

fn inst(
    id: &str,
    name: &str,
    market: &str,
    asset: AssetType,
    base_price: f64,
    precision: u32,
    base_volume: f64,
) -> InstrumentInfo {
    InstrumentInfo {
        id: id.to_owned(),
        name: name.to_owned(),
        market: market.to_owned(),
        asset,
        base_price,
        precision,
        base_volume,
    }
}

/// 内置品种表。
pub fn registry(asset: AssetType) -> Vec<InstrumentInfo> {
    match asset {
        AssetType::Stock => vec![
            inst(
                "600519.SH",
                "贵州茅台",
                "A股 · 沪市",
                AssetType::Stock,
                1450.0,
                2,
                30000.0,
            ),
            inst(
                "300750.SZ",
                "宁德时代",
                "A股 · 深市",
                AssetType::Stock,
                192.0,
                2,
                45000.0,
            ),
            inst(
                "601318.SH",
                "中国平安",
                "A股 · 沪市",
                AssetType::Stock,
                48.5,
                2,
                60000.0,
            ),
        ],
        AssetType::Commodity => vec![
            inst(
                "AU9999",
                "黄金主力",
                "上期所",
                AssetType::Commodity,
                485.0,
                2,
                12000.0,
            ),
            inst(
                "CU9999",
                "沪铜主力",
                "上期所",
                AssetType::Commodity,
                73200.0,
                2,
                6000.0,
            ),
            inst(
                "M9999",
                "豆粕主力",
                "大商所",
                AssetType::Commodity,
                3180.0,
                2,
                30000.0,
            ),
        ],
        AssetType::Forex => vec![
            inst(
                "EURUSD",
                "欧元/美元",
                "外汇现货",
                AssetType::Forex,
                1.08420,
                5,
                15000.0,
            ),
            inst(
                "USDJPY",
                "美元/日元",
                "外汇现货",
                AssetType::Forex,
                152.360,
                3,
                12000.0,
            ),
            inst(
                "GBPUSD",
                "英镑/美元",
                "外汇现货",
                AssetType::Forex,
                1.27180,
                5,
                11000.0,
            ),
        ],
        AssetType::Crypto => vec![
            inst(
                "BTCUSDT",
                "比特币",
                "加密货币现货",
                AssetType::Crypto,
                68250.0,
                2,
                900.0,
            ),
            inst(
                "ETHUSDT",
                "以太坊",
                "加密货币现货",
                AssetType::Crypto,
                3520.0,
                2,
                2600.0,
            ),
            inst(
                "SOLUSDT",
                "Solana",
                "加密货币现货",
                AssetType::Crypto,
                158.0,
                2,
                15000.0,
            ),
        ],
    }
}

/// 按规范化代码在内置品种表中查找（支持 “600519” 与 “600519.SH” 两种输入）。
pub fn lookup(asset: AssetType, code: &str) -> Option<InstrumentInfo> {
    let code = code.trim();
    if code.is_empty() {
        return None;
    }
    registry(asset).into_iter().find(|info| {
        info.id.eq_ignore_ascii_case(code)
            || info
                .id
                .split('.')
                .next()
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(code))
    })
}

/// 未知代码 → 按代码哈希生成稳定的 Mock 品种。
pub fn pseudo_instrument(asset: AssetType, code: String) -> InstrumentInfo {
    let hash = fnv1a64(code.as_bytes());
    let frac = (hash >> 11) as f64 / (1u64 << 53) as f64;
    let (base, precision, volume, market) = match asset {
        AssetType::Stock => (5.0 + frac * 340.0, 2, 30000.0, "模拟 · A股"),
        AssetType::Commodity => (80.0 + frac * 4800.0, 2, 9000.0, "模拟 · 期货"),
        AssetType::Forex => (0.55 + frac * 150.0, 5, 12000.0, "模拟 · 外汇"),
        AssetType::Crypto => (3.0 + frac * 68000.0, 2, 900.0, "模拟 · 加密货币"),
    };
    InstrumentInfo {
        id: code.clone(),
        name: format!("模拟 {code}"),
        market: market.to_owned(),
        asset,
        base_price: base,
        precision,
        base_volume: volume,
    }
}

// ---------------------------------------------------------------------------
// Mock OHLCV 生成
// ---------------------------------------------------------------------------

fn round_to(v: f64, precision: u32) -> f64 {
    let factor = 10f64.powi(precision as i32);
    (v * factor).round() / factor
}

/// 周期对应的波动幅度系数。
pub fn interval_vol_factor(interval: IntervalId) -> f64 {
    match interval {
        IntervalId::M5 => 0.70,
        IntervalId::M15 => 0.90,
        IntervalId::M30 => 1.10,
        IntervalId::M60 => 1.60,
        IntervalId::M120 => 2.00,
        IntervalId::M240 => 2.40,
        IntervalId::D1 | IntervalId::Custom => 2.80,
        IntervalId::W1 => 4.20,
        IntervalId::MO1 => 6.00,
    }
}

/// 生成确定性 Mock OHLCV。
pub fn generate_candles(info: &InstrumentInfo, interval: IntervalId, seed: u64) -> Vec<Candle> {
    let mut out = Vec::with_capacity(CANDLE_COUNT);
    let key = format!("{}|{}|{seed}", info.id, interval.ascii());
    let mut rng = SplitMix64::new(fnv1a64(key.as_bytes()) ^ 0x6A09_E667_F3BC_C909);
    let vol = info.base_price * 0.006 * interval_vol_factor(interval);
    let precision = info.precision;
    let min_tick = 10f64.powi(-(precision as i32));
    let floor_price = info.base_price * 0.05;
    let mut price = info.base_price * (0.85 + 0.30 * rng.next_f64());
    let phase = std::f64::consts::TAU * rng.next_f64();
    let step = interval.seconds().max(1);

    for i in 0..CANDLE_COUNT {
        let open = price;
        let drift = (rng.next_f64() - 0.5) * 2.0 * vol;
        let trend = ((i as f64) / 16.0 + phase).sin() * vol * 0.55;
        let close = (open + drift + trend).max(floor_price);
        let wick_up = rng.next_f64() * vol * 0.7;
        let wick_down = rng.next_f64() * vol * 0.7;
        let high_raw = open.max(close) + wick_up;
        let low_raw = open.min(close) - wick_down;
        let low_base = if low_raw <= 0.0 {
            open.min(close) * 0.995
        } else {
            low_raw
        };

        let volume = info.base_volume
            * (0.4 + 1.7 * rng.next_f64())
            * (1.0 + (drift.abs() / vol.max(1e-9)) * 0.35);

        let open_r = round_to(open, precision);
        let close_r = round_to(close, precision);
        let high_r = round_to(high_raw, precision);
        let low_r = round_to(low_base, precision);

        out.push(Candle {
            time: BASE_TS + (i as i64) * step,
            open: open_r,
            high: high_r.max(open_r.max(close_r)),
            low: low_r.min(open_r.min(close_r)).max(min_tick),
            close: close_r,
            volume: volume.max(0.0),
        });
        price = close;
    }
    out
}

// ---------------------------------------------------------------------------
// MockTapeHub Provider
// ---------------------------------------------------------------------------

/// 唯一的网络数据源（模拟实现）。
#[derive(Debug, Clone)]
pub struct MockTapeHub {
    pub available: bool,
}

impl Default for MockTapeHub {
    fn default() -> Self {
        Self { available: true }
    }
}

impl MockTapeHub {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn instrument_info(asset: AssetType, code: &str) -> InstrumentInfo {
        lookup(asset, code).unwrap_or_else(|| pseudo_instrument(asset, code.to_owned()))
    }

    /// 显示代码：命中内置品种时返回规范 ID（如 600519.SH），否则返回输入代码。
    pub fn display_code(asset: AssetType, code: &str) -> String {
        lookup(asset, code)
            .map(|info| info.id)
            .unwrap_or_else(|| code.to_owned())
    }

    /// 反查品种所属类型（用于代码自动推断与收藏载入时的默认周期）。
    pub fn asset_of(code: &str) -> Option<AssetType> {
        crate::model::market::ASSET_TYPES
            .into_iter()
            .find(|asset| lookup(*asset, code).is_some())
    }
}

impl MarketProvider for MockTapeHub {
    fn id(&self) -> &'static str {
        "TapeHub"
    }

    fn label(&self) -> &'static str {
        "TapeHub（模拟）"
    }

    fn available(&self) -> bool {
        self.available
    }

    fn instrument(&self, asset: AssetType, code: &str) -> InstrumentInfo {
        Self::instrument_info(asset, code)
    }

    fn candles(
        &self,
        asset: AssetType,
        code: &str,
        interval: IntervalId,
        seed: u64,
    ) -> Result<Vec<Candle>, DataError> {
        if !self.available {
            return Err(DataError::Unavailable);
        }
        let code = normalize_code(asset, code);
        if code.is_empty() {
            return Err(DataError::EmptyCode);
        }
        if !IntervalId::intervals_for(asset).contains(&interval) {
            return Err(DataError::UnsupportedInterval);
        }
        let info = Self::instrument_info(asset, &code);
        Ok(generate_candles(&info, interval, seed))
    }
}

// ---------------------------------------------------------------------------
// 测试
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::market::{ChartType, SourceId, ASSET_TYPES};

    fn gen(asset: AssetType, code: &str, interval: IntervalId, seed: u64) -> Vec<Candle> {
        let info = MockTapeHub::instrument_info(asset, code);
        generate_candles(&info, interval, seed)
    }

    #[test]
    fn mock_candles_are_deterministic_and_valid() {
        for asset in ASSET_TYPES {
            for interval in IntervalId::intervals_for(asset) {
                let a = gen(asset, "600519", *interval, 7);
                let b = gen(asset, "600519", *interval, 7);
                assert_eq!(a.len(), CANDLE_COUNT);
                assert_eq!(a, b, "相同输入必须生成相同数据（{asset:?} {interval:?}）");
                for c in &a {
                    assert!(c.is_valid(), "OHLC 关系非法：{c:?}");
                    assert!(c.time > 0);
                }
                // 时间递增。
                for w in a.windows(2) {
                    assert!(w[1].time > w[0].time);
                }
            }
        }
    }

    #[test]
    fn different_seed_changes_latest_price() {
        let a = gen(AssetType::Stock, "600519", IntervalId::D1, 1);
        let b = gen(AssetType::Stock, "600519", IntervalId::D1, 2);
        assert_ne!(a.last().expect("非空").close, b.last().expect("非空").close);
        assert_ne!(a, b);
    }

    #[test]
    fn unknown_codes_are_stable() {
        let a = gen(AssetType::Crypto, "XYZUSDT", IntervalId::D1, 5);
        let b = gen(AssetType::Crypto, "XYZUSDT", IntervalId::D1, 5);
        assert_eq!(a, b);
        let info = MockTapeHub::instrument_info(AssetType::Forex, "QQQZZZ");
        assert_eq!(info.name, "模拟 QQQZZZ");
        assert!(info.base_price > 0.0 && info.base_price.is_finite());
    }

    #[test]
    fn builtin_instrument_lookup_and_display_code() {
        let info = MockTapeHub::instrument_info(AssetType::Stock, "600519");
        assert_eq!(info.name, "贵州茅台");
        assert_eq!(
            MockTapeHub::display_code(AssetType::Stock, "600519"),
            "600519.SH"
        );
        assert_eq!(
            MockTapeHub::display_code(AssetType::Stock, "600519.SH"),
            "600519.SH"
        );
        assert_eq!(
            MockTapeHub::display_code(AssetType::Crypto, "BTCUSDT"),
            "BTCUSDT"
        );
        assert_eq!(MockTapeHub::asset_of("AU9999"), Some(AssetType::Commodity));
        assert_eq!(MockTapeHub::asset_of("不存在的品种"), None);
    }

    #[test]
    fn provider_respects_availability_and_intervals() {
        let mut hub = MockTapeHub::new();
        assert!(hub.available());
        hub.available = false;
        let err = hub
            .candles(AssetType::Stock, "600519", IntervalId::D1, 0)
            .expect_err("不可用时应返回错误");
        assert!(matches!(err, DataError::Unavailable));

        hub.available = true;
        // 周期全资产统一：「未定义」（Custom）同为可选周期，
        // 间隔不与任何已知周期重合（见 IntervalId::seconds）。
        assert!(hub
            .candles(AssetType::Forex, "EURUSD", IntervalId::Custom, 0)
            .is_ok());
        assert!(hub
            .candles(AssetType::Forex, "EURUSD", IntervalId::D1, 0)
            .is_ok());
    }

    #[test]
    fn favorite_default_instruments_resolve() {
        for (code, asset) in [
            ("600519", AssetType::Stock),
            ("BTCUSDT", AssetType::Crypto),
            ("AU9999", AssetType::Commodity),
        ] {
            assert_eq!(MockTapeHub::asset_of(code), Some(asset));
        }
        let _ = ChartType::Candlestick;
        let _ = SourceId::TapeHub;
    }
}
