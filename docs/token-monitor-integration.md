# Token Monitor 源码复用与 MyPulse 架构整合评估

> 状态：评估报告（本轮不改业务代码、不合并、不改变开发线）
> 调研对象：`/Users/cylenlc/work/token-monitor`（Javis603/token-monitor，v0.117.0，MIT）
> 对照基线：MyPulse 主工作区（crates/mypulse-{core,daemon,server,protocol,cli}）+ `feat/desktop-client` worktree（crates/mypulse-desktop，PR #10）
> 所有结论均基于实际源码阅读（文件路径与行数为调研当日快照），不基于截图或 README。

---

## 1. 结论速览

- **推荐方案 C（选择性移植）**：保留 MyPulse Rust Agent / Server / 多用户 / 事件协议架构，移植 Token Monitor 的「流向图渲染层」「拓扑图构建与动画相位算法」「transcript 去重解析」三类成熟模块；Token 采集不移植其 collector/tokscale 全量体系，而是按 MyPulse 的 Adapter + 事件协议模型新增一条 `session.usage` 数据链路。
- **不值得整体替换前端**（方案 B），更不值得整体 Fork（方案 A）。理由见 §5、§9。
- 流向图「设备→工作区→会话」→「成员→项目→工作会话」在算法层面**同构**，可直接复用其三层图构建 + 相位分配代码，改数据键与字段即可（§7）。
- Token Monitor 前端是 usage-first 单用户模型，MyPulse 事件协议目前**没有任何 token/usage 事件**（`mypulse-protocol/src/events.rs` 全文无 usage 字段），这是接入的最大缺口，也是开发线 F 的核心新增工作（§8、§11）。

---

## 2. Token Monitor 实际架构（基于源码）

### 2.1 桌面客户端框架
- **Electron 45.8.2**，单实例菜单栏应用（`build.mac.extendInfo.LSUIElement: true`），`src/electron/main.js` 9,352 行承载几乎全部窗口生命周期。
- 多窗口形态：卡片窗（cardWindow）、Dashboard 窗、托盘、notch 面板、edgeDock、floatingBubble；另有原生外挂：macOS Widget（`src/electron/macWidget/` + `native/macos/TokenMonitorWidget`，Swift）与 Windows Dock（`src/windows-dock/*.cs`，C#）。
- 自动更新 electron-updater，多平台打包脚本（`scripts/`）。

### 2.2 原生透明玻璃窗口
- 两层实现：
  1. Electron 原生 `vibrancy: 'hud', visualEffectState: 'active'`（main.js:7146、7499）；
  2. `src/electron/macLiquidGlass.js`（289 行）：经 **koffi FFI** 直接调 AppKit 私有类 `NSGlassEffectView`（`_setPath:` 任意形状、`set_subduedState:` 抑制聚焦增亮层、`setTintColor:`、玻璃层内挂 `CAGradientLayer` 相机遮罩），并对每个私有 selector 做运行时探测（`respondsToSelector`），不可用即回退。
- Windows 有独立 backdrop 进程（C# `DockBackdrop.exe`）。这是深度平台耦合代码，可移植性差。

### 2.3 前端框架与组件结构
- **无框架、无构建步骤**的原生 JS：`src/electron/renderer/` 约 80 个模块 + `styles.css` 13,624 行 + `index.html` 2,075 行。
- 模块组织为 UMD 模式（Node require 与 `window.TokenMonitorXxx` 全局双导出），主渲染入口 `app.js`，Dashboard 为独立页面（`renderer/dashboard/dashboard.js` 6,865 行、`dashboardModel.js` 4,050 行、`dashboard.css` 4,197 行）。
- 渲染进程与主进程通过 preload IPC（`statsDelivery.mts`、`sseEventReader.js`）通信；CSP 严格（`contentSecurityPolicy.js`，无内联脚本）。

### 2.4 实时流向图（Live Neural Flow / Live Flow）
三层结构，职责清晰，**是本项目最值得复用的部分**：

