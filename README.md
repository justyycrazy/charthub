# ChartHub

原生桌面行情图表工具 —— **Rust + eframe/egui 自绘**，无 WebView、无 HTML/CSS。图表可读取真实 **TapeHub** 行情，也可导入本地通达信与 MetaTrader 数据文件。

## 运行

```bash
cargo run          # 启动桌面应用
cargo test         # 单元测试、样本解析与内置字体覆盖测试
cargo clippy --all-targets --all-features
cargo fmt --check
cargo build --release
```

依赖版本已在 `Cargo.lock` 中锁定。真实行情默认读取 `http://127.0.0.1:8000`，可在应用「设置 → TapeHub」修改地址并测试 `/health`。设置中的「数据查询超时」支持 0～60 秒，默认 10 秒，只影响图表确认按钮发起的 bars 请求；0 秒表示不限时。「定时轮询」支持 0～300 秒，默认 60 秒，地址非空时在后台定时请求 `/health`，0 秒禁止轮询。标准码解析与单次健康检查均固定 3 秒超时，不受这两个设置影响。TapeHub 自身的启动、Provider 凭据与 adapter 配置见 TapeHub 项目文档。

`X-Api-Key` 默认为空，输入时掩码显示，失焦或点击验证时保存。只有配置非空时才能点击「验证」，验证在后台请求 `/v1/capabilities`，固定 3 秒超时。配置非空时，capabilities、标准码解析和 bars 全部分页请求均携带 `X-Api-Key`；手动测试与定时轮询使用的 `/health` 始终不携带。

状态点的黄色只用于启动、手动测试或地址变更后实际进行中的检查。地址变更会立即检查新地址，旧地址尚未返回的结果会被忽略；后台静默轮询不再切入黄色，只在结果返回后更新绿色或红色。

## TapeHub 数据接入

1. 启动 TapeHub 及所需 Provider/adapter，确认 `http://127.0.0.1:8000/health` 正常。
2. 在 ChartHub 设置中测试连接；左侧 TapeHub 行可选择 `auto` 或显式 Provider。
3. 输入品种代码，选择资产、市场段、交易所、周期和日期范围，点击「确认」。
4. 请求在后台线程执行，完成后才整体替换当前标签图表；失败保留旧图并显示错误，不会生成本地替代行情。

品种代码输入框右侧的放大镜会以后台任务调用 `/v1/instruments/resolve`，只传当前代码 `q`，不使用已有资产选择限制候选。请求期间输入框禁用，结束后恢复。结果到达后在输入框下显示候选；点击候选会取返回标准码的第三段更新代码，并在 `asset_type` 明确时完成资产类型、市场分段和交易所选择。`asset_type=null` 始终保持原值，不改写成股票；无法可靠投影时需要用户补充选择。响应中的 instrument、market、exchange、symbol 均不会被修改。查询后继续修改代码或关闭标签会使该次结果失效。

启动只创建一个空白标签，品种代码、时间周期、日期范围、资产类型、市场分段和交易所均为空。应用启动只检查本地 `/health`，不会自动请求上游行情。最后一个空白标签不可关闭；最后一个已有数据的标签可以关闭，关闭后自动创建一个空白标签。每次确认都会重新获取数据；`auto` 的实际选源由 TapeHub 路由与 capability 决定，状态栏显示响应中的实际 Provider/variant。

资产选择采用「资产类型 → 市场分段 → 交易所」三级联动。启动和新建标签时三者均未选择；股票/期货选择资产后才显示市场分段，选择分段后才显示交易所，下级不自动代选。切换资产和分段时保留品种代码，只重置下级选择。外汇/加密没有市场分段，选择资产后使用固定 `GLOBAL`。层级不完整时确认按钮禁用并显示缺失项；载入收藏会显式填好完整选择。

图表标签标题为「标准码 / 周期」。抬头大标题使用标准码，小字为「周期 | 开始日期 ~ 结束日期」。状态栏左侧在 TapeHub 数据源时显示「响应 Provider | 一级/二级资产 | 交易所 | 数据 X 行 | 首行时间 ~ 末行时间」，本地文件显示「文件名 | 数据 X 行 | 首行时间 ~ 末行时间」；右侧显示更新时间。首末时间按 UTC+8 显示，日、周、月周期使用 `YYYY-MM-DD`，分钟周期使用 `YYYY-MM-DD HH:mm`；未定义周期按原始数据是否带时间选择格式，空数据不追加时间范围。

