//! 仅用于测试的确定性 OHLCV 夹具，不实现任何行情 Provider。

use crate::hash::fnv1a64;
use crate::model::market::{AssetType, Candle, IntervalId};

pub const CANDLE_COUNT: usize = 150;
pub const BASE_TS: i64 = 1_717_372_800;

struct SplitMix64 {
    state: u64,
}

impl SplitMix64 {
    fn new(state: u64) -> Self {
        Self { state }
    }

    fn next_u64(&mut self) -> u64 {
        self.state = self.state.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.state;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn next_f64(&mut self) -> f64 {
        (self.next_u64() >> 11) as f64 / (1u64 << 53) as f64
    }
}

fn interval_vol_factor(interval: IntervalId) -> f64 {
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

fn round_to(value: f64, precision: u32) -> f64 {
    let factor = 10f64.powi(precision as i32);
    (value * factor).round() / factor
}

pub fn generate(asset: AssetType, code: &str, interval: IntervalId, seed: u64) -> Vec<Candle> {
    let hash = fnv1a64(code.as_bytes());
    let frac = (hash >> 11) as f64 / (1u64 << 53) as f64;
    let (base_price, precision, base_volume) = match asset {
        AssetType::Stock => (5.0 + frac * 340.0, 2, 30000.0),
        AssetType::Commodity => (80.0 + frac * 4800.0, 2, 9000.0),
        AssetType::Forex => (0.55 + frac * 150.0, 5, 12000.0),
        AssetType::Crypto => (3.0 + frac * 68000.0, 2, 900.0),
    };
    let mut out = Vec::with_capacity(CANDLE_COUNT);
    let key = format!("{code}|{}|{seed}", interval.ascii());
    let mut rng = SplitMix64::new(fnv1a64(key.as_bytes()) ^ 0x6A09_E667_F3BC_C909);
    let volatility = base_price * 0.006 * interval_vol_factor(interval);
    let min_tick = 10f64.powi(-(precision as i32));
    let floor_price = base_price * 0.05;
    let mut price = base_price * (0.85 + 0.30 * rng.next_f64());
    let phase = std::f64::consts::TAU * rng.next_f64();
    let step = interval.seconds().max(1);

    for index in 0..CANDLE_COUNT {
        let open = price;
        let drift = (rng.next_f64() - 0.5) * 2.0 * volatility;
        let trend = ((index as f64) / 16.0 + phase).sin() * volatility * 0.55;
        let close = (open + drift + trend).max(floor_price);
        let high = open.max(close) + rng.next_f64() * volatility * 0.7;
        let low_raw = open.min(close) - rng.next_f64() * volatility * 0.7;
        let low = if low_raw <= 0.0 {
            open.min(close) * 0.995
        } else {
            low_raw
        };
        let volume = base_volume
            * (0.4 + 1.7 * rng.next_f64())
            * (1.0 + (drift.abs() / volatility.max(1e-9)) * 0.35);
        let open = round_to(open, precision);
        let close = round_to(close, precision);
        let high = round_to(high, precision).max(open.max(close));
        let low = round_to(low, precision).min(open.min(close)).max(min_tick);
        out.push(Candle {
            time: BASE_TS + index as i64 * step,
            open,
            high,
            low,
            close,
            volume: Some(volume.max(0.0)),
        });
        price = close;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::market::ASSET_TYPES;

    #[test]
    fn generated_candles_are_deterministic_and_valid() {
        for asset in ASSET_TYPES {
            for interval in IntervalId::intervals_for(asset) {
                let first = generate(asset, "TEST", *interval, 7);
                let second = generate(asset, "TEST", *interval, 7);
                assert_eq!(first, second);
                assert_eq!(first.len(), CANDLE_COUNT);
                for candle in &first {
                    assert!(candle.is_valid());
                }
                for pair in first.windows(2) {
                    assert!(pair[1].time > pair[0].time);
                }
            }
        }
    }

    #[test]
    fn seed_changes_generated_prices() {
        let first = generate(AssetType::Commodity, "AU", IntervalId::D1, 1);
        let second = generate(AssetType::Commodity, "AU", IntervalId::D1, 2);
        assert_ne!(first, second);
        assert_ne!(first.last().unwrap().close, second.last().unwrap().close);
    }
}