| 层 | 源码 | 职责 |
|---|---|---|
| 数据层 | `dashboardModel.js` `buildTopologyGraph`（2,402–2,700+）、`assignTopologyFlowPhases`（2,165）、`assignWorkspaceFlowPhases`（2,261）、`readDelegation`（2,345） | 构建三层图 `devices → hubs(workspaces) → endpoints(sessions/models)`，含 `devToHub`/`hubToEnd` 边、活跃工具色、live tok/s、容量上限（默认 32/32/40）、subagent 委派路由；相位分配：连通分量 FNV hash 错峰（sync 模式）或 workspace 稳定占位错峰（stagger 模式） |
| 布局层 | `dashboard.js` `layoutTopologyLinks`（2,743+）、`topologyLineage`（2,547）、节点卡片 DOM | SVG 静态轨道（rail 宽度编码份额）+ 三列卡片；hover 聚焦时用 `topologyLineage` 抽取祖先/后代子图 |
| 绘制层 | `topologyBeams.js`（424 行，自包含 UMD，**零依赖**）、`topologyMotion.js`（131 行，依赖 `heightMotion.js` 71 行） | Canvas 2D「波导脉冲」：三次贝塞尔弧长 LUT、CSS cubic-bezier 解析、4 层描边（halo→crest）模拟辉光、`globalCompositeOperation: lighter`、rate 驱动脉冲长度/能量、`IntersectionObserver` 停画 + 脉冲间隙 setTimeout 休眠、reduced-motion 降级；与 CSS 卡片边框扫光共享同一 document timeline（`--topo-dur` 固定 startTime 0），实现脉冲→卡片的无缝接力 |
| 扩展图表 | `activitySkyline3d.js`（1,351 行）、`home/activityHeatmap.js`、`trendTooltip.js` | 3D 天际线、热力图等，独立程度中等 |

### 2.5 Token 采集（Claude Code、Codex 等）
- 编排层 `src/shared/collector.js`（4,218 行）：客户端源注册/发现、扫描调度、自同步（Cursor/Amp/Antigravity 等专属 provider 目录 `src/shared/providers/`）。
- **核心计算外置**：实际 token 解析在 npm 包 **tokscale**（`tokscale: ^4.27.2`，以子进程 `spawnTokscaleJson` 方式调用、输出 JSON；vendored 快照 `scripts/vendor/tokscale.json`）。token-monitor 自己只做编排、缓存与展示。
- 客户端覆盖约 15 种（Claude Code、Codex、Cursor、Amp、Antigravity、Kimi、Codebuddy、OpenCode、Reasonix、Copilot exporter 等）。
- 会话级 live 活动由 `sessionActivityRegistry/Scheduler/Watch/Projection`（合计约 560 行）驱动：文件变更 → 调度扫描 → 投影出「当前活跃会话/tok/s」。

### 2.6 日志增量读取与去重
- **文件监听**：`src/shared/macFileWatcher.js`（466 行）——macOS 双源策略：每 root 一个递归 fs.watch（FSEvents，规避 4,096 路径上限）+ 活跃文件自身的 per-file watch（代理把 SQLite WAL 长时间持有、目录监听只在 close 时报告写，per-file 能立即感知）；单队列 stat 合并抖动；其他平台用 chokidar 6 / chokidar@4 fork。
- **解析去重**（`sessionDetail.js` `parseClaudeTranscriptLines`，179–227 行，注释明确两类膨胀）：
  1. **Resume replay**：resume 时原样重追加历史行（uuid 不变）→ `seenLineUuids` Set 跳过；
  2. **Content-block split**：一条 assistant 回复按 content block 拆成多行 JSONL、共用同一 `message.id` 且前几行 usage 为部分值 → 按 `message.id` 合并 usage 与工具名。
  - Codex 有独立的 `parseCodexTranscriptData`（相邻等价 prompt 合并、usage checkpoint）。
- 批量合流：`usage/watchBatch.js`（按 client 归并变更，扫描前 claim 防丢失）。

