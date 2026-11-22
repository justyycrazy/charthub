//! 数据层：行情 Provider 抽象、确定性 MockTapeHub、真实 HTTP 预留与本地 CSV 读写。

pub mod csv_io;
pub mod mock_tapehub;
pub mod tapehub_http;

use crate::model::market::{AssetType, Candle, InstrumentInfo, IntervalId};

/// 行情数据提供方抽象。
///
/// 当前由 `MockTapeHub` 实现；后续接入真实 TapeHub 时，
/// 实现 `tapehub_http::TapeHubHttpClient` 的同一 trait 即可替换，
/// 且所有请求必须运行在异步任务或后台线程中，不得阻塞 egui UI 线程。
pub trait MarketProvider {
    /// 提供方 ID（例如 "TapeHub"）。
    fn id(&self) -> &'static str;
    /// 界面显示名。
    fn label(&self) -> &'static str;
    /// 数据源是否可用（决定状态点的绿红）。
    fn available(&self) -> bool;
    /// 解析品种信息（含未知代码的稳定 Mock 品种）。
    fn instrument(&self, asset: AssetType, code: &str) -> InstrumentInfo;
    /// 获取 OHLCV。确定性实现：相同输入产生相同输出。
    fn candles(
        &self,
        asset: AssetType,
        code: &str,
        interval: IntervalId,
        seed: u64,
    ) -> Result<Vec<Candle>, DataError>;
}

#[derive(Debug, thiserror::Error)]
pub enum DataError {
    #[error("数据源当前不可用")]
    Unavailable,
    #[error("品种代码为空")]
    EmptyCode,
    #[error("该数据源不支持此周期")]
    UnsupportedInterval,
}
