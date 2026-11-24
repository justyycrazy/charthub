//! TapeHub 公共 HTTP API 客户端。所有阻塞方法都必须从后台线程调用。

use std::time::Duration;

use chrono::{DateTime, FixedOffset, NaiveDate, TimeZone};
use serde::{de::DeserializeOwned, Deserialize};
use thiserror::Error;

use crate::model::market::{
    AssetType, Candle, Exchange, InstrumentRef, IntervalId, MarketSegment, UTC8_OFFSET_SECONDS,
};

const PAGE_LIMIT: usize = 5000;
const MAX_PAGES: usize = 8;

#[derive(Debug, Error)]
pub enum TapeHubError {
    #[error("构建 HTTP 客户端失败：{0}")]
    Client(String),
    #[error("请求失败：{0}")]
    Request(String),
    #[error("响应状态异常：{0}")]
    Status(reqwest::StatusCode),
    #[error("TapeHub {code}：{message}（请求 {request_id}）")]
    Api {
        code: String,
        message: String,
        request_id: String,
    },
    #[error("响应体不是合法 JSON：{0}")]
    Json(String),
    #[error("响应数据非法：{0}")]
    InvalidData(String),
    #[error("请输入品种代码")]
    EmptyCode,
    #[error("未定义周期不能用于 TapeHub 查询")]
    UnsupportedInterval,
    #[error("请选择市场分段")]
    MissingSegment,
    #[error("请选择交易所")]
    MissingExchange,
    #[error("当前资产、市场与交易所组合无效")]
    InvalidExchange,
    #[error("日期范围无效")]
    InvalidDateRange,
    #[error("所选范围没有 K 线数据")]
    Empty,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BarsRequest {
    pub provider: String,
    pub asset_type: String,
    pub instrument: String,
    pub interval: String,
    pub start: String,
    pub end: String,
}

impl BarsRequest {
    fn query(&self, offset: usize) -> Vec<(String, String)> {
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

#[derive(Debug, Clone, Deserialize)]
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

pub struct TapeHubHttpClient {
    client: reqwest::blocking::Client,
    base_url: String,
    api_key: Option<reqwest::header::HeaderValue>,
}

impl TapeHubHttpClient {
    pub fn new(base_url: impl Into<String>, api_key: &str) -> Result<Self, TapeHubError> {
        let client = reqwest::blocking::Client::builder()
            .user_agent("ChartHub/0.1")
            .build()
            .map_err(|e| TapeHubError::Client(e.to_string()))?;
        let api_key = if api_key.is_empty() {
            None
        } else {
            Some(
                reqwest::header::HeaderValue::from_bytes(api_key.as_bytes()).map_err(|_| {
                    TapeHubError::Client("X-Api-Key 不是有效的 HTTP 请求头".to_owned())
                })?,
            )
        };
        Ok(Self {
            client,
            base_url: normalize_base_url(&base_url.into()),
            api_key,
        })
    }

    fn api_get(&self, path: &str) -> reqwest::blocking::RequestBuilder {
        let builder = self
            .client
            .get(format!("{}{path}", self.base_url))
            .header("accept", "application/json");
        match &self.api_key {
            Some(api_key) => builder.header("X-Api-Key", api_key.clone()),
            None => builder,
        }
    }

    pub fn ping(&self) -> Result<(), TapeHubError> {
        let resp = self
            .client
            .get(format!("{}/health", self.base_url))
            .timeout(Duration::from_secs(3))
            .header("accept", "application/json")
            .send()
            .map_err(|e| TapeHubError::Request(e.to_string()))?;
        if resp.status().is_success() {
            Ok(())
        } else {
            Err(TapeHubError::Status(resp.status()))
        }
    }

    pub fn validate_api_key(&self) -> Result<(), TapeHubError> {
        let resp = self
            .api_get("/v1/capabilities")
            .timeout(Duration::from_secs(3))
            .send()
            .map_err(|e| TapeHubError::Request(e.to_string()))?;
        decode_json_response::<serde_json::Value>(resp)?;
        Ok(())
    }

    pub fn resolve_instruments(
        &self,
        query: &str,
    ) -> Result<Vec<InstrumentCandidate>, TapeHubError> {
        let resp = self
            .api_get("/v1/instruments/resolve")
            .timeout(Duration::from_secs(3))
            .query(&[("q", query)])
            .send()
            .map_err(|e| TapeHubError::Request(e.to_string()))?;
        let envelope: ResolveEnvelope = decode_json_response(resp)?;
        Ok(envelope.data.candidates)
    }

    pub fn fetch_candles(
        &self,
        request: &BarsRequest,
        timeout_seconds: u64,
    ) -> Result<TapeHubBars, TapeHubError> {
        let mut candles = Vec::new();
        let mut warnings = Vec::new();
        let mut provider: Option<String> = None;
        let mut response_instrument: Option<String> = None;
        let mut variant = String::new();
        let mut received_at = String::new();
        let mut partial = false;
        let mut offset = 0usize;
        let mut reached_end = false;

        for _ in 0..MAX_PAGES {
            let envelope = self.fetch_page(request, offset, timeout_seconds)?;
            let data = envelope.data;
            let meta = envelope.meta;
            if !data.instrument.eq_ignore_ascii_case(&request.instrument)
                || data.asset_type != request.asset_type
                || data.interval != request.interval
            {
                return Err(TapeHubError::InvalidData("响应身份与请求不一致".to_owned()));
            }
            if let Some(actual) = &provider {
                if actual != &meta.provider {
                    return Err(TapeHubError::InvalidData(
                        "分页响应的 Provider 不一致".to_owned(),
                    ));
                }
            } else {
                provider = Some(meta.provider.clone());
                response_instrument = Some(data.instrument.clone());
                variant = meta.variant.clone();
            }
            DateTime::parse_from_rfc3339(&meta.received_at).map_err(|_| {
                TapeHubError::InvalidData("meta.received_at 不是 RFC3339 时间".to_owned())
            })?;
            received_at = meta.received_at;
            if meta.count != data.bars.len() {
                return Err(TapeHubError::InvalidData(
                    "meta.count 与实际 K 线数量不一致".to_owned(),
                ));
            }
            partial |= meta.partial;
            for warning in envelope.warnings {
                if !warnings.contains(&warning) {
                    warnings.push(warning);
                }
            }
            let count = data.bars.len();
            candles.extend(convert_bars(data.bars, candles.len())?);
            if count < PAGE_LIMIT {
                reached_end = true;
                break;
            }
            offset = offset
                .checked_add(count)
                .ok_or_else(|| TapeHubError::InvalidData("分页偏移溢出".to_owned()))?;
        }

        if candles.is_empty() {
            return Err(TapeHubError::Empty);
        }
        for (index, pair) in candles.windows(2).enumerate() {
            if pair[0].time >= pair[1].time {
                return Err(TapeHubError::InvalidData(format!(
                    "第 {} 根附近的时间戳重复或乱序",
                    index + 2
                )));
            }
        }
        if !reached_end {
            partial = true;
            warnings.push(format!("已达到客户端 {} 页分页保护上限", MAX_PAGES));
        }
        Ok(TapeHubBars {
            instrument: response_instrument.unwrap_or_default(),
            provider: provider.unwrap_or_default(),
            variant,
            received_at,
            partial,
            warnings,
            candles,
        })
    }

    fn fetch_page(
        &self,
        request: &BarsRequest,
        offset: usize,
        timeout_seconds: u64,
    ) -> Result<BarsEnvelope, TapeHubError> {
        let builder = self
            .api_get("/v1/market/bars")
            .query(&request.query(offset));
        let builder = if timeout_seconds == 0 {
            builder
        } else {
            builder.timeout(Duration::from_secs(timeout_seconds))
        };
        let resp = builder
            .send()
            .map_err(|e| TapeHubError::Request(e.to_string()))?;
        decode_json_response(resp)
    }
}

fn decode_json_response<T: DeserializeOwned>(
    resp: reqwest::blocking::Response,
) -> Result<T, TapeHubError> {
    let status = resp.status();
    let text = resp
        .text()
        .map_err(|e| TapeHubError::Request(e.to_string()))?;
    if !status.is_success() {
        if let Ok(envelope) = serde_json::from_str::<ErrorEnvelope>(&text) {
            return Err(TapeHubError::Api {
                code: envelope.error.code,
                message: envelope.error.message,
                request_id: envelope.error.request_id,
            });
        }
        return Err(TapeHubError::Status(status));
    }
    serde_json::from_str(&text).map_err(|e| TapeHubError::Json(e.to_string()))
}

pub fn build_bars_request(
    provider: &str,
    asset: AssetType,
    segment: Option<MarketSegment>,
    exchange: Option<Exchange>,
    code: &str,
    interval: IntervalId,
    date_range: (Option<NaiveDate>, Option<NaiveDate>),
) -> Result<BarsRequest, TapeHubError> {
    let asset_type = tapehub_asset_type(asset, segment)?;
    let instrument = build_instrument(asset, segment, exchange, code)?;
    let interval = interval
        .tapehub_code()
        .ok_or(TapeHubError::UnsupportedInterval)?
        .to_owned();
    let (start, end) = tapehub_date_range(date_range.0, date_range.1)?;
    Ok(BarsRequest {
        provider: if provider.trim().is_empty() {
            "auto".to_owned()
        } else {
            provider.trim().to_lowercase()
        },
        asset_type: asset_type.to_owned(),
        instrument,
        interval,
        start,
        end,
    })
}

pub fn tapehub_asset_type(
    asset: AssetType,
    segment: Option<MarketSegment>,
) -> Result<&'static str, TapeHubError> {
    match asset {
        AssetType::Stock | AssetType::Commodity => segment
            .map(MarketSegment::tapehub_asset_type)
            .ok_or(TapeHubError::MissingSegment),
        AssetType::Forex => Ok("forex"),
        AssetType::Crypto => Ok("crypto"),
    }
}

pub fn build_instrument(
    asset: AssetType,
    segment: Option<MarketSegment>,
    exchange: Option<Exchange>,
    code: &str,
) -> Result<String, TapeHubError> {
    if code.is_empty() {
        return Err(TapeHubError::EmptyCode);
    }
    match asset {
        AssetType::Stock => {
            let segment = segment.ok_or(TapeHubError::MissingSegment)?;
            let exchange = exchange.ok_or(TapeHubError::MissingExchange)?;
            let valid = match segment {
                MarketSegment::CnStock | MarketSegment::CnIndex | MarketSegment::CnEtf => {
                    matches!(exchange, Exchange::Sse | Exchange::Szse | Exchange::Bse)
                }
                MarketSegment::HkStock | MarketSegment::HkIndex | MarketSegment::HkEtf => {
                    exchange == Exchange::Hkex
                }
                MarketSegment::UsStock | MarketSegment::UsIndex | MarketSegment::UsEtf => {
                    matches!(exchange, Exchange::Nyse | Exchange::Nasdaq | Exchange::Cboe)
                }
                _ => false,
            };
            if !valid {
                return Err(TapeHubError::InvalidExchange);
            }
            Ok(format!(
                "{}-{}-{code}",
                exchange
                    .tapehub_market()
                    .ok_or(TapeHubError::InvalidExchange)?,
                exchange.label()
            ))
        }
        AssetType::Commodity => {
            let segment = segment.ok_or(TapeHubError::MissingSegment)?;
            if !matches!(
                segment,
                MarketSegment::CnContract | MarketSegment::CnMain | MarketSegment::CnWeighted
            ) {
                return Err(TapeHubError::InvalidExchange);
            }
            let exchange = exchange.ok_or(TapeHubError::MissingExchange)?;
            if !matches!(
                exchange,
                Exchange::Shfe
                    | Exchange::Ine
                    | Exchange::Dce
                    | Exchange::Czce
                    | Exchange::Gfex
                    | Exchange::Cffex
            ) {
                return Err(TapeHubError::InvalidExchange);
            }
            Ok(format!("CN-{}-{code}", exchange.label()))
        }
        AssetType::Forex | AssetType::Crypto => {
            let exchange = exchange.ok_or(TapeHubError::MissingExchange)?;
            if exchange != Exchange::Global {
                return Err(TapeHubError::InvalidExchange);
            }
            let namespace = if asset == AssetType::Forex {
                "OTC"
            } else {
                "CRYPTO"
            };
            Ok(format!("GLOBAL-{namespace}-{code}"))
        }
    }
}

fn tapehub_date_range(
    from: Option<NaiveDate>,
    to: Option<NaiveDate>,
) -> Result<(String, String), TapeHubError> {
    let offset =
        FixedOffset::east_opt(UTC8_OFFSET_SECONDS).ok_or(TapeHubError::InvalidDateRange)?;
    let from = from.unwrap_or_else(|| NaiveDate::from_ymd_opt(1970, 1, 1).expect("有效日期"));
    let start_naive = from
        .and_hms_opt(0, 0, 0)
        .ok_or(TapeHubError::InvalidDateRange)?;
    let start = offset
        .from_local_datetime(&start_naive)
        .single()
        .ok_or(TapeHubError::InvalidDateRange)?;
    let end = match to {
        Some(date) => {
            let naive = date
                .and_hms_nano_opt(23, 59, 59, 999_999_999)
                .ok_or(TapeHubError::InvalidDateRange)?;
            offset
                .from_local_datetime(&naive)
                .single()
                .ok_or(TapeHubError::InvalidDateRange)?
        }
        None => chrono::Utc::now().with_timezone(&offset),
    };
    if start >= end {
        return Err(TapeHubError::InvalidDateRange);
    }
    Ok((start.to_rfc3339(), end.to_rfc3339()))
}

pub fn normalize_base_url(raw: &str) -> String {
    let mut url = raw.trim().to_owned();
    if !url.starts_with("http://") && !url.starts_with("https://") {
        url = format!("http://{url}");
    }
    while url.ends_with('/') {
        url.pop();
    }
    url
}

pub fn ping_blocking(base_url: &str) -> Result<(), TapeHubError> {
    TapeHubHttpClient::new(base_url, "")?.ping()
}

fn convert_bars(bars: Vec<TapeHubBar>, offset: usize) -> Result<Vec<Candle>, TapeHubError> {
    bars.into_iter()
        .enumerate()
        .map(|(index, bar)| {
            let row = offset + index + 1;
            let timestamp = DateTime::parse_from_rfc3339(&bar.timestamp)
                .map_err(|_| TapeHubError::InvalidData(format!("第 {row} 根 K 线时间戳无效")))?
                .timestamp();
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
struct BarsEnvelope {
    data: BarsData,
    meta: BarsMeta,
    #[serde(default)]
    warnings: Vec<String>,
}

#[derive(Debug, Deserialize)]
struct BarsData {
    instrument: String,
    asset_type: String,
    interval: String,
    bars: Vec<TapeHubBar>,
}

#[derive(Debug, Deserialize)]
struct BarsMeta {
    provider: String,
    variant: String,
    received_at: String,
    count: usize,
    #[serde(default)]
    partial: bool,
}

#[derive(Debug, Deserialize)]
struct TapeHubBar {
    timestamp: String,
    open: Option<f64>,
    high: Option<f64>,
    low: Option<f64>,
    close: Option<f64>,
    volume: Option<f64>,
}

#[derive(Debug, Deserialize)]
struct ResolveEnvelope {
    data: ResolveData,
}

#[derive(Debug, Deserialize)]
struct ResolveData {
    candidates: Vec<InstrumentCandidate>,
}

#[derive(Debug, Deserialize)]
struct ErrorEnvelope {
    error: ApiError,
}

#[derive(Debug, Deserialize)]
struct ApiError {
    code: String,
    message: String,
    request_id: String,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn date(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    fn candidate(
        instrument: &str,
        market: &str,
        exchange: &str,
        asset_type: Option<&str>,
    ) -> InstrumentCandidate {
        InstrumentCandidate {
            instrument: instrument.to_owned(),
            market: market.to_owned(),
            exchange: exchange.to_owned(),
            symbol: instrument.splitn(3, '-').nth(2).unwrap().to_owned(),
            asset_type: asset_type.map(str::to_owned),
        }
    }

    fn test_request() -> BarsRequest {
        BarsRequest {
            provider: "tqsdk".to_owned(),
            asset_type: "continuous".to_owned(),
            instrument: "CN-SHFE-AU".to_owned(),
            interval: "PT5M".to_owned(),
            start: "2026-01-01T00:00:00+08:00".to_owned(),
            end: "2026-11-23T23:59:59+08:00".to_owned(),
        }
    }

    fn api_key_header(request: &str) -> Option<&str> {
        request.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("x-api-key").then(|| value.trim())
        })
    }

    fn page(offset: usize, count: usize, partial: bool) -> String {
        let base = DateTime::parse_from_rfc3339("2026-01-01T00:00:00+08:00").unwrap();
        let bars: Vec<serde_json::Value> = (0..count)
            .map(|index| {
                let timestamp = base + chrono::Duration::minutes((offset + index) as i64 * 5);
                serde_json::json!({
                    "timestamp": timestamp.to_rfc3339(),
                    "open": 10.0,
                    "high": 11.0,
                    "low": 9.0,
                    "close": 10.5,
                    "volume": 100.0,
                    "amount": null,
                    "extensions": null
                })
            })
            .collect();
        serde_json::json!({
            "data": {
                "instrument": "CN-SHFE-AU",
                "asset_type": "continuous",
                "interval": "PT5M",
                "bars": bars
            },
            "meta": {
                "provider": "tqsdk",
                "variant": "tqsdk",
                "received_at": "2026-11-23T22:05:00+08:00",
                "count": count,
                "partial": partial
            },
            "warnings": if partial { vec!["truncated"] } else { Vec::<&str>::new() }
        })
        .to_string()
    }

    fn serve(
        responses: Vec<(u16, String)>,
    ) -> (
        String,
        std::sync::mpsc::Receiver<String>,
        std::thread::JoinHandle<()>,
    ) {
        use std::io::{Read, Write};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let (tx, rx) = std::sync::mpsc::channel();
        let handle = std::thread::spawn(move || {
            for (status, body) in responses {
                let (mut stream, _) = listener.accept().unwrap();
                let mut buffer = [0u8; 8192];
                let size = stream.read(&mut buffer).unwrap();
                let request = String::from_utf8_lossy(&buffer[..size]).to_string();
                tx.send(request).unwrap();
                let reason = if status == 200 { "OK" } else { "Error" };
                let header = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                stream.write_all(header.as_bytes()).unwrap();
                stream.write_all(body.as_bytes()).unwrap();
            }
        });
        (address, rx, handle)
    }

    fn serve_slow(delay: Duration, body: String) -> (String, std::thread::JoinHandle<()>) {
        use std::io::{Read, Write};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 8192];
            let _ = stream.read(&mut buffer).unwrap();
            std::thread::sleep(delay);
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.write_all(body.as_bytes());
        });
        (address, handle)
    }