### 界面代码与 TapeHub 标准代码

| 界面配置 | TapeHub 请求 |
| --- | --- |
| 股票 + `600519` + SSE | `stock` + `CN-SSE-600519` |
| 港股 + `700` + HKEX | `stock` + `HK-HKEX-700` |
| 期货合约 + `CU2701` + SHFE | `contract` + `CN-SHFE-CU2701` |
| 期货主连 + `AU` + SHFE | `continuous` + `CN-SHFE-AU` |
| 期货加权 + `M` + DCE | `weighted-index` + `CN-DCE-M` |
| 外汇 + `EURUSD` | `forex` + `GLOBAL-OTC-EURUSD` |
| 加密货币 + `BTCUSD` | `crypto` + `GLOBAL-CRYPTO-BTCUSD` |

代码输入框会裁剪左右空白并自动转为 ASCII 大写，只保留英文字母、数字、`.`、`-`；`/`，下划线、空白和其他字符会在键入或粘贴时移除。除此之外不做隐式转换：不自动切换资产类型，也不做证券前后缀剥离、港股补零或 `9999` 剥离。例如主连输入 `AU9999` 时，请求就是 `CN-SHFE-AU9999`；需要黄金主连应直接输入 `AU`。格式与标的是否有效由 TapeHub/Provider 校验，服务端按契约返回的大写规范码只用于展示。

TapeHub 的 Crypto 标准目前只接受 `*/USD`，不接受 `BTCUSDT`。周期映射为 `PT5M/PT15M/PT30M/PT1H/PT2H/PT4H/P1D/P1W/P1M`；具体 Provider 可能只支持其中一部分，不支持时由服务端明确报错。日期范围按 UTC+8 闭区间请求，结束日期包含全天和夜盘。

时间周期和日期范围初始均为空；切换资产会清空周期和日期，打开收藏则恢复保存的周期与起止日期。只有用户手动选择时间周期后才自动设置日期：结束日期始终为今日；5/15/30 分钟向前 1 个月，60/120/240 分钟向前 3 个月，日线向前 1 年，周线向前 5 年，月线向前 20 年。开始日期优先保留同一日，目标月份没有该日时钳制到月末，例如 `2025-12-31` 向前 1 个月为 `2025-11-30`，闰年二月按同样规则处理。

### 数据与错误语义

- 使用公共 `GET /v1/market/bars`，受控分页每页最多 5000 根，最多 8 页；`partial` 与 warning 会在图表摘要中提示。
- RFC3339 时间统一转换为 Unix 秒，界面仍按 UTC+8 显示；OHLC 缺失、非法 OHLC 关系、乱序或重复时间戳均 loud fail，不静默丢行。
- 成交量使用 `Option<f64>`：上游 `null` 保持未知，不伪造成 0。K 线只画已有成交量；点数图不依赖成交量；量数图缺成交量时明确拒绝计算。
- 当前网络接入目标为 HTTP 网关，支持可配置的 `X-Api-Key` 服务认证，但未启用 HTTPS/TLS 特性。
- 当前交付为**点击确认后刷新历史 K 线**，不把 TapeHub SSE quote 合并为实时滚动蜡烛。

## 本地数据文件

左侧「数据文件」支持：

- 通达信 TXT/XLS：GBK/GB18030、tab 分隔、前两行标题，附加指标列会被忽略；
- MetaTrader CSV：`日期,时间,开,高,低,收,量`，从文件名尾部数字推断周期。

本地文件与 TapeHub 是互斥的已应用来源。CSV 日期按 UTC+8 解释；无法识别周期时显示「未定义」。清除已导入文件会将图表分析面板恢复为初始状态，并清除旧的品种候选与查询状态；当前已显示的图表保持不变。

## 项目结构

