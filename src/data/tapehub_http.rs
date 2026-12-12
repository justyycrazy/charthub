//! TapeHub 公共 HTTP API 客户端。所有阻塞方法都必须从后台线程调用。
//! 客户端禁止自动重定向，避免认证头被转发到其他源；单个响应限制为 32 MiB。
//! 客户端始终直连，不使用环境变量或系统设置里的代理。
//! 错误类型在 [`error`]，请求 / 响应的线格式在 [`types`]。

mod error;
mod types;

use std::io::Read;
use std::time::Duration;

use serde::de::DeserializeOwned;
use time::format_description::well_known::Rfc3339;
use time::macros::{date, time};
use time::{Date, OffsetDateTime, Time};

// 对外接口的路径保持 `crate::data::tapehub_http::X` 不变。
pub use error::TapeHubError;
pub use types::{BarsRequest, InstrumentCandidate, TapeHubBars};
// 以下只在测试里被外部或本模块的测试子模块直接使用。
#[cfg(test)]
pub(crate) use error::{FIXED_TIMEOUT_SECONDS, TimeoutSource};
#[cfg(test)]
use types::TapeHubBar;

use super::{sanitize_untrusted_text, truncate_utf8, truncate_utf8_with_note};
use crate::model::market::{AssetType, Exchange, IntervalId, MarketSegment};
use crate::model::timestamp::UTC8;
use error::{
    CLIENT_FALLBACK_TIMEOUT_SECONDS, CONNECT_TIMEOUT_SECONDS, RequestTimeout, read_error,
    send_error,
};
use types::{BarsEnvelope, ErrorEnvelope, PAGE_LIMIT, ResolveEnvelope, convert_bars};

/// 日期区间的结束时刻：结束日期的最后一纳秒。
const END_OF_DAY: Time = time!(23:59:59.999999999);
/// 未指定开始日期时的起点。
const EPOCH_DATE: Date = date!(1970 - 01 - 01);

const MAX_PAGES: usize = 8;
const MAX_RESPONSE_BYTES: u64 = 32 * 1024 * 1024;
const MAX_INSTRUMENT_CANDIDATES: usize = 200;
const MAX_INSTRUMENT_FIELD_BYTES: usize = 256;
const MAX_API_FIELD_BYTES: usize = 256;
pub(super) const MAX_API_ERROR_MESSAGE_BYTES: usize = 1024;
const MAX_WARNINGS: usize = 256;
const MAX_WARNING_TEXT_BYTES: usize = 64 * 1024;
const WARNING_OMISSION_SUFFIX: &str = "；部分 warning 已省略";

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

/// 解析过程中累积的告警：去重、限量，并记录是否有告警被丢弃。
#[derive(Debug, Default)]
struct ResponseWarnings {
    items: Vec<String>,
    omitted: bool,
}

impl ResponseWarnings {
    /// 加入一条告警：重复的丢弃；超过条数上限的丢弃并标记省略。
    fn push(&mut self, warning: String, seen: &mut std::collections::HashSet<String>) {
        if seen.contains(&warning) {
            return;
        }
        if self.items.len() >= MAX_WARNINGS {
            self.omitted = true;
            return;
        }
        seen.insert(warning.clone());
        self.items.push(warning);
    }

