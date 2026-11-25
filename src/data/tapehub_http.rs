//! TapeHub 公共 HTTP API 客户端。所有阻塞方法都必须从后台线程调用。
//! 客户端禁止自动重定向，避免认证头被转发到其他源；单个响应限制为 32 MiB。

use std::io::Read;
use std::time::Duration;

use chrono::{DateTime, FixedOffset, NaiveDate, TimeZone};
use serde::{Deserialize, de::DeserializeOwned};
use thiserror::Error;

use super::{sanitize_untrusted_text, truncate_utf8, truncate_utf8_with_note};
use crate::model::market::{
    AssetType, Candle, Exchange, InstrumentRef, IntervalId, MarketSegment, UTC8_OFFSET_SECONDS,
};
use crate::model::settings::normalize_tapehub_timeout;

const PAGE_LIMIT: usize = 5000;
const MAX_PAGES: usize = 8;
const MAX_RESPONSE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_INSTRUMENT_CANDIDATES: usize = 200;
const MAX_INSTRUMENT_FIELD_BYTES: usize = 256;
const MAX_API_FIELD_BYTES: usize = 256;
const MAX_API_ERROR_MESSAGE_BYTES: usize = 1024;
const MAX_WARNINGS: usize = 256;
const MAX_WARNING_TEXT_BYTES: usize = 64 * 1024;
const WARNING_OMISSION_SUFFIX: &str = "；部分 warning 已省略";
/// `/health`、`/v1/capabilities` 与品种解析的固定超时秒数，不受设置影响。
const FIXED_TIMEOUT_SECONDS: u64 = 3;
const CONNECT_TIMEOUT_SECONDS: u64 = 30;
const CLIENT_FALLBACK_TIMEOUT_SECONDS: u64 = 30;

#[derive(Debug, Error)]
pub enum TapeHubError {
    #[error("构建 HTTP 客户端失败：{0}")]
    Client(String),
    #[error("请求失败：{0}")]
    Request(String),
    /// 请求超时。`seconds` 是生效的超时秒数；
    /// `adjustable` 为真表示该时限来自「设置 → 数据查询超时」。只带数值，不含外部文本。
    #[error("请求超时{}", timeout_detail(*seconds, *adjustable))]
    Timeout { seconds: u64, adjustable: bool },
    #[error("响应状态异常：{0}")]
    Status(reqwest::StatusCode),
    #[error("响应体超过客户端 {limit} 字节保护上限")]
    ResponseTooLarge { limit: u64 },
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

impl TapeHubError {
    fn redact(mut self, api_key: &str) -> Self {
        match &mut self {
            Self::Client(text)
            | Self::Request(text)
            | Self::Json(text)
            | Self::InvalidData(text) => *text = sanitize_untrusted_text(text, api_key),
            Self::Api {
                code,
                message,
                request_id,
            } => {
                *code = sanitize_untrusted_text(code, api_key);
                *message = sanitize_untrusted_text(message, api_key);
                *request_id = sanitize_untrusted_text(request_id, api_key);
            }
            // 其余变体（含只带秒数的 Timeout）不含来自请求或响应的文本，无需脱敏。
            _ => {}
        }
        self
    }
}

/// 超时提示的括注：bars 超时带上配置秒数并指向设置项，固定超时只说明秒数。
fn timeout_detail(seconds: u64, adjustable: bool) -> String {
    if !adjustable {
        format!("（超过 {seconds} 秒未完成）")
    } else {
        format!("（超过 {seconds} 秒未完成），可在「设置 → 数据查询超时」中调整")
    }
}

/// 请求的超时来源：固定秒数的检查类请求，或 bars 请求的用户配置值（1～60 秒）。
#[derive(Clone, Copy)]
struct RequestTimeout {
    seconds: u64,
    adjustable: bool,
}

impl RequestTimeout {
    const FIXED: Self = Self {
        seconds: FIXED_TIMEOUT_SECONDS,
        adjustable: false,
    };

    fn bars(seconds: u64) -> Self {
        Self {
            seconds: normalize_tapehub_timeout(seconds),
            adjustable: true,
        }
    }

    fn duration(self) -> Duration {
        Duration::from_secs(self.seconds)
    }