```text
assets/fonts/            内置中文字体（Noto Sans SC 简体子集，SIL OFL 1.1）
src/
  main.rs                eframe 入口与窗口配置
  app.rs                 草稿→已应用、后台行情/CSV 任务、标签隔离、Toast
  state.rs               Tab / DraftConfig / AppliedChart / 图表视图状态
  theme.rs               调色板、字体安装、egui 样式
  model/
    market.rs            资产、市场段、交易所、周期、Candle 与代码工具
    favorite.rs          按完整 TapeHub 查询配置收藏
    settings.rs          设置持久化（JSON）
  data/
    mod.rs               数据层入口
    test_candles.rs      仅测试编译的确定性 OHLCV 夹具
    tapehub_http.rs      TapeHub capabilities/bars/resolve 客户端、认证与严格响应校验
    csv_io.rs            本地文件导入与校验
  charts/                K 线、点数列算法、自绘网格与滚动条
  ui/                    图表配置、收藏、设置、工作区与公共控件
tests/
  ui_font_coverage.rs    内置字体覆盖源码 UI 字符
```

## 核心设计

- **草稿 / 已应用严格分离**：只有确认或本地文件成功导入后才替换已应用图表。
- **请求身份隔离**：每个标签最多一个在飞行情请求，响应按 tab id 和请求序号回收；切换标签或继续编辑草稿不会错写结果，关闭标签后结果被忽略。
- **收藏身份完整**：收藏使用 `instrument + interval + date_from + date_to` 作为主键；同一标准码可保存多个周期或日期范围，Provider、资产和交易所作为完整查询配置一并恢复。
- **不阻塞 UI**：网络、文件对话框和文件 IO 都在后台线程，通过 channel 回传并主动请求 egui 重绘。
- **派生缓存**：真实 OHLCV 不做长期复用；点数列按数据身份、箱格、反转和精度缓存，数据或参数变化才重算。
- **最新端锚定**：点数图/量数图的数据、格值、转向值或精度变化后默认滚到最右端；参数不变时保留用户手动滚动位置。
- **固定格子**：点数图 / 量数图格子恒为 22 × 22 逻辑单位，超出可视区域用双向滚动。
- **框选测量**：左键拖框选，右键测量上涨/下跌；滚轮、中键、滚动条和方向键平移。

## 确定性测试夹具与字体测试

`test_candles.rs` 只在测试构建中提供确定性 OHLCV，不实现行情 Provider，不包含品种名称或注册表。TapeHub 图表标题和收藏默认显示标准 instrument，例如 `CN-SHFE-AU`，ChartHub 不内嵌“黄金主连”等中文关联。

`tests/ui_font_coverage.rs` 使用 epaint 同款解析后端（skrifa）验证 `tests/required_chars.txt` 中全部 UI 字符均有字形。修改 UI 文案后按该文件头部说明重新生成清单，再运行 `cargo test`。

## 收藏与设置

收藏只支持 TapeHub，`FavoriteStore.version` 保持为 1，开发阶段不迁移旧格式。条目保存 `instrument`、状态栏 `provider`、请求 `feed`、一级/二级资产、交易所、周期和起止日期；主键为 `instrument + interval + date_from + date_to`，同一标准码的任一时间参数不同都可分别收藏。列表大标题显示标准码，周期显示为胶囊，小标题显示「开始日期 ~ 结束日期」。打开收藏会切换到图表分析，恢复完整配置并自动查询；当前标签的旧在飞请求会被替换，成功响应后才替换主图。本地文件不支持收藏。

设置与收藏持久化到 `%APPDATA%\charthub\ChartHub\config\`（Windows）；文件损坏时回退默认并提示。健康轮询与数据查询超时分别保存为 `tapehub_health_poll_seconds` 和 `tapehub_timeout_seconds`，API Key 保存为 `tapehub_api_key`。输入框虽掩码显示，但 settings JSON 中的 Key 为本机明文存储。

## 打包优化

- 内置简体中文字体子集，避免携带完整 CJK 字体；
- eframe 使用 `glow` 后端并裁剪不需要的特性；
- Reqwest 默认不携带 TLS，当前目标为本机 HTTP 网关；
- release 使用 `lto = "fat"`、单 codegen unit、`opt-level = "z"`、`panic = "abort"` 和 strip。

## 验证边界

自动化测试全部使用本地构造响应、SDK 无关解析和仓库内样本，不访问真实上游、不读取 `.env`。真实 Provider 的权限、合约有效性和夜盘数据需要本机联调确认；多标签拖动手感、文件对话框多显示器表现及高分屏 DPI 细节仍需人工检查。