### 2.7 模型识别、价格表与成本统计
- `src/shared/pricingCatalog.js`（105 行）：三源价格目录（litellm / openrouter / models.dev），落盘 tokscale config dir `cache/`，60 分钟新鲜期，用 stat 身份（size+mtime+ctime）检测替换并失效双缓存，失败指数退避（5min→30min，±20% 抖动）。
- 自定义定价 `tokscaleCustomPricing.js`、模型别名 `modelAliases.js`。成本计算在 tokscale 内完成，token-monitor 侧主要做展示与别名映射。

### 2.8 本地存储与数据聚合
- 本地：JSON/JSONL 历史归档（`dailyHistoryArchive.js`、`fixedPeriodHistory.js`）、只读 SQLite（`sqliteReadOnly.js`）、`usage/sessionUsageArchive*` 会话归档。
- 同步服务端（可选自托管 hub）：`src/hub/server.js`（946 行，纯 Node http）+ `sqliteStore.js`（293 行）。

### 2.9 前后端通信
- **设备 ↔ hub**：`POST /api/ingest`（+`/delta`、`/compact`）、`GET /api/stats/stream`（SSE）、`GET /api/stats|devices|history|subscriptions`。SSE 扇出协议（`src/shared/hubProtocol.js`，375 行）非常精巧：
  - 全量 stats 的**内容键**（剥离 updatedAt/receivedAt 等传输再生字段后的 JSON 串）判 unchanged → 只发轻量 `freshness` 事件；
  - 支持 `delta` 事件（`hubDelta.js` statsPatch，与上一 revision 比对，且仅在 delta 字节数 < 全量帧时才发）；
  - 1 MiB 未冲刷积压预算，超出合并为 resync，防止慢订阅者无限堆积。
- **主进程 ↔ 渲染进程**：IPC 推送 + 渲染端 `sseEventReader.js` 复用同一协议读 hub SSE。
- hub 是**单用户多设备**模型（deviceId 维度），无账号/权限/成员体系。

### 2.10 许可证
- `package.json` + `LICENSE`：**MIT**。第三方依赖各自独立许可（tokscale、koffi、chokidar 等），本次评估不引入其二进制依赖，故只涉 MIT 源码合规问题。

---

## 3. MyPulse 现有架构对照

| 维度 | MyPulse（源码依据） | Token Monitor |
|---|---|---|
| 语言/形态 | Rust workspace；daemon 常驻 + server HTTP + CLI | Node/Electron 单体 |
| Agent 采集 | `mypulse-core/src/adapters/mod.rs` `AgentAdapter` trait（claude_code/codex/generic），hook 驱动、**不读 prompt 正文**（adapters/mod.rs 头注释与 privacy.rs 红线） | tokscale 子进程全量扫描 JSONL/SQLite，读 transcript 内容 |
| 事件协议 | `mypulse-protocol/src/events.rs`：`ActivityEvent`/`EventBody`（session.*、repository.*、worktree.*、git.*、device.*、test.*、summary.*）；`SessionPayload` 无 token 字段 | stats 快照 + freshness/delta（usage-first） |
| 多用户 | server `acl.rs`/`auth.rs`，成员/仓库/workspace 维度投影（`projection.rs`、`db.rs`） | 无多用户；hub 仅 deviceId |
| 实时通道 | server `stream.rs`（SSE）+ 事件队列 | hub SSE + IPC |
| 前端 | server `static/app.js`（724 行）+ `web/shared/mypulse-shared.js`（Web/桌面字节一致，PR #10） | 13.6k 行 CSS + 80 模块，无共享层需求 |
| 桌面端 | Tauri 2（`crates/mypulse-desktop`，NSVisualEffectView 玻璃、SSE 中继在 Rust 侧、令牌不进 WebView） | Electron 45 + koffi FFI 私有 API |
| 文件监听 | `mypulse-core/src/watcher.rs`：**notify crate**（Rust 后端，无 FSEvents 4,096 限制） | 自研 macFileWatcher + chokidar |
| Token/成本 | **缺失**（协议、采集、聚合、价格均无） | 完整成熟 |

