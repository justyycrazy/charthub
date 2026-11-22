//! 真实 TapeHub HTTP 接入层（预留）。
//!
//! 当前版本**不会**在默认运行路径中调用本模块 —— 所有图表数据均来自
//! `MockTapeHub`。此文件仅保留 Reqwest 客户端封装与请求/响应模型，
//! 用于后续真实接入：
//!
//! 1. 请求必须运行在异步任务或后台线程中（例如 `std::thread::spawn`
//!    内部驱动一个小的异步执行器，或应用级 tokio runtime），
//!    绝不能在 egui UI 线程上 `.await`；
//! 2. 拿到结果后通过 channel 送回 UI 线程，由下一帧渲染消费；
//! 3. 实现与 `MockTapeHub` 相同的 `MarketProvider` trait，即可整体替换数据源；
//! 4. 当前未启用 TLS（控制打包体积）。接入真实 https 接口时，在 Cargo.toml
//!    的 reqwest 特性中追加 `"native-tls"`（Windows schannel）或 `"rustls-tls"`。
//!
//! 默认运行路径不会发出任何网络请求。

#![allow(dead_code)]

use std::time::Duration;

use serde::Deserialize;
use thiserror::Error;

use crate::model::market::Candle;

/// 预留层错误类型（替代 anyhow，避免仅为预留层引入额外依赖）。
#[derive(Debug, Error)]
pub enum TapeHubError {
    #[error("构建 HTTP 客户端失败：{0}")]
    Client(String),
    #[error("请求失败：{0}")]
    Request(String),
    #[error("响应状态异常：{0}")]
    Status(reqwest::StatusCode),
    #[error("响应体不是合法 JSON：{0}")]
    Json(String),
}

/// TapeHub HTTP 客户端封装。
pub struct TapeHubHttpClient {
    client: reqwest::Client,
    base_url: String,
}

impl TapeHubHttpClient {
    pub fn new(base_url: impl Into<String>) -> Result<Self, TapeHubError> {
        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(10))
            .user_agent("ChartHub/0.1")
            .build()
            .map_err(|e| TapeHubError::Client(e.to_string()))?;
        Ok(Self {
            client,
            base_url: base_url.into(),
        })
    }

    /// 拉取 OHLCV。
    ///
    /// # 重要
    /// 必须在异步任务或后台线程中调用，不能阻塞 egui UI 线程。
    pub async fn fetch_candles(
        &self,
        instrument: &str,
        interval: &str,
    ) -> Result<Vec<Candle>, TapeHubError> {
        let url = format!(
            "{}/api/v1/candles?instrument={instrument}&interval={interval}",
            self.base_url
        );
        let resp = self
            .client
            .get(&url)
            .header("accept", "application/json")
            .send()
            .await
            .map_err(|e| TapeHubError::Request(e.to_string()))?
            .error_for_status()
            .map_err(|e| TapeHubError::Status(e.status().unwrap_or_default()))?;
        let payload: TapeHubCandlesResponse = resp
            .json()
            .await
            .map_err(|e| TapeHubError::Json(e.to_string()))?;
        Ok(payload.into_candles())
    }

    /// 健康检查。同样只能在后台任务中调用。
    pub async fn ping(&self) -> Result<bool, TapeHubError> {
        let url = format!("{}/health", self.base_url);
        let resp = self
            .client
            .get(&url)
            .send()
            .await
            .map_err(|e| TapeHubError::Request(e.to_string()))?;
        Ok(resp.status().is_success())
    }
}

#[derive(Debug, Deserialize)]
struct TapeHubCandlesResponse {
    #[serde(default)]
    data: Vec<TapeHubCandle>,
}

impl TapeHubCandlesResponse {
    fn into_candles(self) -> Vec<Candle> {
        self.data
            .into_iter()
            .filter_map(|c| {
                let candle = Candle {
                    time: c.time,
                    open: c.open,
                    high: c.high,
                    low: c.low,
                    close: c.close,
                    volume: c.volume,
                };
                if candle.is_valid() {
                    Some(candle)
                } else {
                    None
                }
            })
            .collect()
    }
}

#[derive(Debug, Deserialize)]
struct TapeHubCandle {
    time: i64,
    open: f64,
    high: f64,
    low: f64,
    close: f64,
    volume: f64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_conversion_validates_rows() {
        let resp = TapeHubCandlesResponse {
            data: vec![
                TapeHubCandle {
                    time: 1,
                    open: 10.0,
                    high: 11.0,
                    low: 9.5,
                    close: 10.5,
                    volume: 100.0,
                },
                // 非法行：high < close，应被过滤。
                TapeHubCandle {
                    time: 2,
                    open: 10.0,
                    high: 9.0,
                    low: 9.0,
                    close: 10.5,
                    volume: 100.0,
                },
            ],
        };
        let candles = resp.into_candles();
        assert_eq!(candles.len(), 1);
        assert_eq!(candles[0].time, 1);
    }
}