    /// 截断到告警文本的总字节上限；有告警被截断或丢弃时在末尾标注省略。
    fn into_bounded_text(mut self) -> Vec<String> {
        let mut bounded: Vec<String> = Vec::new();
        let mut used = 0usize;
        for warning in self.items.into_iter().take(MAX_WARNINGS) {
            let separator = if bounded.is_empty() { 0 } else { "；".len() };
            let Some(remaining) = MAX_WARNING_TEXT_BYTES
                .checked_sub(used + separator + WARNING_OMISSION_SUFFIX.len())
            else {
                self.omitted = true;
                break;
            };
            if remaining == 0 {
                self.omitted = true;
                break;
            }
            let text = truncate_utf8(&warning, remaining);
            let truncated = text.len() < warning.len();
            if text.is_empty() && !warning.is_empty() {
                self.omitted = true;
                break;
            }
            used += separator + text.len();
            bounded.push(text);
            if truncated {
                self.omitted = true;
                break;
            }
        }
        if self.omitted {
            if let Some(last) = bounded.last_mut() {
                last.push_str(WARNING_OMISSION_SUFFIX);
            } else {
                bounded.push(WARNING_OMISSION_SUFFIX.trim_start_matches('；').to_owned());
            }
        }
        bounded
    }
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
            // 反序列化阶段就限条数：超出的只记「有省略」，不保留内容。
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

pub struct TapeHubHttpClient {
    client: reqwest::blocking::Client,
    base_url: String,
    api_key: Option<String>,
}

impl TapeHubHttpClient {
    pub fn new(base_url: impl Into<String>, api_key: &str) -> Result<Self, TapeHubError> {
        let client = reqwest::blocking::Client::builder()
            .user_agent("ChartHub/0.1")
            // 始终直连：环境变量（HTTP_PROXY 等）和系统代理设置都不参与。
            .no_proxy()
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
        let mut warnings = ResponseWarnings::default();
        let mut warning_seen = std::collections::HashSet::new();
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
            parse_rfc3339(&meta.received_at).ok_or_else(|| {
                TapeHubError::InvalidData("meta.received_at 不是 RFC3339 时间".to_owned())
            })?;
            received_at = meta.received_at;
            if meta.count != data.bars.len() {
                return Err(TapeHubError::InvalidData(
                    "meta.count 与实际 K 线数量不一致".to_owned(),
                ));
            }
            partial |= meta.partial;
            warnings.omitted |= envelope.warnings.omitted;
            for warning in envelope.warnings.items {
                let warning = self.sanitize_text(&warning);
                if warning.len() > MAX_WARNING_TEXT_BYTES {
                    warnings.omitted = true;
                }
                let warning = truncate_utf8(&warning, MAX_WARNING_TEXT_BYTES);
                warnings.push(warning, &mut warning_seen);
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
            warnings.push(
                format!("已达到客户端 {} 页分页保护上限", MAX_PAGES),
                &mut warning_seen,
            );
        }
        let warnings = warnings.into_bounded_text();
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
    date_range: (Option<Date>, Option<Date>),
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

/// 解析服务端给出的 RFC3339 时间（`meta.received_at`、K 线 `timestamp`）。
/// `time` 不限制日期与时间之间的分隔符，这里按 RFC 3339 收紧为 `T`、`t` 或空格；
/// 解析不了时返回 `None`。
pub fn parse_rfc3339(text: &str) -> Option<OffsetDateTime> {
    // RFC3339 的日期 `YYYY-MM-DD` 固定 10 个字节，第 11 个就是分隔符。
    if !matches!(text.as_bytes().get(10), Some(b'T' | b't' | b' ')) {
        return None;
    }
    OffsetDateTime::parse(text, &Rfc3339).ok()
}

/// 把请求区间的两个端点写成 RFC3339：开始日期的 00:00:00 到结束日期的最后一纳秒，
/// 均为 UTC+8；未指定结束日期时取当前时刻。
fn tapehub_date_range(
    from: Option<Date>,
    to: Option<Date>,
) -> Result<(String, String), TapeHubError> {
    let in_utc8 = |date: Date, time: Time| OffsetDateTime::new_in_offset(date, time, UTC8);
    let start = in_utc8(from.unwrap_or(EPOCH_DATE), Time::MIDNIGHT);
    let end = match to {
        Some(date) => in_utc8(date, END_OF_DAY),
        None => OffsetDateTime::now_utc().to_offset(UTC8),
    };
    if start >= end {
        return Err(TapeHubError::InvalidDateRange);
    }
    let to_text = |instant: OffsetDateTime| {
        instant
            .format(&Rfc3339)
            .map_err(|_| TapeHubError::InvalidDateRange)
    };
    Ok((to_text(start)?, to_text(end)?))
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

#[cfg(test)]
mod tests;