    #[test]
    fn normalize_base_url_adds_scheme_and_trims_slash() {
        assert_eq!(
            normalize_base_url("127.0.0.1:8000"),
            "http://127.0.0.1:8000"
        );
        assert_eq!(normalize_base_url(" http://x.y:8080/ "), "http://x.y:8080");
        assert_eq!(normalize_base_url("https://a.b//"), "https://a.b");
    }

    #[test]
    fn api_key_is_sent_to_capabilities_but_never_to_health() {
        let capabilities = serde_json::json!({"data": {"providers": []}}).to_string();
        let (url, requests, server) = serve(vec![(200, capabilities), (200, String::new())]);
        let client = TapeHubHttpClient::new(url, "secret-key").unwrap();

        client.validate_api_key().unwrap();
        client.ping().unwrap();

        let capabilities_request = requests.recv().unwrap();
        assert!(capabilities_request.starts_with("GET /v1/capabilities "));
        assert_eq!(api_key_header(&capabilities_request), Some("secret-key"));
        let health_request = requests.recv().unwrap();
        assert!(health_request.starts_with("GET /health "));
        assert_eq!(api_key_header(&health_request), None);
        server.join().unwrap();
    }

    #[test]
    fn empty_api_key_omits_authentication_header() {
        let capabilities = serde_json::json!({"data": {}}).to_string();
        let (url, requests, server) = serve(vec![(200, capabilities)]);
        let client = TapeHubHttpClient::new(url, "").unwrap();

        client.validate_api_key().unwrap();

        let request = requests.recv().unwrap();
        assert_eq!(api_key_header(&request), None);
        server.join().unwrap();
    }