    fn timeout_error(self) -> TapeHubError {
        TapeHubError::Timeout {
            seconds: self.seconds,
            adjustable: self.adjustable,
        }
    }
}

/// 发送阶段失败：超时单独归类，界面据此区分「这一次慢」与「连不上」。
fn send_error(error: reqwest::Error, timeout: RequestTimeout) -> TapeHubError {
    if error.is_timeout() {
        timeout.timeout_error()
    } else {
        TapeHubError::Request(error.to_string())
    }
}

/// 响应体读取失败。总超时在读取阶段触发时，reqwest 把自己的 `reqwest::Error` 包进
/// `io::Error`（内部仍带超时来源），这里还原后同样按超时归类。
fn read_error(error: std::io::Error, timeout: RequestTimeout) -> TapeHubError {
    let is_timeout = error.kind() == std::io::ErrorKind::TimedOut
        || error
            .get_ref()
            .and_then(|inner| inner.downcast_ref::<reqwest::Error>())
            .is_some_and(reqwest::Error::is_timeout);
    if is_timeout {
        timeout.timeout_error()
    } else {
        TapeHubError::Request(error.to_string())
    }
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

fn validate_candidates(
    candidates: Vec<InstrumentCandidate>,
) -> Result<Vec<InstrumentCandidate>, TapeHubError> {
    let mut seen = std::collections::HashSet::new();
    let mut unique = Vec::new();
    for candidate in candidates {
        if [
            &candidate.instrument,
            &candidate.market,
            &candidate.exchange,
            &candidate.symbol,
        ]
        .into_iter()
        .chain(candidate.asset_type.iter())
        .any(|field| field.len() > MAX_INSTRUMENT_FIELD_BYTES)
        {
            return Err(TapeHubError::InvalidData(format!(
                "品种候选字段超过 {MAX_INSTRUMENT_FIELD_BYTES} 字节保护上限"
            )));
        }
        if seen.contains(&candidate) {
            continue;
        }
        if unique.len() >= MAX_INSTRUMENT_CANDIDATES {
            return Err(TapeHubError::InvalidData(format!(
                "品种候选超过 {MAX_INSTRUMENT_CANDIDATES} 条，请细化品种代码"
            )));
        }
        seen.insert(candidate.clone());
        unique.push(candidate);
    }
    Ok(unique)
}

fn push_warning(
    warning: String,
    warnings: &mut Vec<String>,
    seen: &mut std::collections::HashSet<String>,
    omitted: &mut bool,
) {
    if seen.contains(&warning) {
        return;
    }
    if warnings.len() >= MAX_WARNINGS {
        *omitted = true;
        return;
    }
    seen.insert(warning.clone());
    warnings.push(warning);
}

fn bound_warnings(warnings: Vec<String>, mut omitted: bool) -> Vec<String> {
    if warnings.len() > MAX_WARNINGS {
        omitted = true;
    }
    let mut bounded = Vec::new();
    let mut used = 0usize;
    for warning in warnings.into_iter().take(MAX_WARNINGS) {
        let separator = if bounded.is_empty() { 0 } else { "；".len() };
        let Some(remaining) =
            MAX_WARNING_TEXT_BYTES.checked_sub(used + separator + WARNING_OMISSION_SUFFIX.len())
        else {
            omitted = true;
            break;
        };
        if remaining == 0 {
            omitted = true;
            break;
        }
        let text = truncate_utf8(&warning, remaining);
        let truncated = text.len() < warning.len();
        if text.is_empty() && !warning.is_empty() {
            omitted = true;
            break;
        }
        used += separator + text.len();
        bounded.push(text);
        if truncated {
            omitted = true;
            break;
        }
    }
    if omitted {
        if let Some(last) = bounded.last_mut() {
            last.push_str(WARNING_OMISSION_SUFFIX);
        } else {
            bounded.push(WARNING_OMISSION_SUFFIX.trim_start_matches('；').to_owned());
        }
    }
    bounded
}

pub struct TapeHubHttpClient {
    client: reqwest::blocking::Client,
    base_url: String,
    api_key: Option<String>,
}

impl TapeHubHttpClient {
    pub fn new(base_url: impl Into<String>, api_key: &str) -> Result<Self, TapeHubError> {
        let client = reqwest::blocking::Client::builder()
            .user_agent("ChartHub/0.1")
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(CLIENT_FALLBACK_TIMEOUT_SECONDS))
            .connect_timeout(Duration::from_secs(CONNECT_TIMEOUT_SECONDS))
            .build()
            .map_err(|e| TapeHubError::Client(e.to_string()))?;
        let api_key = if api_key.is_empty() {
            None
        } else {
            reqwest::header::HeaderValue::from_bytes(api_key.as_bytes())
                .map_err(|_| TapeHubError::Client("X-Api-Key 不是有效的 HTTP 请求头".to_owned()))?;
            Some(api_key.to_owned())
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
            Some(api_key) => builder.header("X-Api-Key", api_key.as_str()),
            None => builder,
        }
    }

    fn sanitize_text(&self, text: &str) -> String {
        sanitize_untrusted_text(text, self.api_key.as_deref().unwrap_or(""))
    }

    fn redact_error(&self, error: TapeHubError) -> TapeHubError {
        let mut error = error.redact(self.api_key.as_deref().unwrap_or(""));
        if let TapeHubError::Api { message, .. } = &mut error {
            *message = truncate_utf8_with_note(message, MAX_API_ERROR_MESSAGE_BYTES);
        }
        error
    }

    pub fn ping(&self) -> Result<(), TapeHubError> {
        let resp = self
            .client
            .get(format!("{}/health", self.base_url))
            .timeout(RequestTimeout::FIXED.duration())
            .header("accept", "application/json")
            .send()
            .map_err(|e| send_error(e, RequestTimeout::FIXED))?;
        if resp.status().is_success() {
            Ok(())
        } else {
            Err(TapeHubError::Status(resp.status()))
        }
    }

    pub fn validate_api_key(&self) -> Result<(), TapeHubError> {
        self.validate_api_key_inner()
            .map_err(|error| self.redact_error(error))
    }

    fn validate_api_key_inner(&self) -> Result<(), TapeHubError> {
        let resp = self
            .api_get("/v1/capabilities")
            .timeout(RequestTimeout::FIXED.duration())
            .send()
            .map_err(|e| send_error(e, RequestTimeout::FIXED))?;
        decode_json_response::<serde::de::IgnoredAny>(resp, RequestTimeout::FIXED)?;
        Ok(())
    }

    pub fn resolve_instruments(
        &self,
        query: &str,
    ) -> Result<Vec<InstrumentCandidate>, TapeHubError> {
        let candidates = self
            .resolve_instruments_inner(query)
            .map_err(|error| self.redact_error(error))?;
        Ok(candidates
            .into_iter()
            .map(|mut candidate| {
                candidate.instrument = self.sanitize_text(&candidate.instrument);
                candidate.market = self.sanitize_text(&candidate.market);
                candidate.exchange = self.sanitize_text(&candidate.exchange);
                candidate.symbol = self.sanitize_text(&candidate.symbol);
                if let Some(asset_type) = candidate.asset_type.take() {
                    candidate.asset_type = Some(self.sanitize_text(&asset_type));
                }
                candidate
            })
            .collect())
    }

    fn resolve_instruments_inner(
        &self,
        query: &str,
    ) -> Result<Vec<InstrumentCandidate>, TapeHubError> {
        let resp = self
            .api_get("/v1/instruments/resolve")
            .timeout(RequestTimeout::FIXED.duration())
            .query(&[("q", query)])
            .send()
            .map_err(|e| send_error(e, RequestTimeout::FIXED))?;
        let envelope: ResolveEnvelope = decode_json_response(resp, RequestTimeout::FIXED)?;
        validate_candidates(envelope.data.candidates)
    }

    pub fn fetch_candles(
        &self,
        request: &BarsRequest,
        timeout_seconds: u64,
    ) -> Result<TapeHubBars, TapeHubError> {
        let mut bars = self
            .fetch_candles_inner(request, timeout_seconds)
            .map_err(|error| self.redact_error(error))?;
        bars.instrument = self.sanitize_text(&bars.instrument);
        bars.provider = self.sanitize_text(&bars.provider);
        bars.variant = self.sanitize_text(&bars.variant);
        Ok(bars)
    }

    fn fetch_candles_inner(
        &self,
        request: &BarsRequest,
        timeout_seconds: u64,
    ) -> Result<TapeHubBars, TapeHubError> {
        let mut candles = Vec::new();
        let mut warnings = Vec::new();
        let mut warning_seen = std::collections::HashSet::new();
        let mut warnings_omitted = false;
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
            validate_api_field(&meta.provider, "meta.provider")?;
            validate_api_field(&meta.variant, "meta.variant")?;
            if !data.instrument.eq_ignore_ascii_case(&request.instrument)
                || data.asset_type != request.asset_type
                || data.interval != request.interval
            {
                return Err(TapeHubError::InvalidData("响应身份与请求不一致".to_owned()));
            }
            if let Some(actual) = &provider {
                if actual != &meta.provider || variant != meta.variant {
                    return Err(TapeHubError::InvalidData(
                        "分页响应的 Provider/variant 不一致".to_owned(),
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
            warnings_omitted |= envelope.warnings.omitted;
            for warning in envelope.warnings.items {
                let warning = self.sanitize_text(&warning);
                let warning = if warning.len() > MAX_WARNING_TEXT_BYTES {
                    warnings_omitted = true;
                    truncate_utf8(&warning, MAX_WARNING_TEXT_BYTES)
                } else {
                    warning
                };
                push_warning(
                    warning,
                    &mut warnings,
                    &mut warning_seen,
                    &mut warnings_omitted,
                );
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
            push_warning(
                format!("已达到客户端 {} 页分页保护上限", MAX_PAGES),
                &mut warnings,
                &mut warning_seen,
                &mut warnings_omitted,
            );
        }
        let warnings = bound_warnings(warnings, warnings_omitted);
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
        let timeout = RequestTimeout::bars(timeout_seconds);
        let builder = self
            .api_get("/v1/market/bars")
            .query(&request.query(offset))
            .timeout(timeout.duration());
        let resp = builder.send().map_err(|e| send_error(e, timeout))?;
        decode_json_response(resp, timeout)
    }
}

fn read_response_text(
    resp: reqwest::blocking::Response,
    limit: u64,
    timeout: RequestTimeout,
) -> Result<String, TapeHubError> {
    if resp.content_length().is_some_and(|length| length > limit) {
        return Err(TapeHubError::ResponseTooLarge { limit });
    }
    let mut bytes = Vec::new();
    resp.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| read_error(e, timeout))?;
    if bytes.len() as u64 > limit {
        return Err(TapeHubError::ResponseTooLarge { limit });
    }
    String::from_utf8(bytes)
        .map_err(|e| TapeHubError::InvalidData(format!("响应体不是合法 UTF-8：{e}")))
}

fn validate_api_field(value: &str, field: &str) -> Result<(), TapeHubError> {
    if value.len() > MAX_API_FIELD_BYTES {
        Err(TapeHubError::InvalidData(format!(
            "{field} 超过 {MAX_API_FIELD_BYTES} 字节保护上限"
        )))
    } else {
        Ok(())
    }
}

fn decode_json_response<T: DeserializeOwned>(
    resp: reqwest::blocking::Response,
    timeout: RequestTimeout,
) -> Result<T, TapeHubError> {
    let status = resp.status();
    let text = read_response_text(resp, MAX_RESPONSE_BYTES, timeout)?;
    if !status.is_success() {
        if let Ok(envelope) = serde_json::from_str::<ErrorEnvelope>(&text) {
            let error = envelope.error;
            validate_api_field(&error.code, "error.code")?;
            validate_api_field(&error.request_id, "error.request_id")?;
            return Err(TapeHubError::Api {
                code: error.code,
                message: error.message,
                request_id: error.request_id,
            });
        }
        return Err(TapeHubError::Status(status));
    }
    serde_json::from_str(&text).map_err(|error| {
        TapeHubError::Json(format!(
            "类别 {:?}，第 {} 行第 {} 列",
            error.classify(),
            error.line(),
            error.column()
        ))
    })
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

#[derive(Debug, Default)]
struct ResponseWarnings {
    items: Vec<String>,
    omitted: bool,
}

fn deserialize_warnings<'de, D>(deserializer: D) -> Result<ResponseWarnings, D::Error>
where
    D: serde::Deserializer<'de>,
{
    struct WarningsVisitor;

    impl<'de> serde::de::Visitor<'de> for WarningsVisitor {
        type Value = ResponseWarnings;

        fn expecting(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
            formatter.write_str("an array of warning strings")
        }

        fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
        where
            A: serde::de::SeqAccess<'de>,
        {
            let mut warnings = ResponseWarnings::default();
            while let Some(warning) = seq.next_element::<String>()? {
                if warnings.items.len() >= MAX_WARNINGS {
                    warnings.omitted = true;
                } else {
                    warnings.items.push(warning);
                }
            }
            Ok(warnings)
        }
    }

    deserializer.deserialize_seq(WarningsVisitor)
}

#[derive(Debug, Deserialize)]
struct BarsEnvelope {
    data: BarsData,
    meta: BarsMeta,
    #[serde(default, deserialize_with = "deserialize_warnings")]
    warnings: ResponseWarnings,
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

    /// 响应头立即返回、响应体延迟发送：用于验证读取响应体阶段触发的总超时。
    fn serve_slow_body(delay: Duration, body: String) -> (String, std::thread::JoinHandle<()>) {
        use std::io::{Read, Write};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 8192];
            let _ = stream.read(&mut buffer).unwrap();
            let header = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            );
            let _ = stream.write_all(header.as_bytes());
            let _ = stream.flush();
            std::thread::sleep(delay);
            let _ = stream.write_all(body.as_bytes());
        });
        (address, handle)
    }

    /// 收到请求后不作任何响应直接断开：属于连接失败，不是超时。
    fn serve_disconnect() -> (String, std::thread::JoinHandle<()>) {
        use std::io::Read;

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = format!("http://{}", listener.local_addr().unwrap());
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 8192];
            let _ = stream.read(&mut buffer).unwrap();
            drop(stream);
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
    fn api_key_is_not_forwarded_on_cross_origin_redirect() {
        use std::io::{Read, Write};
        use std::sync::mpsc;

        let target = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        target.set_nonblocking(true).unwrap();
        let target_url = format!("http://{}", target.local_addr().unwrap());
        let (stop_tx, stop_rx) = mpsc::channel();
        let target_thread = std::thread::spawn(move || {
            loop {
                if stop_rx.try_recv().is_ok() {
                    return None;
                }
                let accepted = target.accept();
                match accepted {
                    Ok((mut stream, _)) => {
                        let mut buffer = [0u8; 8192];
                        let size = stream.read(&mut buffer).unwrap();
                        let request = String::from_utf8_lossy(&buffer[..size]).into_owned();
                        let response = "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}";
                        stream.write_all(response.as_bytes()).unwrap();
                        return Some(request);
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("目标服务接收失败：{error}"),
                }
            }
        });

        let redirector = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let redirect_url = format!("http://{}", redirector.local_addr().unwrap());
        let redirect_thread = std::thread::spawn(move || {
            let (mut stream, _) = redirector.accept().unwrap();
            let mut buffer = [0u8; 8192];
            let size = stream.read(&mut buffer).unwrap();
            let request = String::from_utf8_lossy(&buffer[..size]).into_owned();
            let response = format!(
                "HTTP/1.1 302 Found\r\nLocation: {target_url}/v1/capabilities\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            stream.write_all(response.as_bytes()).unwrap();
            request
        });

        let client = TapeHubHttpClient::new(redirect_url, "secret-key").unwrap();
        let result = client.validate_api_key();
        let initial_request = redirect_thread.join().unwrap();
        let _ = stop_tx.send(());
        let forwarded_request = target_thread.join().unwrap();

        assert!(initial_request.contains("secret-key"));
        assert!(matches!(
            result,
            Err(TapeHubError::Status(reqwest::StatusCode::FOUND))
        ));
        assert!(forwarded_request.is_none());
    }

    #[test]
    fn response_body_limit_is_enforced() {
        let (url, _requests, server) = serve(vec![(200, "123456789".to_owned())]);
        let client = TapeHubHttpClient::new(url, "").unwrap();
        let response = client
            .client
            .get(format!("{}/", client.base_url))
            .send()
            .unwrap();
        assert!(matches!(
            read_response_text(response, 8, RequestTimeout::FIXED),
            Err(TapeHubError::ResponseTooLarge { limit: 8 })
        ));
        server.join().unwrap();

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            use std::io::{Read, Write};

            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 2048];
            let _ = stream.read(&mut buffer).unwrap();
            stream
                .write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nConnection: close\r\n\r\n1234567\xe6\xb1\x89",
                )
                .unwrap();
        });
        let response = client.client.get(url).send().unwrap();
        assert!(matches!(
            read_response_text(response, 8, RequestTimeout::FIXED),
            Err(TapeHubError::ResponseTooLarge { limit: 8 })
        ));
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
    fn capabilities_validation_checks_large_json_without_retaining_a_value_tree() {
        let large = format!("[{}]", vec!["0"; 100_000].join(","));
        let (url, _requests, server) = serve(vec![(200, large)]);
        let client = TapeHubHttpClient::new(url, "").unwrap();
        client.validate_api_key().unwrap();
        server.join().unwrap();

        let (url, _requests, server) = serve(vec![(200, "[".to_owned())]);
        let client = TapeHubHttpClient::new(url, "").unwrap();
        assert!(matches!(
            client.validate_api_key(),
            Err(TapeHubError::Json(_))
        ));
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
    fn candidate_validation_deduplicates_complete_rows() {
        let row = candidate("CN-SSE-600519", "CN", "SSE", Some("stock"));
        let validated = validate_candidates(vec![row.clone(), row]).unwrap();
        assert_eq!(validated.len(), 1);
        assert_eq!(validated[0].instrument, "CN-SSE-600519");
    }

    #[test]
    fn candidate_validation_rejects_too_many_unique_rows() {
        let rows = (0..=MAX_INSTRUMENT_CANDIDATES)
            .map(|index| {
                let instrument = format!("CN-SSE-{index}");
                candidate(&instrument, "CN", "SSE", Some("stock"))
            })
            .collect();
        assert!(matches!(
            validate_candidates(rows),
            Err(TapeHubError::InvalidData(message)) if message.contains("200")
        ));
    }

    #[test]
    fn candidate_validation_rejects_overlong_fields() {
        let instrument = format!("CN-SSE-{}", "A".repeat(MAX_INSTRUMENT_FIELD_BYTES + 1));
        let row = candidate(&instrument, "CN", "SSE", Some("stock"));
        assert!(matches!(
            validate_candidates(vec![row]),
            Err(TapeHubError::InvalidData(message)) if message.contains("256")
        ));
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
    fn bars_timeout_preserves_valid_values_and_defaults_out_of_range_values() {
        for input in [1, 10, 60] {
            let timeout = RequestTimeout::bars(input);
            assert_eq!(timeout.seconds, input);
            assert_eq!(timeout.duration(), Duration::from_secs(input));
        }
        for input in [0, 61, u64::MAX] {
            let timeout = RequestTimeout::bars(input);
            assert_eq!(timeout.seconds, 10);
            assert_eq!(timeout.duration(), Duration::from_secs(10));
        }
    }

    #[test]
    fn out_of_range_bars_timeout_uses_bounded_default() {
        let (url, server) = serve_slow(Duration::from_millis(100), page(0, 1, false));
        let client = TapeHubHttpClient::new(url, "").unwrap();
        let result = client.fetch_candles(&test_request(), 61).unwrap();
        assert_eq!(result.candles.len(), 1);
        server.join().unwrap();
    }

    #[test]
    fn finite_bars_timeout_rejects_slow_response() {
        let (url, server) = serve_slow(Duration::from_millis(1200), page(0, 1, false));
        let client = TapeHubHttpClient::new(url, "secret-key").unwrap();
        let error = client.fetch_candles(&test_request(), 1).unwrap_err();
        assert!(matches!(
            error,
            TapeHubError::Timeout {
                seconds: 1,
                adjustable: true
            }
        ));
        // 文案直说超时、带上配置秒数并指向设置项，且不含 API Key。
        let text = error.to_string();
        assert!(text.contains("请求超时"), "{text}");
        assert!(text.contains("1 秒"), "{text}");
        assert!(text.contains("数据查询超时"), "{text}");
        assert!(!text.contains("secret-key"), "{text}");
        server.join().unwrap();
    }

    #[test]
    fn bars_timeout_while_reading_body_is_timeout() {
        // 响应头已到、响应体超时未完成：读取阶段的超时同样归为 Timeout，而不是 Request。
        let (url, server) = serve_slow_body(Duration::from_millis(1200), page(0, 1, false));
        let client = TapeHubHttpClient::new(url, "secret-key").unwrap();
        let error = client.fetch_candles(&test_request(), 1).unwrap_err();
        assert!(matches!(
            error,
            TapeHubError::Timeout {
                seconds: 1,
                adjustable: true
            }
        ));
        assert!(!error.to_string().contains("secret-key"));
        server.join().unwrap();
    }

    #[test]
    fn resolve_timeout_reports_fixed_limit() {
        // 品种解析固定 3 秒，不受「数据查询超时」影响：文案不应指向该设置。
        let (url, server) = serve_slow(Duration::from_millis(3500), page(0, 1, false));
        let client = TapeHubHttpClient::new(url, "").unwrap();
        let error = client.resolve_instruments("600519").unwrap_err();
        server.join().unwrap();
        assert!(matches!(
            error,
            TapeHubError::Timeout {
                seconds: FIXED_TIMEOUT_SECONDS,
                adjustable: false
            }
        ));
        let text = error.to_string();
        assert!(text.contains("请求超时"), "{text}");
        assert!(text.contains("3 秒"), "{text}");
        assert!(!text.contains("数据查询超时"), "{text}");
    }

    #[test]
    fn dropped_connection_is_request_error_not_timeout() {
        let (url, server) = serve_disconnect();
        let client = TapeHubHttpClient::new(url, "").unwrap();
        let error = client.fetch_candles(&test_request(), 40).unwrap_err();
        server.join().unwrap();
        assert!(matches!(error, TapeHubError::Request(_)), "{error}");
    }

    #[test]
    fn bars_timeout_message_uses_normalized_seconds() {
        let message = |timeout: RequestTimeout| {
            TapeHubError::Timeout {
                seconds: timeout.seconds,
                adjustable: timeout.adjustable,
            }
            .to_string()
        };
        let bars = message(RequestTimeout::bars(10));
        assert!(bars.starts_with("请求超时"), "{bars}");
        assert!(bars.contains("10 秒"), "{bars}");
        assert!(bars.contains("数据查询超时"), "{bars}");

        let out_of_range = message(RequestTimeout::bars(u64::MAX));
        assert!(out_of_range.contains("10 秒"), "{out_of_range}");
        assert!(out_of_range.contains("数据查询超时"), "{out_of_range}");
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
    fn client_bounds_warning_elements_before_aggregation() {
        let mut value = serde_json::from_str::<serde_json::Value>(&page(0, 1, false)).unwrap();
        value["warnings"] = serde_json::json!(
            (0..MAX_WARNINGS + 50)
                .map(|index| format!("warning-{index}"))
                .collect::<Vec<_>>()
        );
        let (url, _requests, server) = serve(vec![(200, value.to_string())]);
        let client = TapeHubHttpClient::new(url, "").unwrap();

        let bars = client.fetch_candles(&test_request(), 40).unwrap();
        assert_eq!(bars.warnings.len(), MAX_WARNINGS);
        assert!(bars.warnings[0] == "warning-0");
        assert!(
            bars.warnings
                .last()
                .is_some_and(|warning| warning.ends_with(WARNING_OMISSION_SUFFIX))
        );
        server.join().unwrap();
    }

    #[test]
    fn bounded_warnings_still_validate_elements_beyond_retention_limit() {
        let mut value = serde_json::from_str::<serde_json::Value>(&page(0, 1, false)).unwrap();
        let mut warnings = vec!["warning".to_owned(); MAX_WARNINGS + 1];
        warnings.push("last-string".to_owned());
        value["warnings"] = serde_json::json!(warnings);
        value["warnings"][MAX_WARNINGS + 1] = serde_json::json!(42);

        assert!(serde_json::from_value::<BarsEnvelope>(value).is_err());
    }

    #[test]
    fn warning_collection_deduplicates_and_bounds_output() {
        let mut warnings = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut omitted = false;
        push_warning("重复".to_owned(), &mut warnings, &mut seen, &mut omitted);
        push_warning("重复".to_owned(), &mut warnings, &mut seen, &mut omitted);
        assert_eq!(warnings, vec!["重复"]);
        assert!(!omitted);

        for index in 0..MAX_WARNINGS {
            push_warning(
                format!("warning-{index}"),
                &mut warnings,
                &mut seen,
                &mut omitted,
            );
        }
        assert!(omitted);
        assert_eq!(warnings.len(), MAX_WARNINGS);

        let bounded = bound_warnings(warnings, omitted);
        assert!(bounded.len() <= MAX_WARNINGS);
        assert!(bounded.join("；").len() <= MAX_WARNING_TEXT_BYTES);
        assert!(bounded.last().is_some_and(|text| text.contains("已省略")));
    }

    #[test]
    fn warning_redaction_happens_before_truncation() {
        let secret = "s".repeat(32);
        let warning = format!(
            "{}{secret}",
            "x".repeat(MAX_WARNING_TEXT_BYTES - secret.len() / 2)
        );
        let mut value = serde_json::from_str::<serde_json::Value>(&page(0, 1, false)).unwrap();
        value["warnings"] = serde_json::json!([warning]);
        let (url, _requests, server) = serve(vec![(200, value.to_string())]);
        let client = TapeHubHttpClient::new(url, &secret).unwrap();
        let bars = client.fetch_candles(&test_request(), 40).unwrap();
        let text = bars.warnings.join("；");
        assert!(!text.contains(&secret[..16]));
        server.join().unwrap();
    }

    #[test]
    fn warning_text_limit_preserves_utf8_boundaries() {
        let mut warnings = Vec::new();
        let mut seen = std::collections::HashSet::new();
        let mut omitted = false;
        push_warning(
            "汉".repeat(MAX_WARNING_TEXT_BYTES),
            &mut warnings,
            &mut seen,
            &mut omitted,
        );
        let bounded = bound_warnings(warnings, omitted);
        assert_eq!(bounded.len(), 1);
        assert!(bounded[0].len() <= MAX_WARNING_TEXT_BYTES);
        assert!(bounded[0].ends_with(WARNING_OMISSION_SUFFIX));
    }

    #[test]
    fn client_rejects_variant_change_between_pages() {
        let mut second = serde_json::from_str::<serde_json::Value>(&page(PAGE_LIMIT, 1, false))
            .expect("第二页响应应可解析");
        second["meta"]["variant"] = serde_json::json!("different-variant");
        let (url, _requests, server) = serve(vec![
            (200, page(0, PAGE_LIMIT, false)),
            (200, second.to_string()),
        ]);
        let client = TapeHubHttpClient::new(url, "").unwrap();

        assert!(matches!(
            client.fetch_candles(&test_request(), 40),
            Err(TapeHubError::InvalidData(message)) if message.contains("variant")
        ));
        server.join().unwrap();
    }

    /// 修改 [`page`] 生成的响应后序列化，用于构造越界的分页响应。
    fn edited_page(
        offset: usize,
        count: usize,
        edit: impl FnOnce(&mut serde_json::Value),
    ) -> String {
        let mut value = serde_json::from_str::<serde_json::Value>(&page(offset, count, false))
            .expect("分页响应应可解析");
        edit(&mut value);
        value.to_string()
    }

    #[test]
    fn client_marks_partial_when_page_limit_is_reached() {
        // 每页都满且自身不声明 partial：用尽 8 页仍未到末尾时由客户端标记不完整。
        let pages: Vec<(u16, String)> = (0..MAX_PAGES)
            .map(|index| (200, page(index * PAGE_LIMIT, PAGE_LIMIT, false)))
            .collect();
        let (url, requests, server) = serve(pages);
        let client = TapeHubHttpClient::new(url, "").unwrap();

        let result = client.fetch_candles(&test_request(), 40).unwrap();

        assert_eq!(result.candles.len(), MAX_PAGES * PAGE_LIMIT);
        assert!(result.partial, "页数用尽仍未到末尾应标记为不完整");
        assert_eq!(
            result.warnings,
            vec![format!("已达到客户端 {MAX_PAGES} 页分页保护上限")]
        );
        for index in 0..MAX_PAGES {
            assert!(
                requests
                    .recv()
                    .unwrap()
                    .contains(&format!("offset={}", index * PAGE_LIMIT))
            );
        }
        assert!(requests.try_recv().is_err(), "达到页数上限后不再请求下一页");
        server.join().unwrap();
    }

    #[test]
    fn client_stops_at_short_last_page_without_page_limit_warning() {
        // 第 8 页未满：已到末尾，不属于页数用尽，不标记不完整也不产生 warning。
        let mut pages: Vec<(u16, String)> = (0..MAX_PAGES - 1)
            .map(|index| (200, page(index * PAGE_LIMIT, PAGE_LIMIT, false)))
            .collect();
        pages.push((200, page((MAX_PAGES - 1) * PAGE_LIMIT, 1, false)));
        let (url, _requests, server) = serve(pages);
        let client = TapeHubHttpClient::new(url, "").unwrap();

        let result = client.fetch_candles(&test_request(), 40).unwrap();

        assert_eq!(result.candles.len(), (MAX_PAGES - 1) * PAGE_LIMIT + 1);
        assert!(!result.partial);
        assert!(result.warnings.is_empty());
        server.join().unwrap();
    }

    #[test]
    fn client_rejects_count_mismatch() {
        for count in [0, 2] {
            let body = edited_page(0, 1, |value| {
                value["meta"]["count"] = serde_json::json!(count);
            });
            let (url, _requests, server) = serve(vec![(200, body)]);
            let client = TapeHubHttpClient::new(url, "").unwrap();
            assert!(
                matches!(
                    client.fetch_candles(&test_request(), 40),
                    Err(TapeHubError::InvalidData(message)) if message.contains("meta.count")
                ),
                "meta.count = {count} 与实际 1 根不符时应被拒绝"
            );
            server.join().unwrap();
        }
    }

    #[test]
    fn client_rejects_cross_page_duplicate_or_unordered_timestamps() {
        let base = DateTime::parse_from_rfc3339("2026-01-01T00:00:00+08:00").unwrap();
        // 第二页首根：与第一页最后一根相同 → 重复；早于第一页最后一根 → 乱序。
        let timestamps = [
            base + chrono::Duration::minutes((PAGE_LIMIT - 1) as i64 * 5),
            base + chrono::Duration::minutes(5),
        ];
        for timestamp in timestamps {
            let second = edited_page(PAGE_LIMIT, 1, |value| {
                value["data"]["bars"][0]["timestamp"] = serde_json::json!(timestamp.to_rfc3339());
            });
            let (url, _requests, server) =
                serve(vec![(200, page(0, PAGE_LIMIT, false)), (200, second)]);
            let client = TapeHubHttpClient::new(url, "").unwrap();
            assert!(
                matches!(
                    client.fetch_candles(&test_request(), 40),
                    Err(TapeHubError::InvalidData(message))
                        if message.contains("第 5001 根") && message.contains("时间戳重复或乱序")
                ),
                "第二页首根时间 {} 应被拒绝",
                timestamp.to_rfc3339()
            );
            server.join().unwrap();
        }
    }

    #[test]
    fn client_rejects_provider_change_between_pages() {
        let second = edited_page(PAGE_LIMIT, 1, |value| {
            value["meta"]["provider"] = serde_json::json!("different-provider");
        });
        let (url, _requests, server) =
            serve(vec![(200, page(0, PAGE_LIMIT, false)), (200, second)]);
        let client = TapeHubHttpClient::new(url, "").unwrap();

        assert!(matches!(
            client.fetch_candles(&test_request(), 40),
            Err(TapeHubError::InvalidData(message)) if message.contains("Provider/variant")
        ));
        server.join().unwrap();
    }

    #[test]
    fn invalid_utf8_response_is_invalid_data_not_request_failure() {
        use std::io::{Read, Write};

        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = [0u8; 2048];
            let _ = stream.read(&mut buffer).unwrap();
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\nConnection: close\r\n\r\n\xff")
                .unwrap();
        });
        let client = TapeHubHttpClient::new(url, "").unwrap();

        assert!(matches!(
            client.resolve_instruments("600519"),
            Err(TapeHubError::InvalidData(message)) if message.contains("UTF-8")
        ));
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
    fn client_bounds_truncates_and_redacts_api_errors() {
        let secret = "request-secret";
        let body = serde_json::json!({
            "error": {
                "code": "REMOTE_ERROR",
                "message": format!("{secret}:{}", "x".repeat(2 * 1024 * 1024)),
                "request_id": "req_test"
            }
        })
        .to_string();
        let (url, _requests, server) = serve(vec![(500, body)]);
        let client = TapeHubHttpClient::new(url, secret).unwrap();
        let error = client.fetch_candles(&test_request(), 40).unwrap_err();
        let text = error.to_string();
        assert!(text.len() <= 2048, "错误长度：{}", text.len());
        assert!(!text.contains(secret));
        assert!(text.contains("[已脱敏]"));
        assert!(text.contains("已截断"));
        server.join().unwrap();
    }

    #[test]
    fn short_api_keys_hide_secrets_while_whitespace_only_keys_preserve_errors() {
        let body = serde_json::json!({
            "error": {
                "code": "REMOTE_ERROR",
                "message": "prefixasuffix",
                "request_id": "req_test"
            }
        })
        .to_string();
        let (url, _requests, server) = serve(vec![(500, body)]);
        let client = TapeHubHttpClient::new(url, "a").unwrap();
        let error = client.fetch_candles(&test_request(), 40).unwrap_err();
        assert!(matches!(
            &error,
            TapeHubError::Api { message, .. } if message == crate::data::REDACTED_EXTERNAL_TEXT
        ));
        let text = error.to_string();
        assert!(!text.contains("prefix"));
        assert!(!text.contains("suffix"));
        server.join().unwrap();

        for secret in [" ", "\t"] {
            let body = serde_json::json!({
                "error": {
                    "code": "REMOTE_ERROR",
                    "message": "Invalid API key.",
                    "request_id": "req_test"
                }
            })
            .to_string();
            let (url, _requests, server) = serve(vec![(500, body)]);
            let client = TapeHubHttpClient::new(url, secret).unwrap();
            let error = client.fetch_candles(&test_request(), 40).unwrap_err();
            assert!(matches!(
                &error,
                TapeHubError::Api { message, .. } if message == "Invalid API key."
            ));
            server.join().unwrap();
        }
    }

    #[test]
    fn client_sanitizes_success_display_fields_with_request_key() {
        let (url, _requests, server) = serve(vec![(200, page(0, 1, false))]);
        let client = TapeHubHttpClient::new(url, "tqsdk").unwrap();
        let bars = client.fetch_candles(&test_request(), 40).unwrap();
        assert_eq!(bars.provider, crate::data::REDACTED_EXTERNAL_TEXT);
        assert_eq!(bars.variant, crate::data::REDACTED_EXTERNAL_TEXT);
        server.join().unwrap();
    }

    #[test]
    fn client_rejects_overlong_api_error_fields() {
        let body = serde_json::json!({
            "error": {
                "code": "x".repeat(MAX_API_FIELD_BYTES + 1),
                "message": "bad",
                "request_id": "req_test"
            }
        })
        .to_string();
        let (url, _requests, server) = serve(vec![(500, body)]);
        let client = TapeHubHttpClient::new(url, "").unwrap();
        assert!(matches!(
            client.fetch_candles(&test_request(), 40),
            Err(TapeHubError::InvalidData(message)) if message.contains("256")
        ));
        server.join().unwrap();
    }

    #[test]
    fn client_rejects_overlong_provider_and_variant() {
        for field in ["provider", "variant"] {
            let mut value = serde_json::from_str::<serde_json::Value>(&page(0, 1, false)).unwrap();
            value["meta"][field] = serde_json::Value::String("x".repeat(100 * 1024));
            let (url, _requests, server) = serve(vec![(200, value.to_string())]);
            let client = TapeHubHttpClient::new(url, "").unwrap();
            assert!(matches!(
                client.fetch_candles(&test_request(), 40),
                Err(TapeHubError::InvalidData(message)) if message.contains(field)
            ));
            server.join().unwrap();
        }
    }

    #[test]
    fn json_errors_omit_overlong_input_values() {
        let raw = "x".repeat(1024 * 1024);
        let mut value = serde_json::from_str::<serde_json::Value>(&page(0, 1, false)).unwrap();
        value["data"]["bars"][0]["open"] = serde_json::Value::String(raw.clone());
        let (url, _requests, server) = serve(vec![(200, value.to_string())]);
        let client = TapeHubHttpClient::new(url, "").unwrap();
        let error = client.fetch_candles(&test_request(), 40).unwrap_err();
        let text = error.to_string();
        assert!(matches!(error, TapeHubError::Json(_)));
        assert!(text.len() < 256, "错误长度：{}", text.len());
        assert!(!text.contains(&raw));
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
