# ChartHub

原生桌面行情图表工具 —— **Rust + eframe/egui 自绘**，无 WebView、无 HTML/CSS。
当前版本行情数据全部来自**确定性 Mock 数据源（MockTapeHub）**，并在界面上明确标注“模拟数据”。

![tech](https://img.shields.io/badge/Rust-1.85+-orange) ![egui](https://img.shields.io/badge/egui-0.37-blue) ![reqwest](https://img.shields.io/badge/reqwest-预留-lightgrey)

## 运行

```bash
cargo run          # 启动桌面应用
cargo test         # 70 个单元测试 + 2 个内置字体覆盖测试
cargo clippy --all-targets --all-features
cargo fmt --check
cargo build --release   # 体积优化后的发布产物（约 12.9MB）
```

依赖版本已在 `Cargo.lock` 中锁定。

## 项目结构

```text
Cargo.toml
assets/fonts/            内置中文字体（Noto Sans SC 简体子集，SIL OFL 1.1）
  NotoSansSC-Regular.otf
  LICENSE-NotoSansCJK.txt
src/
  main.rs                eframe 入口与窗口配置
  app.rs                 应用编排：草稿→已应用流转、缓存、后台任务、Toast
  state.rs               Tab / DraftConfig / AppliedChart / 图表视图状态 / 缓存键
  theme.rs               调色板、字体安装、egui 样式
  model/
    market.rs            ChartType / AssetType / IntervalId / Candle / 代码规范化
    favorite.rs          FavoriteChart（source+instrument_id 唯一，按品种收藏）
    settings.rs          设置持久化（JSON）
  data/
    mod.rs               MarketProvider trait 抽象
    mock_tapehub.rs      确定性 Mock 行情（150 根 OHLCV，SplitMix64 + FNV-1a）
    tapehub_http.rs      Reqwest 预留层（当前不在默认路径调用）
    csv_io.rs            CSV 导入与校验
  charts/
    point_figure.rs      点数列算法 + 框选测量（measure 移植）+ 固定格子（22×22）绘制
    candle.rs            K 线自绘（成交量 / 十字光标）
    grid_chart.rs        图表共用绘制辅助（含可交互自绘滚动条）
  ui/
    navigation.rs        68px 导航栏（图表 / 收藏 / 设置）
    chart_config.rs      图表分析面板（品种代码置顶+类型自动推断、周期两行、数据源、确认绘图）
    favorites.rs         收藏夹（按品种收藏，统一列表 + 搜索）
    settings_dialog.rs   模态设置窗口
    workspace.rs         标签栏（标题+关闭一体）/ 品种摘要 / 模式行（左中右图表类型切换 + 格值转向值 + 十字）/ 绘图区 / 状态栏
    widgets.rs           自绘图标、按钮、状态点、Toast
```

## 核心设计

- **egui 0.37 + glow 后端**：eframe 0.37 默认启用 wgpu，但 wgpu-hal 30.x 与当前 `windows` crate 依赖树存在上游编译冲突，且本应用为纯 2D 自绘图表——故显式选择更轻的 `glow`（OpenGL）后端（`default-features = false, features = [..., "glow", ...]`）。
- **草稿 / 已应用严格分离**：`DraftConfig` 与 `AppliedChart` 不混用；只有点击“确认并绘图”才整体替换。
- **数据缓存**：Mock OHLCV 按（品种, 周期, seed）缓存；点数列按（数据身份, 箱格, 反转, 精度）缓存；只在数据或参数变化时重算。
- **固定格子**：点数图 / 量数图格子恒为 22 × 22 逻辑单位，超出可视区域用双向滚动（可拖动 / 点击跳转的自绘滚动条），不随窗口缩放；只绘制可见行列；网格为固有呈现（常开）。
- **框选测量（原应用交互模型）**：左键拖 = 框选计数区，右键菜单「测量上涨 / 测量下跌 / 清除测量」（范本 `wyckoff_chart.measure` 移植，列跨距 × 转向值投射，上涨采用修复版镜像扫描出双目标位，Esc 亦可清除）；平移 = 滚轮 / 中键拖 / 滚动条 / 方向键。
- **Reqwest 预留**：`src/data/tapehub_http.rs` 保留 `TapeHubHttpClient`（async + `MarketProvider` 抽象）。默认运行路径**不发出任何网络请求**；未来接入时在后台线程 / 异步任务中调用并通过 channel 回传结果。

## 打包体积优化（23.4MB → 12.9MB，-45%）

| 手段 | 说明 |
|---|---|
| 中文字体子集化 | 完整 Noto Sans CJK SC（16.4MB）→ 官方简体中文 SubsetOTF（8.3MB）；`tests/ui_font_coverage.rs` 用 epaint 同款解析后端（skrifa）验证源码中全部 727 个 UI 字符（611 汉字）均有字形 |
| eframe 特性裁剪 | 关闭 `links`（无超链接）、`wayland`/`x11`（Windows 目标）、`web_screen_reader`、`system_fonts`（自带字体）；保留 `accesskit`（无障碍）、`clipboard`（文本框复制粘贴）、`default_fonts`（Hack 等宽字体，价格/数字必需） |
| reqwest 去 TLS | `default-features = false, features = ["json"]`：预留层不引入 native-tls/hyper-tls；接入真实 https 时在特性中追加 `"native-tls"` 或 `"rustls-tls"` |
| chrono 去 clock | “当前时间”改用 `std::time::SystemTime`，chrono 仅保留解析/格式化（去掉 iana-time-zone 等） |
| 移除 anyhow | 预留层改用 thiserror 定义 `TapeHubError`，不为未运行代码引入额外依赖 |
| release profile | `lto = "fat"` + `codegen-units = 1` + `opt-level = "z"` + `panic = "abort"` + `strip = "symbols"`（Cargo.toml 有注释说明性能取舍与回退方式） |

依赖树从 482 包减至 414 包。代价与权衡：
- 生僻字（超出简体子集字符集，例如部分古籍字或 CSV 中的罕用汉字）可能缺字形显示为方框——UI 文案全部在内置子集覆盖范围内；
- `opt-level = "z"` 相比 `"3"` 渲染性能略低，图表重绘为简单 2D 图元，实测无感知差异；
- `panic = "abort"` 仅影响 release；cargo 对 test profile 自动强制 unwind，测试不受影响。

## Mock 数据说明

| 内容 | 说明 |
|---|---|
| OHLCV | `MockTapeHub::generate_candles`，150 根，种子 = FNV1a(代码\|周期\|seed)，SplitMix64 驱动 |
| 时间轴 | 固定基准 2024-06-03 00:00 UTC，按周期步进；显示统一转 UTC+8 |
| 品种 | 内置 12 个（贵州茅台 600519.SH、比特币 BTCUSDT、黄金主力 AU9999 等）；未知代码按哈希生成稳定 Mock 品种 |
| 状态测试 | 设置 → 其他 → “测试：模拟 TapeHub 不可用”，可验证红色状态点与确认报错 |

设置与收藏持久化到 `%APPDATA%\charthub\ChartHub\config\`（Windows）；文件损坏时回退默认并提示。

## 已验证 / 未验证

**已验证（构建与测试）**：`cargo fmt --check`、`cargo clippy --all-targets --all-features`（0 告警）、`cargo test`（56 单元测试 + 2 字体覆盖测试通过）、`cargo run`（Windows 10 冒烟启动，运行期间无 panic）、release 产物冒烟运行正常。

**已实现但未做自动化验证（需人工确认）**：多标签拖动体验、文件对话框在多显示器下的表现、高分屏 DPI 细节、模态窗口的焦点归还视觉反馈。

**简化与假设**：
- 模态遮罩为半透明变暗，未做背景模糊（egui 无内置模糊）；
- CSV 本地时间按 UTC+8 解释；CSV 来源周期未知，显示/导出为 `auto`；
- 中文字体使用简体子集：UI 全部文案已验证覆盖，但 CSV 等外部数据中的生僻字可能缺字形；
- 导航“设置”按钮的焦点归还使用 egui 内存焦点系统 + 自绘焦点环；
- 外汇/加密货币代码移除斜杠，其余类型仅去空白并大写。