    #[test]
    fn whitespace_api_key_is_preserved_in_request() {
        let capabilities = serde_json::json!({"data": {}}).to_string();
        let (url, requests, server) = serve(vec![(200, capabilities)]);
        let client = TapeHubHttpClient::new(url, " ").unwrap();

        client.validate_api_key().unwrap();

        let request = requests.recv().unwrap();
        let value = request.lines().find_map(|line| {
            let (name, value) = line.split_once(':')?;
            name.eq_ignore_ascii_case("x-api-key").then_some(value)
        });
        assert_eq!(value, Some("  "));
        server.join().unwrap();
    }

    #[test]
    fn capabilities_validation_decodes_api_error() {
        let body = serde_json::json!({
            "error": {
                "code": "INVALID_API_KEY",
                "message": "Invalid API key.",
                "request_id": "req_capabilities"
            }
        })
        .to_string();
        let (url, _requests, server) = serve(vec![(401, body)]);
        let client = TapeHubHttpClient::new(url, "bad-key").unwrap();

        let error = client.validate_api_key().unwrap_err();
        assert!(matches!(
            error,
            TapeHubError::Api { ref code, ref request_id, .. }
                if code == "INVALID_API_KEY" && request_id == "req_capabilities"
        ));
        server.join().unwrap();
    }