**结构性差异（决定复用策略）**：Token Monitor 的数据形状是 usage-first（devices/workspaces/sessions 都从 usage 聚合出来）；MyPulse 是 activity-first（成员/项目/工作会话由事件投影，usage 是待补维度）。二者的采集编排（collector）、同步协议（hub）与 MyPulse 现有 daemon/server 职责完全重叠——**这部分复用等于重写一遍 MyPulse**；而表现层算法（拓扑图、动画、去重解析）是数据形状无关的，可以干净移植。

---

## 4. 三种整合方案对比

### 方案 A：整体 Fork Token Monitor，迁移 MyPulse 多用户能力
- **优点**：起步即获得全部成熟 UI/采集/同步；MIT 无障碍。
- **缺点**：
  1. 需要把 auth/acl/成员/仓库/worktree 事件模型塞进 9,352 行 main.js + 4,218 行 collector + 4,050 行 dashboardModel 的无框架 JS——改动面 ≈ 全库重写，且永久背上双代码库同步成本（上游 v0.117.0 迭代极快）；
  2. 丢弃 MyPulse Rust Agent 的事件协议、隐私设计（不读正文）、launchd 助手、PR #10 已验收的 Tauri 桌面端；
  3. koffi FFI 私有 API、Windows C# backdrop 等平台包袱全部继承；
  4. 多用户不是 hub 的设计目标（hub 明确是单用户多设备），权限/成员要侵入其每层。
- **结论：否决。**

### 方案 B：保留 MyPulse 后端，整体移植 Token Monitor 前端
- **优点**：视觉与交互一步到位；保留 MyPulse 后端。
- **缺点**：
  1. 前端 80 个模块紧耦合 Electron IPC（preload/statsDelivery/sseEventReader）与 tokscale 数据形状（periods/devices/fleet），迁到 Tauri + MyPulse API 需重写整个数据接入层与 IPC 层，工作量接近重写但 inheriting 13.6k 行 CSS 的维护负担；
  2. usage-first 数据模型与 activity-first 后端错位，强行适配会把 MyPulse API 拉向 tokscale 形状；
  3. 丢弃 PR #10 的共享前端模块（`mypulse-shared.js` 字节一致架构）与已通过的设计系统验收。
- **结论：否决；但 dashboard 的视觉/交互作为蓝本参考。**

### 方案 C：保留 MyPulse 架构，选择性移植成熟模块（推荐）
- **优点**：复用其最强资产（流向图渲染/动画、去重解析、定价刷新策略），不动 MyPulse 的架构骨架与已完成验收的桌面端；新增工作集中在「token 维度」一条清晰的链路上；MIT 合规简单（保留版权声明）。
- **缺点**：流向图布局层（`layoutTopologyLinks` 所在的 dashboard.js 6,865 行）只能**参考重写**，不能整文件搬；token 链路仍需自研（协议、Rust 采集、服务端聚合）。
- **结论：采纳。**

---

## 5. 模块级复用清单

图例：复用判定 ⭐ 直接复用 / 🔧 适配复用 / 📖 参考重写 / ✖ 不复用

