//! TapeHub 客户端的错误类型：错误分类、超时来源与失败归类。

use std::time::Duration;

use thiserror::Error;

use super::super::sanitize_untrusted_text;
use crate::model::settings::normalize_tapehub_timeout;

/// `/health`、`/v1/capabilities` 与品种解析的固定超时秒数，不受设置影响。
pub(crate) const FIXED_TIMEOUT_SECONDS: u64 = 3;
pub(super) const CONNECT_TIMEOUT_SECONDS: u64 = 30;
pub(super) const CLIENT_FALLBACK_TIMEOUT_SECONDS: u64 = 30;

#[derive(Debug, Error)]
pub enum TapeHubError {
    #[error("构建 HTTP 客户端失败：{0}")]
    Client(String),
    #[error("请求失败：{0}")]
    Request(String),
    /// 请求超时。`seconds` 是生效的超时秒数，`origin` 说明这个时限的来源。
    /// 只带数值，不含外部文本。
    ///
    /// 字段不叫 `source`：thiserror 会把名为 `source` 的字段当作嵌套的错误来源。
    #[error("请求超时{}", timeout_detail(*seconds, *origin))]
    Timeout { seconds: u64, origin: TimeoutSource },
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
    pub(super) fn redact(mut self, api_key: &str) -> Self {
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

/// 超时时限的来源：决定提示文案是否指向「设置 → 数据查询超时」。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeoutSource {
    /// 「设置 → 数据查询超时」里由用户配置的秒数（1～60）。
    UserSetting,
    /// `/health`、`/v1/capabilities` 与品种解析的固定秒数，不受设置影响。
    Fixed,
}

impl TimeoutSource {
    fn is_user_setting(self) -> bool {
        self == Self::UserSetting
    }
}

/// 超时提示的括注：bars 超时带上配置秒数并指向设置项，固定超时只说明秒数。
fn timeout_detail(seconds: u64, origin: TimeoutSource) -> String {
    if origin.is_user_setting() {
        format!("（超过 {seconds} 秒未完成），可在「设置 → 数据查询超时」中调整")
    } else {
        format!("（超过 {seconds} 秒未完成）")
    }
}

/// 请求的超时来源：固定秒数的检查类请求，或 bars 请求的用户配置值（1～60 秒）。
#[derive(Clone, Copy)]
pub(super) struct RequestTimeout {
    pub(super) seconds: u64,
    pub(super) source: TimeoutSource,
}

impl RequestTimeout {
    pub(super) const FIXED: Self = Self {
        seconds: FIXED_TIMEOUT_SECONDS,
        source: TimeoutSource::Fixed,
    };

    pub(super) fn bars(seconds: u64) -> Self {
        Self {
            seconds: normalize_tapehub_timeout(seconds),
            source: TimeoutSource::UserSetting,
        }
    }

    pub(super) fn duration(self) -> Duration {
        Duration::from_secs(self.seconds)
    }

    fn timeout_error(self) -> TapeHubError {
        TapeHubError::Timeout {
            seconds: self.seconds,
            origin: self.source,
        }
    }
}

/// 发送阶段失败：超时单独归类，界面据此区分「这一次慢」与「连不上」。
pub(super) fn send_error(error: reqwest::Error, timeout: RequestTimeout) -> TapeHubError {
    if error.is_timeout() {
        timeout.timeout_error()
    } else {
        TapeHubError::Request(error.to_string())
    }
}

/// 响应体读取失败。总超时在读取阶段触发时，reqwest 把自己的 `reqwest::Error` 包进
/// `io::Error`（内部仍带超时来源），这里还原后同样按超时归类。
pub(super) fn read_error(error: std::io::Error, timeout: RequestTimeout) -> TapeHubError {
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