    #[test]
    fn client_decodes_instrument_candidates() {
        let body = serde_json::json!({
            "data": {
                "query": "000001",
                "ambiguous": true,
                "candidates": [
                    {
                        "instrument": "CN-SSE-000001",
                        "market": "CN",
                        "exchange": "SSE",
                        "symbol": "000001",
                        "asset_type": "index"
                    },
                    {
                        "instrument": "CN-SZSE-000001",
                        "market": "CN",
                        "exchange": "SZSE",
                        "symbol": "000001",
                        "asset_type": "stock"
                    }
                ]
            },
            "meta": {"request_id": "req_resolve"}
        })
        .to_string();
        let (url, requests, server) = serve(vec![(200, body)]);
        let client = TapeHubHttpClient::new(url, "secret-key").unwrap();
        let candidates = client.resolve_instruments("000001").unwrap();
        assert_eq!(candidates.len(), 2);
        assert_eq!(candidates[0].asset_type.as_deref(), Some("index"));
        let request = requests.recv().unwrap();
        assert!(request.contains("q=000001"));
        assert_eq!(api_key_header(&request), Some("secret-key"));
        server.join().unwrap();
    }

    #[test]
    fn explicit_candidates_project_to_chart_selection_without_mutating_reference() {
        let index = candidate("CN-SSE-000001", "CN", "SSE", Some("index"))
            .instrument_ref()
            .unwrap();
        assert_eq!(index.symbol(), Some("000001"));
        let selection = index.chart_selection().unwrap();
        assert_eq!(selection.asset, AssetType::Stock);
        assert_eq!(selection.segment, Some(MarketSegment::CnIndex));
        assert_eq!(selection.exchange, Exchange::Sse);
        assert_eq!(index.asset_type.as_deref(), Some("index"));

        let main = candidate("CN-SHFE-AU", "CN", "SHFE", Some("continuous"))
            .instrument_ref()
            .unwrap();
        let selection = main.chart_selection().unwrap();
        assert_eq!(selection.asset, AssetType::Commodity);
        assert_eq!(selection.segment, Some(MarketSegment::CnMain));
        assert_eq!(selection.exchange, Exchange::Shfe);

        let forex = candidate("GLOBAL-OTC-EURUSD", "GLOBAL", "OTC", Some("forex"))
            .instrument_ref()
            .unwrap();
        let selection = forex.chart_selection().unwrap();
        assert_eq!(selection.asset, AssetType::Forex);
        assert_eq!(selection.segment, None);
        assert_eq!(selection.exchange, Exchange::Global);
    }

