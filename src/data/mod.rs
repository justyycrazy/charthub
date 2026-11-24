//! 数据层：真实 TapeHub HTTP、本地 CSV 与测试用确定性 K 线。

pub mod csv_io;
pub mod tapehub_http;

#[cfg(test)]
pub mod test_candles;