| # | Token Monitor 源码路径 | 依赖 | MyPulse 对应 | 判定 | 适配工作 | 许可证 | 维护成本 | 安全风险 |
|---|---|---|---|---|---|---|---|---|
| 1 | `src/electron/renderer/dashboard/topologyBeams.js`（424 行，UMD） | 无 | 桌面端 `ui/js/charts.js` / Web dashboard | ⭐ | 仅改 UMD 头部命名与接入的边数据字段名；接口 `update(edges, view)` 即插即用 | MIT（保留版权声明） | 低：自包含、上游少改 | 无：纯本地绘制，无数据外发 |
| 2 | `topologyMotion.js`（131 行）+ `heightMotion.js`（71 行） | 彼此 + Web Animations API | 同上（卡片增删 glide/淡出） | ⭐ | 同上 | MIT | 低 | 无 |
| 3 | `dashboardModel.js` `buildTopologyGraph`/`assignTopologyFlowPhases`/`assignWorkspaceFlowPhases`/`readDelegation`（≈400 行核心） | 无（纯函数） | Web `web/shared/mypulse-shared.js` 或服务端投影 | 🔧 | `device:*`→`member:*`、`hub:*`→`project:*`、`endpoint:*`→`session:*`；输入从 fleet/workspaces/sessions 换成 MyPulse projection 输出；delegation 逻辑可先裁剪 | MIT | 中：随 MyPulse 数据模型演进需人工同步 | 无 |
| 4 | `sessionDetail.js` `parseClaudeTranscriptLines` + `mergeClaudeUsage`（≈80 行解析内核） | 无 | 新增 `mypulse-core` usage 采集模块（Rust 重实现） | 🔧 | 用 Rust 重写 uuid 去重 + `message.id` turn 合并；语义/测试用例直接移植（resume replay、content-block split 两类 fixture） | MIT（算法与用例） | 低：逻辑稳定（Claude Code 格式变更时需跟进） | **中：transcript 含 prompt 正文，采集层必须只提取 usage/tool 名/model，正文即时丢弃（privacy.rs 红线）** |
| 5 | `macFileWatcher.js` 双源监听策略（root 递归 + per-file 即时写） | fs.watch/FSEvents | `watcher.rs`（notify crate） | 📖 | notify 的递归 watch 已覆盖 root 场景；借鉴「活跃文件 per-file watch 提升即时性」——对当前活跃 session JSONL 追加直接 watch | 思想借鉴（MIT 代码不必搬） | 低 | 无 |
| 6 | `pricingCatalog.js` 三源刷新器（stat 身份失效检测、指数退避+抖动） | fs | 新增 server `pricing.rs` 或 vendored 静态价目 | 🔧 | 换成 Rust；可先只内置精简静态价格表（MyPulse 模型面远小于 tokscale 全目录），后续再加 litellm 目录刷新 | MIT（策略） | 低-中 | 低：价格目录来自公网，需校验来源与体积 |
| 7 | `hubProtocol.js` freshness/delta/content-key SSE 扇出 | 无 | server `stream.rs` + 事件队列 | ✖ | MyPulse 已有 SSE 投影通道；其内容键是**全量 stats 串**思路，与 MyPulse 事件流模型不同 | MIT | — | — |
| 8 | `hub/server.js` + `sqliteStore.js` | Node http/sqlite | server `routes.rs`/`db.rs` | ✖ | 职责完全被 MyPulse server 覆盖（且 MyPulse 有 auth/acl，hub 没有） | MIT | — | — |
| 9 | `collector.js`（4,218 行）+ `providers/*`（15 客户端自同步） | tokscale 子进程 | `adapters/AgentAdapter` + `watcher.rs` | ✖ | 编排模型不同（全量扫描 vs hook 事件驱动）；只按需吸收个别客户端路径知识（如 Claude Code `~/.claude/projects/**/*.jsonl` 布局） | MIT | — | — |
| 10 | `macLiquidGlass.js`（koffi FFI NSGlassEffectView） | koffi + AppKit 私有 API | Tauri NSVisualEffectView（PR #10 已实现等价 HUD 玻璃） | ✖ | 无需；私有 API 不可探测时崩溃/回退的复杂度不值得带进 Tauri | MIT | — | — |
| 11 | `main.js`（9,352 行）窗口体系、托盘、notch、edgeDock | Electron 全家桶 | `mypulse-desktop`（tray/通知/launchd 已有） | ✖ | 框架不同 | MIT | — | — |
| 12 | `styles.css`（13,624 行）设计系统 | 无 | `tokens.css`/`app.css`（已复刻核心 tokens） | 📖 | 仅按需抄个别组件样式（如卡片扫光 keyframes 与 `--topo-dur` 时钟共享写法） | MIT | 低 | 无 |
| 13 | `activitySkyline3d.js`、`activityHeatmap.js`、`trendTooltip.js` | 无/Canvas | 可选：Overview/Projects 页图表 | 📖 | 需求出现时再评估 | MIT | — | — |

---

## 6. 必须重新开发的模块（MyPulse 侧新增）

