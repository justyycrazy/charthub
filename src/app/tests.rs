//! `app.rs` 的单元测试，按主题分文件：`sources`（数据源与结果归属、数据预算）、
//! `scheduling`（网络队列、标签页、收藏恢复）、`ui`（界面交互、提示、设置）、
//! `persistence`（配置文件备份与恢复）、`pf_cache`（点数列缓存）、`status`（品种候选、
//! 状态点、健康探测）。共用的夹具在 `common`。

mod common;
mod persistence;
mod pf_cache;
mod scheduling;
mod sources;
mod status;
mod ui;
