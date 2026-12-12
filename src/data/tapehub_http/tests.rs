//! `tapehub_http.rs` 的单元测试，按主题分文件：
//! `client`（认证、体积上限、超时、连接）、`paging`（告警与分页）、
//! `mapping`（错误封装、脱敏、品种映射、响应转换）。共用的夹具在 `common`。

mod client;
mod common;
mod mapping;
mod paging;
