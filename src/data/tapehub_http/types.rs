//! TapeHub API 的线格式：请求与响应的类型、JSON 结构与 K 线转换。

use serde::Deserialize;
use time::OffsetDateTime;

use super::error::TapeHubError;
use super::parse_rfc3339;
use crate::model::market::{Candle, InstrumentRef};

/// bars 分页请求的每页条数。
pub(super) const PAGE_LIMIT: usize = 5000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BarsRequest {
    /// UI 所称的请求 feed；TapeHub 查询参数名为 `provider`。
    pub provider: String,
    pub asset_type: String,
    pub instrument: String,
    pub interval: String,
    pub start: String,
    pub end: String,
}

impl BarsRequest {
    pub(super) fn query(&self, offset: usize) -> Vec<(String, String)> {
        vec![
            ("provider".to_owned(), self.provider.clone()),
            ("asset_type".to_owned(), self.asset_type.clone()),
            ("instrument".to_owned(), self.instrument.clone()),
            ("interval".to_owned(), self.interval.clone()),
            ("start".to_owned(), self.start.clone()),
            ("end".to_owned(), self.end.clone()),
            ("offset".to_owned(), offset.to_string()),
            ("limit".to_owned(), PAGE_LIMIT.to_string()),
        ]
    }
}

#[derive(Debug, Clone)]
pub struct TapeHubBars {
    pub instrument: String,
    pub provider: String,
    pub variant: String,
    pub received_at: String,
    pub partial: bool,
    pub warnings: Vec<String>,
    pub candles: Vec<Candle>,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq, Hash)]
pub struct InstrumentCandidate {
    pub instrument: String,
    pub market: String,
    pub exchange: String,
    pub symbol: String,
    pub asset_type: Option<String>,
}

impl InstrumentCandidate {
    pub fn instrument_ref(&self) -> Option<InstrumentRef> {
        let mut parts = self.instrument.splitn(3, '-');
        let market = parts.next()?;
        let exchange = parts.next()?;
        let symbol = parts.next()?;
        if symbol.is_empty()
            || self.symbol != symbol
            || self.market != market
            || self.exchange != exchange
        {
            return None;
        }
        Some(InstrumentRef {
            instrument: self.instrument.clone(),
            market: self.market.clone(),
            asset_type: self.asset_type.clone(),
        })
    }
}

pub(super) fn convert_bars(
    bars: Vec<TapeHubBar>,
    offset: usize,
) -> Result<Vec<Candle>, TapeHubError> {
    bars.into_iter()
        .enumerate()
        .map(|(index, bar)| {
            let row = offset + index + 1;
            let timestamp = parse_rfc3339(&bar.timestamp)
                .map(OffsetDateTime::unix_timestamp)
                .ok_or_else(|| TapeHubError::InvalidData(format!("第 {row} 根 K 线时间戳无效")))?;
            let required = |value: Option<f64>, field: &str| {
                value.ok_or_else(|| {
                    TapeHubError::InvalidData(format!("第 {row} 根 K 线缺少 {field}"))
                })
            };
            let candle = Candle {
                time: timestamp,
                open: required(bar.open, "open")?,
                high: required(bar.high, "high")?,
                low: required(bar.low, "low")?,
                close: required(bar.close, "close")?,
                volume: bar.volume,
            };
            if !candle.is_valid() {
                return Err(TapeHubError::InvalidData(format!(
                    "第 {row} 根 K 线的 OHLCV 关系或数值无效"
                )));
            }
            Ok(candle)
        })
        .collect()
}

#[derive(Debug, Deserialize)]
pub(super) struct BarsEnvelope {
    pub(super) data: BarsData,
    pub(super) meta: BarsMeta,
    #[serde(default, deserialize_with = "super::deserialize_warnings")]
    pub(super) warnings: super::ResponseWarnings,
}

#[derive(Debug, Deserialize)]
pub(super) struct BarsData {
    pub(super) instrument: String,
    pub(super) asset_type: String,
    pub(super) interval: String,
    pub(super) bars: Vec<TapeHubBar>,
}

#[derive(Debug, Deserialize)]
pub(super) struct BarsMeta {
    pub(super) provider: String,
    pub(super) variant: String,
    pub(super) received_at: String,
    pub(super) count: usize,
    #[serde(default)]
    pub(super) partial: bool,
}

#[derive(Debug, Deserialize)]
pub(super) struct TapeHubBar {
    pub(super) timestamp: String,
    pub(super) open: Option<f64>,
    pub(super) high: Option<f64>,
    pub(super) low: Option<f64>,
    pub(super) close: Option<f64>,
    pub(super) volume: Option<f64>,
}

#[derive(Debug, Deserialize)]
pub(super) struct ResolveEnvelope {
    pub(super) data: ResolveData,
}

#[derive(Debug, Deserialize)]
pub(super) struct ResolveData {
    pub(super) candidates: Vec<InstrumentCandidate>,
}

#[derive(Debug, Deserialize)]
pub(super) struct ErrorEnvelope {
    pub(super) error: ApiError,
}

#[derive(Debug, Deserialize)]
pub(super) struct ApiError {
    pub(super) code: String,
    pub(super) message: String,
    pub(super) request_id: String,
}