1. **事件协议扩展**：`mypulse-protocol/src/events.rs` 新增 `session.usage`（`EventBody::SessionUsage`）：`session_id`、`model`、`input/output/cache_read/cache_write tokens`、`cost`（可选，服务端算）、`workspace_id`、`repository_id`、`member`、`observed_at`；JSON Schema 同步（`schemas/`）。
2. **Rust token 采集模块**：`mypulse-core` 新增 usage provider（trait，先实现 Claude Code JSONL 增量读取；Codex 后续），由 `watcher.rs` 的文件变更驱动（活跃文件 per-file watch 借鉴 §5#5），输出 `session.usage` 事件进现有事件队列。**正文即时丢弃**。
3. **服务端聚合**：`projection.rs` 扩展 token 维度（按成员/项目/工作会话三级聚合、live tok/s 滑窗）；`db.rs` 增聚合表；`routes.rs`/`dashboard.rs` 增 `/api/usage*` 查询。
4. **价格表模块**：server 侧静态价目（内置 JSON + 可选目录刷新），模型别名映射。
5. **Live Flow 页**：Web dashboard 与桌面端各一个「成员→项目→工作会话」流向图页（复用 §5#1–3），数据来自现有 SSE。
6. **隐私边界测试**：确保 usage 事件与日志不含 prompt/tool 参数正文（现有 privacy.rs 约定扩展到新模块）。

---

## 7. 重点评估一：流向图从「设备→工作区→会话」扩展为「成员→项目→工作会话」

**结论：算法同构，可复用；工作量集中在数据映射与卡片 DOM，而非图形算法。**

- Token Monitor 的图是三层树 + 两级边（`devices→hubs→endpoints`），相位分配（连通分量 hash 错峰 / workspace 稳定占位）、容量裁剪（32/32/40）、share→rail 宽度、hover lineage 抽取都只依赖「三层 + 活跃标记 + 速率」这几个抽象字段，与具体业务语义无关。
- 映射表：

| Token Monitor | MyPulse | 说明 |
|---|---|---|
| `device`（含 liveTokPerSec、activeSessionCount、online/stale） | **成员（member）** | 聚合该成员全部会话的速率与活跃数；online/stale 用 presence 五态映射（`working>idle>unknown>stopped>offline`，与 PR #9 语义对齐） |
| `hub/workspace`（activeCount、activeToolColors） | **项目（project/repository）** | 活跃色带可映射为「会话状态」或「分支活动」配色 |
| `endpoint/session`（isActive、tokens、model） | **工作会话（work session）** | `SessionPayload` 已有 status/objective/current_step，补 usage 后即齐 |
| `devToHub.active` | 成员↔项目活跃边 | 「该成员当前在该项目有活跃会话」 |
| `hubToEnd.active` | 项目↔会话边 | 项目内活跃会话 |
| delegation/subagent 路由（`readDelegation`） | 暂缓 | MyPulse 会话暂无跨成员委派概念，首版可裁剪，保留接口 |

- 需要注意的三点：
  1. **容量与折叠**：MyPulse 成员/项目规模可能大于单用户工具场景，需要启用其 fold-card（超出 cap 计数折叠）策略，cap 值重新标定；
  2. **速率来源**：图的脉冲能量由 live tok/s 驱动，MyPulse 必须先落地 §8 的 usage 链路，否则只能退化为「活跃状态脉冲」（无速率仍可用，`waveLength/waveEnergy` 对 rate=0 有平滑退化）；
  3. **相位复用**：`assignWorkspaceFlowPhases` 的「项目获得一个稳定相位、两端共享」正是成员↔项目语义想要的，可直接沿用其 offset 分裂算法。

---

## 8. 重点评估二：Token Monitor 的 Token 采集能否接入 MyPulse 采集体系

**结论：不能整体接入，但采集语义可完整移植；正确路径是「Adapter 事件化」而非「collector 扫描化」。**