    #[test]
    fn null_asset_type_is_not_rewritten_or_inferred() {
        for candidate in [
            candidate("HK-HKEX-00700", "HK", "HKEX", None),
            candidate("US-NASDAQ-AAPL", "US", "NASDAQ", None),
        ] {
            let reference = candidate.instrument_ref().unwrap();
            assert_eq!(reference.asset_type, None);
            assert!(matches!(
                reference.chart_selection(),
                Err(crate::model::market::InstrumentSelectionError::MissingAssetType)
            ));
        }
    }

    #[test]
    fn resolved_candidate_rejects_unsupported_or_inconsistent_rows() {
        let option = candidate("CN-CZCE-MA2701", "CN", "CZCE", Some("commodity-option"))
            .instrument_ref()
            .unwrap();
        assert!(option.chart_selection().is_err());
        let mut inconsistent = candidate("CN-SSE-600519", "CN", "SSE", Some("stock"));
        inconsistent.symbol = "600000".to_owned();
        assert!(inconsistent.instrument_ref().is_none());
    }

    #[test]
    fn zero_bars_timeout_allows_delayed_response() {
        let (url, server) = serve_slow(Duration::from_millis(100), page(0, 1, false));
        let client = TapeHubHttpClient::new(url, "").unwrap();
        let result = client.fetch_candles(&test_request(), 0).unwrap();
        assert_eq!(result.candles.len(), 1);
        server.join().unwrap();
    }

    #[test]
    fn finite_bars_timeout_rejects_slow_response() {
        let (url, server) = serve_slow(Duration::from_millis(1200), page(0, 1, false));
        let client = TapeHubHttpClient::new(url, "").unwrap();
        assert!(matches!(
            client.fetch_candles(&test_request(), 1),
            Err(TapeHubError::Request(_))
        ));
        server.join().unwrap();
    }

    #[test]
    fn client_merges_pages_and_preserves_partial_warning() {
        let (url, requests, server) = serve(vec![
            (200, page(0, PAGE_LIMIT, true)),
            (200, page(PAGE_LIMIT, 1, true)),
        ]);
        let client = TapeHubHttpClient::new(url, "secret-key").unwrap();
        let result = client.fetch_candles(&test_request(), 40).unwrap();
        assert_eq!(result.candles.len(), PAGE_LIMIT + 1);
        assert_eq!(result.provider, "tqsdk");
        assert!(result.partial);
        assert_eq!(result.warnings, vec!["truncated"]);
        let first = requests.recv().unwrap();
        let second = requests.recv().unwrap();
        assert!(first.contains("offset=0"));
        assert!(first.contains("limit=5000"));
        assert!(second.contains("offset=5000"));
        assert_eq!(api_key_header(&first), Some("secret-key"));
        assert_eq!(api_key_header(&second), Some("secret-key"));
        server.join().unwrap();
    }