- **为什么不能整体接入**：token-monitor 的采集是「外部进程全量扫描 + 快照推送」（collector 编排 → tokscale 子进程 → stats 快照 → hub ingest/delta）。MyPulse 是「hook 事件驱动 + 增量事件队列 + 服务端投影」，无快照全量推送语义；把 collector 塞进来等于在 MyPulse 里再造一个 daemon。
- **能接入的部分与接入点**：
  1. **JSONL 增量读取 + 去重**（§5#4）：Claude Code transcript 的 uuid 去重、`message.id` turn 合并、usage 字段语义（`input_tokens/cache_creation_input_tokens/...`）→ 用 Rust 在 daemon 内实现；MyPulse 的 `notify` watcher 天然无 FSEvents 限制，活跃文件可直接 per-file watch。
  2. **事件化输出**：新增 `session.usage` 事件（§6#1）走现有事件队列 → `projection.rs` 聚合 → SSE 到 Web/桌面。与 `ActivityProvider`/`AgentAdapter` 的关系：不改现有 hook 适配器（它们不读正文），新增平行的 usage provider；两者通过 `session_id` 关联（hook 事件提供 objective/status，usage 事件提供 token 维度）。
  3. **workspace_id/repository_id 维度**：usage 事件携带会话→工作区归属（daemon 已知工作区映射），服务端按既有投影维度聚合，成员/项目页与流向图共用同一数据源。
  4. **服务端聚合与价格**：成本在服务端统一计算（价目集中一处、客户端免 vendored 目录）；价格目录刷新策略移植 `pricingCatalog.js` 的失效/退避设计。
- **明确不移植**：tokscale 二进制依赖（黑盒子、平台化打包复杂）、15 客户端全量 provider（MyPulse 场景先覆盖 Claude Code/Codex，与现有 adapter 对齐）、hub 协议。

---

## 9. 是否值得整体替换 MyPulse 前端？

**不值得。** 三个依据：
1. **沉没资产已验收**：PR #10 桌面端已完成 Token Monitor 视觉复刻（设计 tokens、玻璃窗口、五页 + onboarding）、共享模块字节一致架构与三轮视觉迭代；替换即推倒重来。
2. **数据模型错位**：Token Monitor 前端的一切（fleet/workspaces/periods）都长在 usage 快照上；MyPulse 是事件投影。整体移植的前端会反过来迫使后端造快照接口，破坏事件协议一致性。
3. **维护形态不同**：其前端无构建、80 模块紧贴 Electron IPC；移植后失去上游可同步性，只剩纯维护负担。

正确姿势是 **方案 C 的定向增强**：以 Token Monitor dashboard 为蓝本，在 MyPulse 现有前端内新增 Live Flow 页与 usage 维度（KPI 卡、成员/项目 usage 列），复用其渲染算法模块——既拿到 80% 的视觉/交互收益，又零架构成本。

---

## 10. 许可证合规方案

- token-monitor 为 **MIT**：复用/移植文件（topologyBeams.js、topologyMotion.js、heightMotion.js 及其派生）须保留原版权与许可声明；`THIRD-PARTY-NOTICES.md` 增补条目（项目名、来源 URL、许可、复用说明）。
- 仅借鉴思想未复制代码的模块（macFileWatcher 策略、pricingCatalog 策略）无须声明，但建议在代码注释中注明设计来源。
- 不引入 tokscale/koffi/chokidar 等第三方运行时依赖，故不产生新的第三方许可链。
- **隐私合规**：transcript 解析层只提取 usage 数值、model、tool 名；prompt 正文与 tool 参数即时丢弃，不落盘、不进事件、不进日志（与 privacy.rs 红线一致，需测试固化）。

---

## 11. 推荐整合架构

```
┌─ 桌面端（Tauri，线 C，不动骨架） ────────────┐
│ Live Flow 页（新增）                          │
│   topologyBeams.js ⭐ + topologyMotion.js ⭐  │
│   三层图构建 🔧（member→project→session）     │
│   数据源：daemon SSE（既有通道）              │
└──────────────┬───────────────────────────────┘
┌─ Server（线 F 新增 usage 维度）───────────────┐
│ /api/usage*（成员/项目/会话聚合）              │
│ projection.rs：session.usage 事件 → 聚合表    │
│ pricing.rs：静态价目 + 刷新策略 🔧            │
│ stream.rs SSE：不变                           │
└──────────────┬───────────────────────────────┘
┌─ Daemon/Agent（线 F 新增采集）────────────────┐
│ usage provider（Rust 新增，平行于 AgentAdapter)│
│  ← watcher.rs 文件变更（活跃 JSONL per-file） │
│  → uuid 去重 + message.id 合并（移植语义）🔧  │
│  → EventBody::SessionUsage → 事件队列         │
│  （正文即时丢弃；privacy 测试固化）           │
└───────────────────────────────────────────────┘
```

---

## 12. 对开发线 C 与 F 的具体任务调整

**线 C（桌面客户端，Tauri）——新增 3 项，既有任务不变：**
- C-1 Live Flow 页：移植 topologyBeams/topologyMotion（UMD 放 `ui/js/vendor/`，THIRD-PARTY-NOTICES 登记），卡片布局按 §7 映射重写；数据走 daemon SSE；含 reduced-motion 与窗口最小尺寸适配（沿用既有验收方式）。
- C-2 Members/Projects 页 KPI 扩展：接 `/api/usage*`，展示成员/项目 token 与成本（沿用共享模块 `mypulse-shared.js`，Web/桌面字节一致守卫测试同步扩展）。
- C-3 深浅主题下流向图配色对齐既有 tokens（图表蓝 `#73bdf5` 等）。

**线 F（Token/用量线，如尚未立项则据此立项）：**
- F-1 事件协议：`session.usage` 事件 + JSON Schema + 兼容性守卫（对齐 PR #9 的前向兼容做法：未知事件忽略、字段可选）。
- F-2 Rust 采集：Claude Code JSONL 增量读取（watcher 驱动）、uuid/message.id 去重、usage 提取；fixture 测试（resume replay、content-block split、损坏行容错）。
- F-3 Codex 采集（第二批，对齐现有 codex adapter）。
- F-4 服务端聚合与 API：projection 扩展、聚合表、`/api/usage*`、live tok/s 滑窗。
- F-5 价格表：静态价目 + 别名；成本统一服务端计算。
- F-6 隐私守卫：正文不落盘/不进事件/不进日志的自动化测试。

---

## 13. 实施顺序与验收标准

**顺序**（每步独立可验收，互不阻塞前一步的消费方）：
1. F-1 协议扩展 → 验收：Schema 校验通过；旧 server/daemon 忽略未知事件不崩溃（兼容矩阵测试）。
2. F-2 + F-6 采集与隐私 → 验收：resume-replay/content-block fixture 下 token 数与 token-monitor 对同一 transcript 的结果一致；burst 写入时 CPU 增量 < 1%；采集日志与事件中无 prompt 正文（断言测试）。
3. F-4/F-5 聚合与价格 → 验收：多成员多项目聚合正确；`/api/usage*` 分页与维度过滤可用；模型缺价时 `unpriced` 状态可见（借鉴其 accountingStatus 语义）。
4. C-2 Web/桌面 KPI → 验收：共享模块字节一致测试通过；深浅主题截图归档。
5. C-1 Live Flow → 验收：三层图（成员→项目→会话）脉冲与卡片扫光相位一致；hover lineage 正确；cap 折叠正确；30+ 节点下帧率稳定；reduced-motion 生效；`?presence=demo` 夹具可预览五态成员节点。

**总验收**：与 token-monitor 打开同一活跃 Claude Code 会话，MyPulse 流向图速率/当日累计 token 在可解释误差内一致（模型价目一致的模型），且 MyPulse 侧不产生任何正文外发。

---

## 14. 风险与边界

- **风险**：Claude Code transcript 格式演进（上游由 tokscale 跟进，MyPulse 自研后需自行跟进，纳入 F-2 维护项）；多成员大规模节点下的折叠策略需实测；价格目录公网刷新需体积与来源校验。
- **边界**：本报告不改动任何 MyPulse 业务代码；`crates/mypulse-desktop` 位于 `feat/desktop-client` worktree（PR #10 OPEN），后续实施须先完成 PR #9/#10 合并同步再动工，避免复制其实现。