    #[test]
    fn client_accepts_canonical_uppercase_response_for_verbatim_lowercase_request() {
        let mut request = test_request();
        request.instrument = "CN-SHFE-au".to_owned();
        let (url, requests, server) = serve(vec![(200, page(0, 1, false))]);
        let client = TapeHubHttpClient::new(url, "").unwrap();
        let result = client.fetch_candles(&request, 40).unwrap();
        assert_eq!(result.instrument, "CN-SHFE-AU");
        assert!(requests.recv().unwrap().contains("CN-SHFE-au"));
        server.join().unwrap();
    }

    #[test]
    fn client_decodes_api_error_envelope() {
        let body = serde_json::json!({
            "error": {
                "code": "PROVIDER_DISABLED",
                "message": "Remote provider is disabled.",
                "request_id": "req_test",
                "details": {}
            }
        })
        .to_string();
        let (url, _requests, server) = serve(vec![(409, body)]);
        let client = TapeHubHttpClient::new(url, "").unwrap();
        let error = client.fetch_candles(&test_request(), 40).unwrap_err();
        assert!(matches!(
            error,
            TapeHubError::Api { ref code, ref request_id, .. }
                if code == "PROVIDER_DISABLED" && request_id == "req_test"
        ));
        server.join().unwrap();
    }

    #[test]
    fn client_reports_empty_market_result() {
        let (url, _requests, server) = serve(vec![(200, page(0, 0, false))]);
        let client = TapeHubHttpClient::new(url, "").unwrap();
        assert!(matches!(
            client.fetch_candles(&test_request(), 40),
            Err(TapeHubError::Empty)
        ));
        server.join().unwrap();
    }

    #[test]
    fn instrument_mapping_covers_market_segments() {
        let stock = build_instrument(
            AssetType::Stock,
            Some(MarketSegment::CnStock),
            Some(Exchange::Sse),
            "600519",
        )
        .unwrap();
        assert_eq!(stock, "CN-SSE-600519");
        let hk = build_instrument(
            AssetType::Stock,
            Some(MarketSegment::HkStock),
            Some(Exchange::Hkex),
            "700",
        )
        .unwrap();
        assert_eq!(hk, "HK-HKEX-700");
        let main = build_instrument(
            AssetType::Commodity,
            Some(MarketSegment::CnMain),
            Some(Exchange::Shfe),
            "AU",
        )
        .unwrap();
        assert_eq!(main, "CN-SHFE-AU");
        let weighted = build_instrument(
            AssetType::Commodity,
            Some(MarketSegment::CnWeighted),
            Some(Exchange::Dce),
            "M",
        )
        .unwrap();
        assert_eq!(weighted, "CN-DCE-M");
        let contract = build_instrument(
            AssetType::Commodity,
            Some(MarketSegment::CnContract),
            Some(Exchange::Czce),
            "MA2701",
        )
        .unwrap();
        assert_eq!(contract, "CN-CZCE-MA2701");
        assert_eq!(
            build_instrument(AssetType::Forex, None, Some(Exchange::Global), "EURUSD").unwrap(),
            "GLOBAL-OTC-EURUSD"
        );
        assert_eq!(
            build_instrument(AssetType::Crypto, None, Some(Exchange::Global), "BTCUSD").unwrap(),
            "GLOBAL-CRYPTO-BTCUSD"
        );
    }

    #[test]
    fn instrument_mapping_preserves_symbol_verbatim() {
        assert_eq!(
            build_instrument(
                AssetType::Stock,
                Some(MarketSegment::CnStock),
                Some(Exchange::Sse),
                "600519.SH",
            )
            .unwrap(),
            "CN-SSE-600519.SH"
        );
        assert_eq!(
            build_instrument(
                AssetType::Stock,
                Some(MarketSegment::CnStock),
                Some(Exchange::Sse),
                " sh600519 ",
            )
            .unwrap(),
            "CN-SSE- sh600519 "
        );
        assert_eq!(
            build_instrument(
                AssetType::Commodity,
                Some(MarketSegment::CnMain),
                Some(Exchange::Shfe),
                "Au9999",
            )
            .unwrap(),
            "CN-SHFE-Au9999"
        );
        assert_eq!(
            build_instrument(AssetType::Forex, None, Some(Exchange::Global), "eur/usd").unwrap(),
            "GLOBAL-OTC-eur/usd"
        );
        assert_eq!(
            build_instrument(AssetType::Crypto, None, Some(Exchange::Global), "BTCUSDT").unwrap(),
            "GLOBAL-CRYPTO-BTCUSDT"
        );
    }

    #[test]
    fn request_mapping_requires_explicit_market_levels() {
        assert!(matches!(
            build_bars_request(
                "auto",
                AssetType::Stock,
                None,
                None,
                "600519",
                IntervalId::D1,
                (None, None),
            ),
            Err(TapeHubError::MissingSegment)
        ));
        assert!(matches!(
            build_bars_request(
                "auto",
                AssetType::Stock,
                Some(MarketSegment::CnStock),
                None,
                "600519",
                IntervalId::D1,
                (None, None),
            ),
            Err(TapeHubError::MissingExchange)
        ));
        assert!(matches!(
            build_instrument(AssetType::Forex, None, None, "EURUSD"),
            Err(TapeHubError::MissingExchange)
        ));
    }

    #[test]
    fn request_mapping_includes_full_end_date() {
        let request = build_bars_request(
            "TQSDK",
            AssetType::Commodity,
            Some(MarketSegment::CnMain),
            Some(Exchange::Shfe),
            "au",
            IntervalId::M5,
            (Some(date(2026, 11, 16)), Some(date(2026, 11, 23))),
        )
        .unwrap();
        assert_eq!(request.provider, "tqsdk");
        assert_eq!(request.asset_type, "continuous");
        assert_eq!(request.instrument, "CN-SHFE-au");
        assert_eq!(request.interval, "PT5M");
        assert_eq!(request.start, "2026-11-16T00:00:00+08:00");
        assert_eq!(request.end, "2026-11-23T23:59:59.999999999+08:00");
    }

    #[test]
    fn response_conversion_preserves_missing_volume() {
        let bars = vec![TapeHubBar {
            timestamp: "2026-11-23T22:00:00+08:00".to_owned(),
            open: Some(785.82),
            high: Some(788.36),
            low: Some(783.98),
            close: Some(787.24),
            volume: None,
        }];
        let converted = convert_bars(bars, 0).unwrap();
        assert_eq!(converted[0].volume, None);
        assert_eq!(converted[0].time, 1_795_442_400);
    }

    #[test]
    fn response_conversion_rejects_missing_price_and_bad_ohlc() {
        let missing = TapeHubBar {
            timestamp: "2026-11-23T22:00:00+08:00".to_owned(),
            open: None,
            high: Some(10.0),
            low: Some(9.0),
            close: Some(9.5),
            volume: Some(100.0),
        };
        assert!(convert_bars(vec![missing], 0).is_err());
        let bad = TapeHubBar {
            timestamp: "2026-11-23T22:00:00+08:00".to_owned(),
            open: Some(9.5),
            high: Some(9.0),
            low: Some(8.0),
            close: Some(9.5),
            volume: Some(100.0),
        };
        assert!(convert_bars(vec![bad], 0).is_err());
    }

    #[test]
    fn interval_mapping_distinguishes_minutes_and_months() {
        assert_eq!(IntervalId::M60.tapehub_code(), Some("PT1H"));
        assert_eq!(IntervalId::M120.tapehub_code(), Some("PT2H"));
        assert_eq!(IntervalId::MO1.tapehub_code(), Some("P1M"));
        assert_eq!(IntervalId::Custom.tapehub_code(), None);
    }
}
