# Live Activity 实时流向图 — Token Monitor 深度复用与视觉重构报告

> 共享组件：`shared/live-flow/flow-graph.js` + `shared/live-flow/flow-graph.css`
> 同步脚本：`scripts/sync_live_flow.py`（`--check` 校验两端一致）
> 单一源码同时驱动 Web Dashboard（`static/js/flow-graph.js`）与 Tauri 桌面端（`ui/js/flow-graph.js`）。

## 1. Token Monitor 源码复用清单（实际阅读源码，非截图模仿）

源码路径：`/Users/cylenlc/work/token-monitor/src/electron/renderer/dashboard/`（MIT，`35caa4f1`）。

| 模块 / 函数 | 源码位置 | 复用方式 | 在共享组件中的落地 |
|---|---|---|---|
| `buildTopologyGraph` 容量裁剪 `maxDevices/maxHubs/maxEndpoints` | `dashboardModel.js`（~2402 行，`clampCap`） | 🔧 参数与策略移植 | 按可视高度计算列容量 `cap`（`fit-to-height`），超出折叠为 `+N` 卡；活跃会话优先保留 |
| `assignTopologyFlowPhases` 相位/时钟思想 | `dashboardModel.js`（2165 行起） | 📖 思想采用 | 本版默认 `sync` 模式（Token Monitor 默认 `flowMode: 'sync'`），同一路径共享时钟；如需 stagger 可扩展 |
| `assignWorkspaceFlowPhases` 间隙二分相位 | `dashboardModel.js`（2261 行起） | 📖 参考未启用 | 默认 `sync` 模式下不需要成员错峰，避免脉冲杂乱；保留接口扩展说明 |
| `layoutTopologyLinks` 三次贝塞尔 `dx = Math.max(24, (p2.x - p1.x) * 0.48)` | `dashboard.js`（2743 行起） | ⭐ 公式原样移植 | `pathD()` 采用完全相同的 `0.48` 控制点系数与 `24` 最小 dx，与 `buildPathLut` 的曲线重合 |
| `topologyBeams.js` `buildPathLut` / `update` | `topologyBeams.js`（142、200 行起，原文件 vendored 未改） | ⭐ 原样复用 | vendored 波导脉冲 canvas 渲染器，完整承载脉冲绘制与 rAF 时钟 |
| `layoutTopologyBeams` `edgeAlpha` 回调 + `TOPOLOGY_HOP_DELAY` | `dashboard.js`（2848 行起，`{1:0.16, 2:0.62, 3:1.08}`） | ⭐ 参数移植 | 三层跳数延迟映射为 `owns:0.16 / workspace:0.62 / runs:1.08`；`edgeAlpha` 使聚焦时非相关脉冲直接隐藏（返回 0） |
| `topologyLineage` / `applyTopologyFocus` | `dashboard.js`（2547–2627 行） | 🔧 归属模型扩展移植 | 沿用「Set 集合标记 related → 只改 data 属性与 CSS 过渡」的架构；扩展 `deviceIds` 思路为「成员归属精确过滤」防止共享项目串线 |
| `topology-port` 端口元素与 `[data-port]` 锚点 | `dashboard.js`（2756 行）、`dashboard.css`（1804 行） | 🔧 锚点方式移植 | 从真实卡片 DOM `getBoundingClientRect()` 计算左右边缘中点锚点（圆点中心=曲线端点），多线扇出错位 |
| `captureListSnapshot` / `animateListSnapshot` FLIP | `dashboard.js`（1295–1365 行） | ⭐ 算法移植 | 按节点 id 记录 `top/left` 快照，位移 `dy/dx` 采用 300ms `cubic-bezier(0.22, 1, 0.36, 1)`，新卡 160ms 淡入（按列交错） |
| `topologyMotion.js` 移除卡片淡出（`LEAVE`） | `topologyMotion.js`（90ms ease-out + `is-leaving` 绝对定位快照） | 🔧 精简移植 | 删除的卡片生成绝对定位残影 `fg-leaving` 110ms 淡出，不占布局、不影响连线 |
| `.topo-node` 玻璃卡片参数 | `dashboard.css`（1208–1386、1584 行） | ⭐ 参数复用 | 极淡背景 `rgba(overlay,0.04~0.024)`、1px 淡边框 `rgba(line,0.07)`、圆角 10px、padding `7px 11px 6px`、gap `3px` |
| `.topo-port` 端口圆点 | `dashboard.css`（1804–1824 行） | 🔧 参数复用 | 直径 5.5px（`r=2.75`），贴合卡片左右边缘，颜色取所属成员色，聚焦放大 `scale(1.35)` |
| `.dash-tooltip` / `.tt-flow` 毛玻璃浮窗 | `dashboard.css`（157–170、3375–3435 行） | ⭐ 参数复用 | `backdrop-filter: blur(28px) saturate(125%)`、圆角 13px、padding `11px 13px`、阴影 `0 14px 34px rgba(0,0,0,.28)`、150ms 淡入 |
| 工具图标 `claude.png` / `codex.png` | `.github/assets/tools-icon/`（Token Monitor 官方资源） | ⭐ 原资源缩放内嵌 | 缩至 36px 转 data URI 内嵌，Claude Code 用橙色 Claude 标识，Codex 用 Codex 标识，未知用通用终端 `>_` 图标 |

**未移植**：Electron 窗口/采集体系、`collector`/`hub`/`styles.css` 全量文件、token 定价模块（属开发线 F，当前 `node.usage` 为空时指标区块不渲染）。

## 2. 设计参数汇总

### 2.1 布局与几何
- 四层固定拓扑：成员 → 设备 → 项目 → 工作会话；分支/worktree 仅作卡片副标题/属性，不增加层级。
- 各列独立纵向居中：`.fg-col { display:flex; flex-direction:column; justify-content:center }`，列头与卡片列表包在同一个 `.fg-col-block`（`margin: auto 0`）中，因此**列头紧贴本列节点组正上方**，整体在绘图区垂直居中。
- 删除全部列背景、列分隔线、列分隔容器样式；卡片直接悬浮于统一的半透明玻璃绘图区 `.fg-scroll`（`background: rgba(overlay,0.016)`，边框 `rgba(line,0.07)`）。
- Grid 列宽：`minmax(0, 1fr) / 1fr / 1.02fr / 1.12fr`；列间距 `clamp(54px, 5.6vw, 90px)`，为贝塞尔曲线留出弧度空间；卡片垂直间距 `8px`。
- 列高撑满可视区（`gridEl.style.minHeight = scrollEl.clientHeight`）保证纵向居中以可视绘图区为基准；内容超出后容器 `overflow-y: auto` 内部滚动。

### 2.2 稳定排序（减少交叉 + 零跳动）
- 设备列：按所属成员在成员列中的位置分组（`owns` 边不交叉），组内按名称稳定排序。
- 项目列：按连接它的成员列序号重心（barycenter）排序；与上次顺序做**稳定插入**（已存在节点相对顺序不变，新节点插入到目标重心附近）。
- 会话列：**活跃会话优先**，再按「项目列位置 → 所属成员列位置 → 设备位置」排序；同样走稳定插入。SSE 仅状态变化（如上线/离线）时不改变任何节点顺序（零跳动）；集合增减时才插入/移除并以 FLIP 平滑过渡。

### 2.3 成员颜色体系（身份与在线状态分离）
- 调色板（用户指定低饱和 6 色）：`#20B69E` 青绿、`#489FB5` 湖蓝、`#CC9276` 暖橙、`#9382C8` 柔紫、`#7298C6` 雾蓝、`#91A77C` 橄榄绿。
- 分配函数：`memberColor(member_id) = PALETTE[fnv1a32(member_id) % 6]` —— 纯函数，跨刷新、跨设备、跨项目严格一致（已实测 `#489FB5` 等颜色在多次刷新后不变）。
- 归属继承规则：
  - `owns` 边色 = 所属成员色；
  - `workspace` 边色 = 设备所属成员色（`deviceMember` 索引）；
  - `runs` 边色 = **该会话所属成员** `session.detail.member_id` 的颜色（不是共享项目的颜色！），因此共享项目两侧分别汇入/引出不同成员色线条，真实归属一目了然；
  - 离线成员仅降低卡片整体不透明度（0.66）与状态文字颜色，**`--node-color` 与 `--node-rgb` 完全不变**（已断言验证）。

### 2.4 连线与端点
- 三次贝塞尔 `C (x1+dx,y1) (x2-dx,y2)`，`dx = max(24, (x2-x1)*0.48)`；宽度 `1.3px`。
- 默认透明度：非活跃 `0.30`、活跃 `0.42`（用户建议区间 30–45%）；聚合折叠线 `0.20`。
- 端点圆点：SVG `<circle r="2.75">`（直径 5.5px），颜色=路径成员色，圆心精确落在卡片左右边缘锚点。
- 多线扇出防重叠：每个节点的入/出边分别按对端 `y` 坐标排序，在 `[max(0, -(h-14)/2), +(h-14)/2]` 区间内均匀分配端口 y 偏移（`step ≤ 8px`），共享项目的多条入/出边各占不同端口位置。

### 2.5 Lineage 悬停聚焦（成员精确归属，杜绝共享项目误亮）
| 悬停目标 | 高亮节点 | 关键约束 |
|---|---|---|
| 成员 | 该成员 + 其设备 + 关联项目 + **仅属于该成员的会话**（`memberSessions` / `member_id`） | **共享项目不会带出其他成员的会话**（已脚本断言：所有点亮会话的 `member_id` 均等于被悬停成员） |
| 设备 | 该设备 + 所属成员 + 设备关联项目 + **仅归属于该设备的会话**（`sessionDevice` 精确匹配） | 不亮同项目下其他设备的会话 |
| 项目（共享） | 该项目 + 所有真实关联设备与成员 + 项目的所有关联会话 | 用户指定：展示全部真实关联成员与会话（折叠状态下列级成员折叠卡也会点亮提示内含相关成员） |
| 会话 | 该会话 + 其项目 + **它自己的设备**（`sessionDevice` / `workspace_id` 精确匹配）+ 其所属成员 | 只亮 1 个成员，不误亮同项目其他成员的设备 |
| 折叠卡 / 连线 | 折叠卡关联的隐藏节点归属路径 / 连线所属成员路径 | 折叠卡内只要含任一相关隐藏节点即点亮 |

- 视觉与过渡：全部用 CSS transition `200ms ease`（节点 opacity/border/box-shadow、连线 stroke-opacity/stroke-width、圆点 transform），悬停不修改任何布局属性（零跳动）。
- 聚焦态数值：关联连线 `3px / stroke-opacity 0.96`（用户建议 ~3px、90–100%）；关联圆点 `scale(1.35)`；关联节点边框 `rgba(node-rgb, 0.78)` + 轻彩色外描边；非相关节点 `opacity: 0.20`（用户建议 15–25%）；非相关连线组 `opacity: 0.08`（用户建议 5–12%）；非相关波导脉冲通过 `edgeAlpha` 返回 `0` 隐藏。
- reduced-motion：`prefers-reduced-motion: reduce` 下脉冲关闭、FLIP 关闭、过渡关闭（CSS `@media` + JS 判断）。

### 2.6 悬浮详情（毛玻璃 Tooltip）
- 成员：设备数 / 项目数 / 开放会话数三格指标 + 工作状态与 `@handle`。
- 设备：OS/架构 + 在线状态 + 关联项目标签列表（最多 5 个 + 余数）。
- 项目：协作成员数 / 工作树数 / 开放会话数 + 协作成员色点名单。
- 会话：工具名（Claude Code / Codex / 会话 CLI）+ 状态 + 分支 + 所属设备 + 更新时间（相对时间）。
- **开发线 F 预留**：`node.usage`（`tokens` / `cost` / `live_tok_per_sec`）字段钩子已预留 `usageHtml` 渲染分支，仅当存在真实数据（`tokens > 0 || live_tok_per_sec > 0`）时渲染，当前为空一律不显示，绝不用假数据占位。

### 2.7 卡片视觉
- 透明玻璃背景 + `1px solid rgba(line, 0.07)` 薄边框 + 圆角 10px + 极轻阴影 `0 1px 2px rgba(0,0,0,0.04)`。
- **已删除会话虚线边框**（`inferred` 不再用 `dashed` 边框）。
- 真实工具图标：Claude Code 与 Codex 官方图标（内嵌 data URI，15×15px 圆角 3px）；无法识别时使用简洁 `>_` 终端线性图标。
- 活跃节点（`working`/`active`）使用成员色 36% 边框与轻外描边；空闲节点保持中性边框。
- 支持深色模式、浅色模式（`html[data-theme="light"]` 专门变量集）与 reduced-motion。

## 3. 三轮视觉迭代记录（真实截图对比驱动）

> Token Monitor 对照图生成方式：本机未运行 Token Monitor 的 Electron 桌面应用，为确保「源码真实样式」而非截图模仿，对照参考页直接加载 Token Monitor 仓库的 `dashboard.css` 与 `styles.css`，按 `renderTopology` 源码的 class/DOM 结构（`.dash-topo-canvas/.topo-node/.topo-port/[data-port]`）渲染，并运行原版 `topologyBeams.js`，悬停逻辑按 `topologyLineage` 源码实现。MyPulse 截图均来自**开发线 B 真实模拟器（真实 daemon + git）驱动**的界面。

### 第一轮（r1）：发现「整列超高导致非居中小屏外」
- 现象：5 人环境下历史会话有 21+ 条，会话列把所有卡片都渲染出来，把 Grid 行高撑到 **1333px**（视口只有 470px）。各列在这 1333px 里纵向居中，导致成员/项目/设备全部掉到可视区下方，连线也掉到视口外。
- 根因：缺少 Token Monitor `dashboardModel.js` 中的 **fit-to-height 容量挑选**。
- 修复：引入按可视高度计算的列容量 `cap`（约 6–7 张卡），超出的折叠为 `+N` 折叠卡 → 四列各自居中在同一视口内，卡片不超高。

### 第二轮（r2）：发现两个渲染层 bug，修复后验证归属正确
- 现象：连线 0 像素不可见（`getBoundingClientRect()` 为 `0×0`）；悬停时全部节点变暗但没有任何节点点亮，tooltip 不出现。
- 根因定位（CDP 诊断 + `window` error 栈）：
  1. 用 `div.innerHTML = "<g>..."` 创建 SVG 子节点 → 浏览器创建的是 HTML 命名空间元素（不是 SVG 元素），无法渲染。修复：改用 `document.createElementNS("http://www.w3.org/2000/svg", ...)` 创建 `g/path/circle`。
  2. `applyFocus` 中 `nSet` 变量定义遗漏 → `ReferenceError: nSet is not defined`，中断了 `data-related` 设置和 tooltip 显示。修复后归属与 tooltip 立即正常。
- 迭代后截图验证：成员悬停精确点亮该成员完整链路；共享项目悬停点亮多色路径与协作成员；会话悬停只亮自身一条链路；浅色模式可读性良好。

### 第三轮（r3）：曲线柔和度、排序减交叉、tooltip 避让与真实工具图标
- 调整项：
  - 会话排序改为「活跃优先 + 项目/成员/设备重心」，同色 `runs` 线不再相互穿插；
  - 默认连线透明度下调为非活跃 `0.30` / 活跃 `0.42`，卡片边框 `0.07`，列间距放宽到 `clamp(54px, 5.6vw, 90px)`，曲线更舒展柔和；
  - tooltip 定位增加舞台顶边界约束（优先上方但不得遮挡列头），改为放下方避让；
  - 注入真实 `mypulse hook`（Claude Code 于 Alice 设备、Codex 于 Carol 设备，均工作在共享项目 `atlas`），验证真实工具图标显示（Claude 橙色图标、Codex 图标均正确出现）。
- 自动化测试抓出的额外真 bug 并已修复：
  - `reconcileList` 只追加不移除旧节点 → 展开后 DOM 残留堆积（最多累积数百个残留节点）。修复为「先移除不在 `wanted` 中的子节点，再按序排列」，验证 `dupCount: 0`。
  - 列级折叠卡不受展开控制、`collapse-all` 按钮状态混乱 → 改为明确的「列配额分批展开」模型：点列级折叠卡每次多展开 16 张，「展开全部/展开更多」每次每列多展开 24 张，独立「收起」按钮一键恢复紧凑视图。

## 4. 自动化归属与性能验证结果

### 4.1 归属正确性断言（在真实模拟器页面 DOM 上执行，读取 `[data-related]` 集合）
| 断言 | 5 人 / 10 人 / 20 人结果 | 说明 |
|---|---|---|
| 成员悬停不点亮其他成员的会话 | ✅ 通过（多成员逐个悬停，`bad=0`） | 共享项目 `atlas` 被 Alice/Bob/Carol 共享时，悬停 Alice 只亮 Alice 的会话 |
| 会话悬停只点亮 1 个成员 | ✅ 通过（`litMembers=1`） | 不会因为项目共享把其他成员设备点亮 |
| 共享项目展开全部后点亮全部真实关联成员 | ✅ 通过（`expected=7, lit=7`） | 20 人环境下某共享项目连接 7 位成员，全部点亮 |
| 折叠状态下共享项目悬停 | ✅ 可见成员点亮 + 成员列级折叠卡点亮相匹配 | 折叠卡内含相关成员时点亮提示 |
| 成员身份色不受离线状态改变 | ✅ 通过（`--node-color` 保持 `#489FB5`/`#9382C8` 等不变） | 在线状态与身份颜色完全分离 |
| 展开后连线无水平裁切 | ✅ 通过（`clipped=0`） | SVG `viewBox` 覆盖完整内容尺寸，随容器内部滚动 |
| 分批展开 + 容器内上下滚动 | ✅ 通过（如 10 人 `24→48`，`scrollH=1274 > clientH=494`） | 容器内滚动查看更多 |

### 4.2 性能实测（无头 Chrome，软件渲染 `--disable-gpu`，20 人 / 10 人真实 SSE 流）
| 指标 | 10 人环境 | 20 人环境 | 说明 |
|---|---|---|---|
| rAF 帧率 | **57.5 FPS**（均值 17.4ms，P95 16.8ms） | **57.9 FPS**（均值 17.3ms，P95 16.8ms） | headless 未启用 GPU 加速（沙箱限制），桌面真实 GPU 下更高 |
| 渲染负载特征 | 悬停只改属性零布局；FLIP 300ms 仅 transform | 同左 | 波导脉冲在卡片滚出视口时由 IntersectionObserver 自动暂停（原版 beams 内置） |
| 图数据规模 | 折叠默认每列 ≤7 卡，~24–33 节点可见 | 535 历史会话 + 20 活跃会话，默认每列 ≤7 卡（~27 可见节点） | 默认紧凑视图不受历史会话堆积影响 |

## 5. 共享实现与工程约束

- **单一源码**：`shared/live-flow/flow-graph.js` 与 `shared/live-flow/flow-graph.css`，通过 `scripts/sync_live_flow.py` 写入两端并支持 `--check` 校验完全一致（两端组件 JS 已逐字节一致）。
- **未修改**：Rust Agent、身份模型、权限体系（ACL 由服务端 `build_activity_graph` 保证）、事件协议；未触碰开发线 F 的数据链路。

## 6. 剩余问题与已知限制

1. **历史会话全部展开的上限保护**：目前「展开全部/展开更多」按每列每次 +24 张递进，避免一次性展开 500+ 张历史会话卡；大量历史会话仍在图数据里（服务端返回所有 open/近期会话），未来可在服务端图构建或协议中按「活跃优先 + 分页」裁剪非活跃会话（本轮未改服务端协议，避免影响其他开发线）。
2. **成员颜色候选为 6 色**：5–20 人规模下偶尔会出现相邻两位成员分到同色（概率 1/6）；因为颜色由 `member_id` 纯哈希决定（保证跨设备/跨项目严格一致），不做按位置换色。若后续需要更多区分度，可在同一低饱和色系扩展 8–10 个候选色（同样按 id 哈希）。
3. **对照截图说明**：Token Monitor 对照图使用其原版 CSS + 原版 DOM 结构与原版 `topologyBeams.js` 渲染生成（非其 Electron 进程截图），样式参数与源码一致；MyPulse 截图全部由真实模拟器驱动。
4. **录制动画/GIF**：本轮以多状态截图与 FLIP 参数断言验证动效，未生成 GIF 录屏文件。

## 7. 两端接口兼容性静态核验与分支拓扑（收尾阶段补充）

### 7.1 跨端接口兼容（静态逐行核对通过）
- Web `app.js` 调用的方法：`MyPulseFlowGraph.create(mount, { onSelect, filters, reduceMotion })`、`flow.update(graph)`、`flow.setFilters(filters)`、`flow.refreshTheme()`、`flow.destroy()` —— 共享组件返回对象全部提供。
- 桌面 `app.js` 调用的方法：`create(flowRootEl, { onSelect, reduceMotion })`、`flow.update(graph)`、`flow.destroy()` —— 全部兼容。
- 节点字段：`nodeById[n.id] = n` 直接保留服务端原始节点对象（`id/kind/label/sublabel/status/source/confidence/detail`）；Web `showDetail` 与桌面 `onFlowNodeSelect` 读取的 `kind` 枚举（`member/device/repository/session`）、`detail.member_id`、`detail.repository_id`、`sublabel` 与 `mypulse-protocol/src/graph.rs` 完全一致。
- 样式安全：`.fg-empty[hidden]`、`.fg-linkbtn[hidden]`、`.fg-tooltip[hidden]` 均有显式 `display: none`（规避作者样式 `display` 覆盖 UA `[hidden]` 的已知坑）；`.fg-root` 自带 `height: 520px`，不依赖外层容器附加 CSS。
- 三份 `flow-graph.js`（`shared/live-flow/`、Web `static/js/`、桌面 `ui/js/`）的按钮与引用代码经 Grep 逐行比对完全一致。

### 7.2 分支依赖与 PR 拓扑（重要事实）
- 流向图后端契约（`mypulse_protocol::graph`、`mypulse-server/src/graph.rs`、`GET /api/v1/mypulse/activity-graph`、`/state` 内嵌 `graph`）位于 **PR #19 分支 `feat/dashboard-live-flow`**。
- 桌面客户端分支 **PR #10 `feat/desktop-client` 尚不包含 graph 后端**（未含 `graph.rs`、`api.rs` 无 `graph` 字段）。此前桌面端能显示流图，是因为连接的 server 二进制编译自 `feat/dashboard-live-flow`。因此桌面端流向图若要在干净环境开箱即用，依赖 **PR #19 先合入 main**。
- 为保持「不污染未合并 PR、独立审阅、不自动合并」，拆分为两个**堆叠式独立 PR**（各自 base 指向对应的未合并父分支，diff 干净只含本轮改动）：
  1. `feat/live-flow-shared-visual`（base `feat/dashboard-live-flow`）：`shared/live-flow/`、`scripts/sync_live_flow.py`、Web `flow-graph.js`/`app.css`、交付文档与对比截图。
  2. `feat/desktop-live-flow-visual`（base `feat/desktop-client`）：桌面 `ui/js/flow-graph.js`、`ui/css/app.css`（及此前 PR #10 上已推送的 `b8b6a5d`/`c59b341` 流图接入）。PR 描述注明「需 PR #19 的 graph 后端先合入 main，或连接带 graph 后端的服务端」。
  - 合并顺序建议：先 #19 → 后 Web 流向图 PR → 再 #10 → 桌面流向图 PR（或把 `main` 合入 #10 后即可让桌面端自带 graph 后端）。

## 8. 运行时验收（折叠/收起/FLIP/实时节点）与截图索引

### 8.1 环境
- 5 人 / 3 项目真实模拟器（`scripts/simulate_team.py run --users 5 --projects 3 --speed 2 --port 8801 --workdir /tmp/mypulse-sim-0300`，真实 daemon + git）。
- Web 端通过静态预览 harness（8811，代理 8801 API/SSE、直接读取 `crates/mypulse-server/static/` 磁盘最新代码）在无头 Chrome 1440×900 下用 CDP 驱动断言。
- Desktop App（`MyPulse.app`）与 Web 使用同一份同步后的 `flow-graph.js` + `flow-graph.css`。

### 8.2 运行时抓出的真 bug 并已修复
- **现象**：点击「展开全部」后节点正常增加（22→36），`是否已全部展开` 状态下「展开全部」按钮与「收起」按钮**同时消失**——用户停在展开状态却没有任何收起入口。
- **根因**：`columnCap()` 中 `someExpanded = someExpanded || (effCap > cap)` 写在 `if (baseList.length <= effCap) return baseList;` **之后**；展开后所有节点都放得下时提前 return，`someExpanded` 永远为 false，而 `foldCount` 归零又隐藏了展开按钮。
- **修复**：把 `someExpanded` 赋值移到提前返回之前（`shared/live-flow/flow-graph.js`，同步到 Web / 桌面两端）；顺手删除重复的 `lastCap = cap;`。

### 8.3 修复后运行时断言（9/9 通过）
| 断言 | 结果 | 实测数据 |
|---|---|---|
| 紧凑态有折叠卡 + 展开按钮、收起按钮隐藏 | ✅ | `nodes=22, folds=1, expandVisible, collapseHidden=true` |
| 点击列级折叠卡分批展开 | ✅ | `22 → 36` 节点 |
| 分批展开后「收起」按钮出现 | ✅ | `collapseHidden=false` |
| 分批展开后点击收起恢复紧凑 | ✅ | `22 节点 / 1 折叠卡 / collapseHidden=true` |
| 点击「展开全部」节点增加 | ✅ | `22 → 36` |
| 展开全部后「收起」可见、展开按钮变「展开更多」 | ✅ | `collapseHidden=false, expandText=展开更多, folds=3` |
| FLIP 动画实际运行 | ✅ | 点击后 80ms 时有 **37** 个 running WAAPI 动画 |
| 展开全部后点击收起恢复紧凑 | ✅ | `22 节点 / 1 折叠卡 / collapseHidden=true` |
| 悬停成员 lineage + tooltip | ✅ | `relatedNodes=10, relatedLinks=10, tooltip=Alice Chen…设备2 项目2 开放会话` |

### 8.4 实时节点新增 + 真实工具图标
- 注入真实 `mypulse hook`（Claude Code → `alice-macbook`，cwd=`…/repos/alice/macbook/atlas`；Codex → `carol-studio`，cwd=`…/repos/carol/studio/relay-wt-retry-2`）。
- **注意**：hook 的 `cwd` 必须落在真实 git 仓库/工作树目录内，否则会话没有 `repository_id`（`graph.rs:311` 显式跳过无 repo 归属的会话，不入图）——这是既有协议行为，非本组件问题。
- 服务端 graph 实时出现 2 个节点：`source=claude-code, status=active` 与 `source=codex, status=active`（revision 1178）。
- 页面 DOM 实时出现两张不同的内嵌工具图标（Claude Code 3130B data URI、Codex 2066B data URI），其余 CLI 会话显示通用终端图标；悬停 Alice 时其 claude-code 会话被正确点亮，含相关隐藏会话的列折叠卡同时点亮。

### 8.5 最终截图索引（5 人真实模拟器数据，1440×900，Web 与桌面共享同一渲染器）
| 状态 | 文件 |
|---|---|
| 默认态（深色） | `assets/live-flow/web-final-default.png` |
| 悬停成员（共享项目不误亮他人） | `assets/live-flow/web-final-hover-member.png` |
| 悬停共享项目（点亮全部真实协作成员） | `assets/live-flow/web-final-hover-repo.png` |
| 悬停会话（只亮自身链路 + 详情浮窗） | `assets/live-flow/web-final-hover-session.png` |
| 浅色模式 | `assets/live-flow/web-final-light.png` |
| Token Monitor vs MyPulse 并排对比（默认/悬停成员/悬停项目/悬停会话） | `assets/live-flow/compare/cmp-*.png`（真相 `tm-*.png` / `my-*.png`） |
| 10 人 / 20 人规模（折叠态） | `assets/live-flow/scale-10-users.png`、`scale-20-users.png` |

![默认态](assets/live-flow/web-final-default.png)
![悬停成员](assets/live-flow/web-final-hover-member.png)
![悬停共享项目](assets/live-flow/web-final-hover-repo.png)
![悬停会话](assets/live-flow/web-final-hover-session.png)
![浅色模式](assets/live-flow/web-final-light.png)

## 9. 视觉减法与背景适应性（Round 4）

### 9.1 Token Monitor 原生材质 / 玻璃 / 主题合成复核（源码对照）
Token Monitor（`src/electron/main.js`、`renderer/styles.css`、`renderer/themePresets.js`、`renderer/app.js`）：
- **窗口**：`transparent: true`、`backgroundColor: '#00000000'`、macOS `vibrancy: 'hud'` + **`visualEffectState: 'active'`**。默认 `glassOpacity: 35`（即 `--glass-alpha: 0.35`），`glassBlur: 0`——窗口内部**不使用** `backdrop-filter` 做整窗模糊（原生 vibrancy 负责模糊，CSS 只叠 tint）。
- **玻璃合成**：`.shell { background: var(--glass); isolation: isolate; border-radius: 14px; clip-path: inset(0 round 14px) }`，`--glass: rgba(var(--glass-rgb), var(--glass-alpha))`。线透明度由玻璃深度推导：`depth = 0.32`（native）时 `line-alpha = 0.1 + 0.32*0.09 = 0.129`、`line-strong = 0.18 + 0.32*0.14 = 0.225`、`control = 0.03 + 0.32*0.045 = 0.044`。
- **主题调色板**：浅色 preset `bg #ffffff / text #1f1e1c / muted #54524e`，表面 `overlay/line = 31,30,28`、`panel 255,255,255`、`sunken 191,191,191`；深色 preset `bg #121212 / text #ecebe8 / muted #a3a19f`，表面 `overlay/line = 236,235,232`。另有 `--readable-muted: color-mix(muted 78%, text)` 提升次要文字可读性。前景文字始终不透明，`opacity` 只用于单个节点状态。

### 9.2 MyPulse 落地的修复
| 问题 | 修复 |
|---|---|
| 窗口失焦/非活跃状态下原生 HUD 材质退化发白 | `tauri.conf.json` `windowEffects.state: "active"`（原 `followsWindowActiveState`）+ `bridge.rs` `apply_material` 使用 `WindowEffectState::Active`，与 Token Monitor `visualEffectState: 'active'` 一致 |
| 调色板与 Token Monitor 不一致、浅色 tint 硬加 `+0.42` 补偿 | `tokens.css`（桌面 + Web 同文件）：深色 `--glass-rgb: 18,18,18`、overlay/line `236,235,232`、`text #ecebe8`、`muted #b4b4b0`；浅色 `--glass-rgb: 255,255,255`、overlay/line `31,30,28`、`text #1f1e1c`、`muted #54524e`、`--glass-tint-alpha: var(--glass-alpha)`（去掉 +0.42） |
| 深色主题叠在纯白桌面时整体泛白 | 独立背景遮罩层（scrim）与玻璃 tint 分层合成：`.app { background: scrim(--glass-scrim-alpha) over rgba(glass-rgb, glass-tint-alpha) }`；深色 scrim `10,10,12 @ 0.52`、浅色 `255,255,255 @ 0.42`。只改**背景**透明度，前景文字/图标/连线始终 100% 不透明，父容器无 opacity |
| 浅色桌面背景连线偏淡 | 共享组件连线基础透明度按主题变量：深色 `0.50/0.68`（默认/活跃），浅色 `0.62/0.80`；聚焦仍 0.96 + 3px；fg 文本采用 Token Monitor readable-muted（`#bfbfbb` 深 / `#54524e` 浅），tooltip 同步双主题并取消次要文字 opacity 叠乘改为显式 muted 色 |

最坏情况理论对比度（无原生材质、`glass-alpha=0.38`）：深色主题叠纯白桌面主文字 ≥ 6.4:1、次要 ≥ 3.6:1；浅色主题叠纯黑桌面主文字 ≥ 6.7:1、次要 ≥ 3.0:1；浅色叠白底 > 15:1。真实 App 有 HUD vibrancy 额外压暗/提亮时更高。

### 9.3 端口圆点重构：节点级共享端口
- 取消每边独立 `<circle>`（`.fg-link` 内 0 个圆点），改为卡片 DOM 内节点级端口：**成员仅右（out）1 个；设备 / 项目左右各 1 个（in+out）；会话仅左（in）1 个**；折叠卡不显示端口。端口 `5.5px`、`left/right: -3px`、`top: 50% translateY(-50%)`，位于卡片边缘垂直中心（Token Monitor `.topo-port` 参数）。
- 所有出边共享 `x = node.right, y = node.centerY`，所有入边共享 `x = node.left, y = node.centerY`；`computePorts()` 不再做按边纵向 fan-out；SVG 曲线、beams 波导脉冲与 DOM 端口来自同一 `positions` 计算，坐标完全一致。
- 颜色：成员/设备/会话端口使用所属成员身份色（`--node-rgb`/`--node-color`）；**共享项目端口默认中性色**，当聚焦某个成员路径时（`stage[data-focus="true"]` 且 `--fg-focus-rgb` 为聚焦成员色）切换为该成员颜色；悬停/聚焦端口放大 `1.18 / 1.35`。
- 每条边独立身份色保留：`runs` 边仍取会话所属成员色而非共享项目色；lineage 归属逻辑未变。

### 9.4 节点卡片与总览减法
- 卡片：删除身份色圆点，改为简洁线性图标（成员 user / 设备 laptop / 项目 folder 内联 SVG；会话保留真实 Claude Code / Codex / 终端工具图标）；单行 44px 卡片、删除副标题小字；默认极淡中性边框（深色 `rgba(236,235,232,.09)` / 浅色 `rgba(31,30,28,.13)`），仅在活跃/选中/悬停聚焦时增强彩边；状态文字只保留必要提示（工作中/活跃/受阻/静默/已暂停/离线），空闲/完成/未知不显示；计数只保留在项目卡（开放会话数）；全部详细信息移入玻璃 tooltip（成员：状态/handle/设备数/项目数/开放会话；设备：平台/状态/所属成员/关联项目；项目：协作成员/工作树/开放会话/成员色点名单；会话：工具/状态/分支/设备/更新时间）。
- 列溢出时把每父级折叠卡合并进**唯一一张列级折叠卡**（避免一列出现两张 `+N`）。
- 总览（桌面端）：删除顶部 6 项 `kpi-strip`（在线成员/活跃项目/活跃空间/开放会话/待处理重叠/今日事件）；hero 卡片承载“开放会话/活跃项目/活跃空间”，velocity 卡承载在线成员（不重复）；潜在重叠 >0 时以告警色并入 hero 副标题。流向卡标题后的“成员→设备→项目→会话 · 操作说明”删除；组件底部操作说明文字删除（保留节点计数与折叠按钮）。`.fg-scroll` 去掉内层边框，减少嵌套边框。
- 总览（Web 端）：5 张 KPI 卡改为顶部两张核心统计卡（**团队在线**：在线成员 + 在线设备；**开发活跃**：活跃会话 + 活跃项目 + 潜在重叠）。

### 9.5 自动化验收（真实模拟器 8801 → Web 预览 8811，CDP 1440×900）
| 断言 | 结果 | 实测 |
|---|---|---|
| 每节点每侧最多 1 个可见端口且符合种类规则 | ✅ | `bad=[]`, 32 ports（member 0in/1out, device 1in/1out, repo 1in/1out, session 1in/0out） |
| 连线内无独立端点圆点 | ✅ | `.fg-link circle` = 0 |
| DOM 端口中心贴合卡片边缘垂直中心 | ✅ | 最大偏差 0.75px |
| SVG 曲线端点 = 节点边缘中心锚点 | ✅ | 31 条边全部命中，最大偏差 0.04px |
| 内部滚动后端口/曲线/脉冲仍对齐 | ✅ | 滚动 96px 后偏差仍 0.04px |
| 展开后新节点仍满足端口与锚点规则 | ✅ | 43 ports，45 边全部命中 0.04px |
| 成员 lineage 不误亮他人会话 | ✅ | `litSessions=1, cross=0` |
| 共享项目端口聚焦时取成员颜色 | ✅ | `--fg-focus-rgb: 145,167,124`（Bob 橄榄绿）→ port `rgba(145,167,124,.86)` |
| 悬停时无布局跳动、锚点保持对齐 | ✅ | 偏差 0.04px |
| tooltip 覆盖迁移后的全部细节 | ✅ | 成员/设备/项目/会话四类均断言通过 |
| 卡片无旧圆点、无副标题小字、无页脚说明 | ✅ | `dots=0, subs=0, footLabel=false` |

### 9.6 截图（本轮）
> 说明：以下桌面 UI 截图为浏览器 harness 在**模拟桌面背景**（白底 / 渐变复杂背景）上的渲染；**真实桌面 App 截图**（纯白/浅色/深色/复杂桌面背景）与 Token Monitor 实际运行并排对比，需要 macOS「屏幕录制」权限。当前环境仅授予了辅助功能、屏幕录制仍缺失（`screencapture` 返回 `could not create image from display`），该项**尚未完成、不宣称视觉验收通过**。

| 状态 | 文件 |
|---|---|
| Web 深色默认 | `assets/live-flow/r4/web-dark-default.png` |
| Web 深色悬停成员（共享项目端口取成员色、精准 lineage） | `assets/live-flow/r4/web-dark-hover-member.png` |
| Web 深色悬停共享项目 | `assets/live-flow/r4/web-dark-hover-repo.png` |
| Web 深色悬停会话 | `assets/live-flow/r4/web-dark-hover-session.png` |
| Web 浅色默认 | `assets/live-flow/r4/web-light-default.png` |
| Web 浅色悬停共享项目 | `assets/live-flow/r4/web-light-hover-repo.png` |
| 桌面 UI（白底，深色主题 0.38） | `assets/live-flow/r4/desktop-white-dark.png` |
| 桌面 UI（白底，浅色主题 0.38） | `assets/live-flow/r4/desktop-white-light.png` |
| 桌面 UI（深色渐变背景，浅色主题） | `assets/live-flow/r4/desktop-darkbg-light.png` |
| 桌面 UI 总览（复杂背景，深色/浅色） | `assets/live-flow/r4/overview-complex-dark.png` / `overview-complex-light.png` |

### 9.7 回归与一致性
- `python3 scripts/sync_live_flow.py --check`：共享组件 Web/桌面完全一致；`node --check` 通过（Web `app.js`/`flow-graph.js`，桌面 `app.js`/`flow-graph.js`）。
- 主仓库：`cargo build --release -p mypulse-server` 通过；`cargo test --workspace` 全绿（38/17/27/14/5/3/2/1 等用例 0 失败）。
- 桌面仓库：`cargo +1.97.0 build --release -p mypulse-desktop` 通过；`cargo +1.97.0 test -p mypulse-desktop` 3+3 通过。
- 未改动后端协议与 Rust Agent / 身份 / 权限体系；未触发开发线 F。

### 9.8 剩余问题
1. **真实桌面 App 四背景截图 + Token Monitor 实际运行并排对比未完成**（阻塞于 macOS 屏幕录制权限；需授权后执行：启动 Token Monitor.app 与 MyPulse.app，同窗口尺寸/主题分别在纯白、浅色、深色、复杂壁纸下截屏并排对比，完成后再做一轮视觉微调）。
2. 深色遮罩当前为固定 `0.52`（不随系统壁纸亮度自适应）；真实 HUD 材质 + 白底实测后可能需要回调遮罩与玻璃 tint 的配比。
3. Web 端主题切换仍为页面内 `data-theme` 属性；与桌面一致的双主题已覆盖组件层，但 Web 顶部统计卡仅验证了静态对比度，未做真实屏幕阅读器检查。

## 10. 源码级设计系统对齐（Round 5）

### 10.1 直接复用的 Token Monitor 源码路径
全部路径相对 `/Users/cylenlc/work/token-monitor`（MIT，未修改原项目）：

| 复用内容 | 源码路径 |
|---|---|
| 字体栈（`DEFAULT_DASHBOARD_INTERFACE_FONT` / `DEFAULT_DISPLAY_FONT`）、字号缩放 | `src/shared/fontSettings.js:9-14` |
| 全局排版（body `0.6875rem`=11px、`-webkit-font-smoothing: antialiased`）、滚动条（8px、thumb `.24/.36/.48`）、`.shell` 玻璃材质 | `src/electron/renderer/styles.css:52-105, 125-136, 208, 216-233` |
| 深/浅主题完整调色板、表面翻转（`--overlay-rgb/--line-rgb/--panel-rgb/--sunken-rgb`）、`--readable-muted` | `src/electron/renderer/themePresets.js:41-52, 78-82, 141-181` |
| Dashboard 卡片参数（`--dash-card-radius/--dash-card-bg/--dash-card-border`、`--dash-gutter/--dash-card-gap`、`.dash-glass-card`、`.dash-section-head`） | `src/electron/renderer/dashboard/dashboard.css:4-20, 499-525` |
| 统计胶囊（`.dash-cards` / `.dash-card` / `.dash-card-v` / `.dash-card-k`） | `src/electron/renderer/dashboard/dashboard.css:2334-2379` |
| Hero band / 活动指标 | `src/electron/renderer/dashboard/dashboard.css:579-750` |
| 进度条（`.dash-bd-bar-bg` / `.dash-bd-bar-fill`） | `src/electron/renderer/dashboard/dashboard.css` `.dash-bd-bar-bg` |
| 拓扑容器、列头、列间距与独立居中 | `src/electron/renderer/dashboard/dashboard.css:1044-1190` |
| 节点卡片（`.topo-node`、hover / `.is-active` / `.is-selected` / `.is-stale`）、端口（`.topo-port`、`.is-live` 脉冲） | `src/electron/renderer/dashboard/dashboard.css:1202-1390, 1804-1840` |
| 连线（`.topo-edge-base` `stroke-opacity .17/.22`、聚焦 `.86 / 2.1px`、非相关 `.12/.24`）、贝塞尔与 hop 时钟 | `src/electron/renderer/dashboard/dashboard.css:1852-1880`, `dashboard.js:2743-2888` |
| 毛玻璃 tooltip（`.dash-tooltip` / `.tt-flow`） | `src/electron/renderer/dashboard/dashboard.css:3375-3440` |
| 原生透明窗口 + `vibrancy:'hud'` + `visualEffectState:'active'` + Liquid Glass `NSGlassEffectView` + `macGlassTint:20` | `src/electron/main.js:7129-7146, 7494-7499`, `src/electron/macLiquidGlass.js`, `src/electron/macBackdropMode.js` |

### 10.2 关键设计参数前后对照（深色 / 浅色）
| 参数 | Token Monitor 源码 | MyPulse 修改前 | MyPulse 修改后（Round 5） |
|---|---|---|---|
| UI 字体栈 | `-apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif` | `"SF Pro Text", "PingFang SC", ...` | **完全一致** |
| Display 字体栈 | `-apple-system, BlinkMacSystemFont, "SF Pro Display", "Segoe UI", sans-serif` | `"SF Pro Display", "PingFang SC"` | **完全一致** |
| 正文尺寸 / 平滑 | `11px` / `antialiased` | 12px（桌面）/ 13px（Web） | **11px / antialiased** |
| 深色玻璃 / 文字 / 次文字 | `#121212` / `#ecebe8` / `#a3a19f` | `#121212` / `#ecebe8` / `#b4b4b0` | **完全一致，新增 `--readable-muted`** |
| 浅色玻璃 / 文字 / 次文字 | `#ffffff` / `#1f1e1c` / `#54524e` | 同（但 accent 自造 `#147a69`） | **完全一致，accent 改为 `#1f1e1c`** |
| 深色 accent | `#ecebe8`（单色） | `#b7ead4`（默认主题绿） | **`#ecebe8`** |
| `--glass-alpha` | `0.35`（玻璃不透明度 35） | `0.38` + 额外 scrim `0.52` | **`0.35`，移除额外 scrim** |
| 原生窗口材质 | Liquid Glass Regular + tint `#000000` 20% + `_subduedState` | `hudWindow` + `FollowsWindowActiveState` | **`liquidGlassRegular` + `hudWindow` 回退 + `Active` + `#00000033` + 探测 `_setSubduedState`** |
| 卡片背景 | `rgba(overlay, .0117)` 深 / `.0208` 浅 | `rgba(overlay, .024)` + `--card-highlight` + `--surface-sunken: rgba(0,0,0,.18)` | **`light-dark(.0208, .0117)`，移除内高光与灰蒙层** |
| 卡片边框 / 圆角 / 内边距 | `rgba(line, .068)` 深 / `.085` 浅；14px；15px 18px | `.072`/`.09`；14px；15px 18px | **完全一致** |
| 统计数字 / 标签 | `.dash-card-v` `17px/650`，`.dash-card-k` `10.5px/500` | `26px/600` / `10px` | **17px/650 / 10.5px/500**，双卡合并为单胶囊 + 28px 竖分隔 |
| 节点卡片 | `border: 1px solid --dash-card-border`、透明背景、10px 圆角、`8px 11px`、标题 `11.5px/600` | `rgba(overlay,.04)` 背景、12px 标题、44px 单行 | **完全一致（保留单行去冗余小字）** |
| 节点 hover / 聚焦 / 淡化 | hover `rgba(overlay,.042)` + `rgba(line,.22)`；相关 `2.1px/.86`；非相关节点 `.24` 连线 `.12` | hover `.07`；相关 `3px/.96`；非相关 `.20/.08` | **完全一致** |
| 连线 | `1.3px`、`stroke-opacity .17`（活跃 `.22`） | `1.3px`、`.50/.68`（白底补偿） | **`1.3px`、`.17/.22`** |
| 端口 | 5.5px、`±3px`、边缘垂直中心；默认中性 `1px border`，活跃取成员色 + `topoPortPulse` 光晕 | 活跃端口常驻成员色、无光晕 | **完全一致（每节点每侧 ≤1 共享端口）** |
| Tooltip | `border-radius 13px`、`padding 11px 13px`、`blur(28px) saturate(125%)`、`rgba(glass,.97)` | 近似参数 | **完全一致** |

### 10.3 统一设计基础
- 新增 `shared/live-flow/tokens.css` 作为**唯一设计 tokens 源**，由 `scripts/sync_live_flow.py` 同步到 `crates/mypulse-server/static/tokens.css` 与 `crates/mypulse-desktop/ui/css/tokens.css`（`--check` 校验漂移）；Web/桌面后续页面共用同一套字体、颜色、卡片、边框、滚动条与交互规范。
- `shared/live-flow/flow-graph.css` 全部改为引用统一 tokens（不再各自硬编码深/浅色盘），仅保留流向图专有布局与端口/曲线参数。

### 10.4 自动化验收（CDP 1440×900，真实 5 人模拟器数据）
25 项断言中 23 项一次通过，另 2 项为测试脚本精度问题：
- `card-bg-whisper`：Chrome `getComputedStyle` 将 `0.0117` 序列化为 `0.01`，实际 CSS 值为源码精确值 `0.0117`；
- `collapse-visible-after-expand`：同一脚本中在 SSE 刷新窗口读取到旧按钮状态；独立复测确认 `before{23 节点/1 折叠/收起隐藏} → after{36 节点/3 折叠/收起可见}`。

通过的断言包括：11px 正文 / TM 字体栈 / antialiased、11.5px/600 节点标题、透明节点背景、10px 圆角、14px 卡片圆角、1.3px 连线、0.17 连线透明度、5.5px 端口、28px tooltip 模糊、13px tooltip 圆角、每节点每侧 ≤1 共享端口、0 个每边圆点、SVG 曲线端点对锚点误差 0.03px、DOM 端口偏心 0.75px、悬停淡化 0.24/0.12、相关连线 2.1px/0.86、悬停/滚动/展开后锚点均 0.03–0.04px 无漂移。

### 10.5 截图索引（Round 5）
| 状态 | 文件 |
|---|---|
| Web 深色默认 / 悬停成员 / 悬停项目 / 悬停会话 | `assets/live-flow/r5/web-dark-*.png` |
| Web 浅色默认 / 浅色悬停共享项目 | `assets/live-flow/r5/web-light-*.png` |
| 桌面 UI harness 深色 / 浅色（#303438 模拟桌面背景） | `assets/live-flow/r5/desktop-harness-dark.png` / `desktop-harness-light.png` |
| 与 Token Monitor 原版 CSS/DOM 并排对比 | `/tmp/flow-shots/r5-compare-tm.png`（会话临时文件，见下条说明） |

### 10.6 仍存在的视觉差异与原因
1. **真实 Mac 桌面 App 并排截图未完成**：macOS「屏幕录制」权限仍未授予（`permStatus.screen_recording=false`，`screencapture -x -l <windowid>` 报 `could not create image from window`）。已启动 Token Monitor.app 与 MyPulse.app，并在权限引导面板等待授权。因此本轮浏览器 harness 截图不能替代真实 App 视觉验收。
2. **窗口材质细节**：Tauri 2.13 + `window-vibrancy 0.8.1` 已成功创建 `NSGlassEffectViewTagged`（日志确认），与 Token Monitor 的原生材质同类；但 Token Monitor 通过 Koffi 调用的私有 `_setSubduedState:` 在 macOS 27.3.1 的该 tagged 子类上 `respondsToSelector` 返回 false（日志 `liquid glass view found, subdued selector unsupported`）——Token Monitor 源码同样先探测该 selector，因此该版本系统上两者的原生玻璃行为一致。
3. **卡片信息密度**：Token Monitor 为两行卡片（标题 + 辅助信息/数值），MyPulse 遵照前序「删除重复状态文字及无价值小字」要求保留单行卡片，字体/边框/圆角/背景/悬停材质与 Token Monitor 完全一致，仅省略了次要行；完整详情移到悬停 tooltip。
4. **拓扑列数**：Token Monitor 3 列（设备→项目→会话），MyPulse 保留业务要求的 4 列（成员→设备→项目→会话），列头、间距、独立居中、贝塞尔与连线算法同源。

### 10.7 回归与一致性
- `python3 scripts/sync_live_flow.py --check`：tokens.css + flow-graph.js + flow-graph.css 在 Web 与桌面三端逐字节一致。
- 主仓库：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`export-schemas --check`、`validate_samples.py`（20 fixtures）、`cargo test --workspace` 全绿。
- 桌面仓库：`cargo +1.97.0 fmt --all -- --check`、`cargo +1.97.0 build --release -p mypulse-desktop`、`cargo +1.97.0 test -p mypulse-desktop`（3+3）通过。
- 未修改后端协议、数据模型、现有业务逻辑或 Token Monitor 原始项目；未新增设置项或业务功能。

## 11. 视觉退化根因定位与底层渲染修复（Round 6）

### 11.1 导致上一轮视觉退化的具体根因（按证据排序）

1. **同步脚本路径拼接 bug：流向图 CSS 根本没有被同步（最大根因）**
   - 位置：`scripts/sync_live_flow.py:113`（Round 4 引入的「仅同步到有 flow-graph.js 的应用」保护条件）：
     ```python
     js_rel = rel.replace("app.css", "js/flow-graph.js")
     # rel="crates/mypulse-desktop/ui/css/app.css" → "crates/mypulse-desktop/ui/css/js/flow-graph.js"（不存在）
     ```
   - 后果：`if not (root / js_rel).exists(): continue` **直接跳过 CSS 同步**；同函数 `--check` 分支也在 `continue` 之后，因此 `--check` 在 CSS 完全没同步的情况下仍输出 `in sync`（退出码 0）。`flow-graph.js` 与 `tokens.css` 同步了，而 Web 与桌面的 `app.css` BEGIN/END 标记块内**一直是 Round 3 的旧 `flow-graph.css`**。
   - 真实 App 实测证据（运行中 WebView `getComputedStyle` 抓取）：退化态下 `.fg-title` 为 `12px / 500`，节点出现 `opacity: 0.72`（`fg-stale`）、`0.66`（offline）、`0.85`（focus related offline）及 `box-shadow: 0 0 0 1px rgba(147,130,200,0.32)`、rail `stroke-opacity: 0.3`——全是 Round 3 旧规则，与 Round 5/6 的 `flow-graph.css` 不一致。
   - 另有孤儿规则残留：旧 tooltip `.fg-tt-*` 的尾部几条规则位于 `END shared live-flow` 标记**之后**（桌面 `app.css` 1285–1291 行），替换标记块不会覆盖它们，其中 `.fg-tt-kv span { opacity: 0.6 }` 继续降低 tooltip 次要文字透明度。
   - 修复：显式 `rel.replace("css/app.css", "js/flow-graph.js")`；目标 `flow-graph.js` 缺失时直接 `raise FileNotFoundError` 不再静默跳过；清理标记外孤儿 `.fg-*` 规则；同步后额外用 `flow_graph_css.strip() in app_css` 断言验证。

2. **原生 Liquid Glass 上叠了第二层 CSS 背景 tint（均匀灰色蒙层的直接来源）**
   - Token Monitor 源码：
     - `dashboard.css:36` `html.native-liquid-glass body { background: transparent; }`
     - `styles.css:268-278` `html.native-liquid-glass .shell { background: transparent; box-shadow: none; }`（源码注释原文：*"Native macOS material supplies the window backdrop. Keep the app's own outer shell clear so it does not stack a second tint or shadow over it."*）
   - **对正在运行的真实 Token Monitor 实测**（通过 CDP 读取运行中的 Electron 窗口 computed styles）：
     - `html` class = `native-liquid-glass`，`body.backgroundColor` = `rgba(0, 0, 0, 0)`，`shell.backgroundColor` = `rgba(0, 0, 0, 0)`
     - `--line-alpha` = `0.129`、`--line-strong-alpha` = `0.225`、`--control-alpha` = `0.044`（原生材质下 `depth = 0.32` 推导值，不是非原生玻璃默认的 `0.138 / 0.238 / 0.049`）
   - MyPulse 退化态：原生材质已是 Liquid Glass，但 `.app` 仍画 `background: rgba(18, 18, 18, 0.38)`（`settings.glass_opacity = 0.38` 覆盖了 CSS 的 0.35），在原生玻璃上叠了第二层深色半透明遮罩。
   - 修复：`.app`/`body` 在 `native-liquid-glass` / `data-material="native"` 下强制 `background: transparent; box-shadow: none;`；`--line-alpha/line-strong-alpha/control-alpha` 改为 `0.129/0.225/0.044`。

3. **原生玻璃私有 selector 名称写错 + 缺少 `setAppearance:` 与正确的 `palette.bg` tint**
   - Token Monitor `src/electron/macLiquidGlass.js:67, 181` 使用的 selector 是 **`set_subduedState:`**（无下划线前缀于 set），作用是去掉聚焦窗口的提亮泛白层（源码注释：*"In a key window the glass blurs far more heavily and adds a brightening layer, which washes the whole surface out behind dense figures."*）。
   - 上一轮我误写成了 `_setSubduedState:`，所以 `respondsToSelector` 返回 false（日志证实），聚焦提亮灰层一直存在。
   - 同时 Token Monitor 会调用 `glass.setAppearance(NSAppearanceNameDarkAqua)`（`macLiquidGlass.js:226`）并把 `tintColor` 设为 **`palette.bg`（深色 `#121212`、浅色 `#ffffff`）alpha `0.2`**（`macLiquidGlass.js:208-216, main.js:2466-2470`），而上一轮设的是纯黑 `#000000` 且未设置 `setAppearance`。
   - 修复：`bridge.rs` 改用 `set_subduedState: 1`（已验证日志 `liquid glass set_subduedState(1) applied`），并用 `objc2` 直接设置 `setAppearance:`（`NSAppearanceNameDarkAqua` / `NSAppearanceNameAqua`）和 `setTintColor:`（深色 `srgb(18,18,18)` α=0.2，浅色白色 α=0.2）。

4. **离线/暂停/静默状态降低了整个节点的透明度**
   - Round 3 残留规则 `.fg-node.fg-stale { opacity: 0.56 }`、`.fg-node.fg-status-offline/.fg-status-stopped { opacity: 0.74 }`（或旧块的 `0.72/0.66`）。由于 `confidence: "stale"` 在普通离线数据里很常见，大量卡片连同文字一起变成半透明幽灵卡。
   - 修复：删除一切非悬停态的节点透明度降低；离线/暂停只用更淡的边框色、端口颜色和状态文字（如「离线」「已暂停」「静默」）区分，节点名称始终保持 `var(--text)` 全色、整卡 `opacity: 1`。仅鼠标悬停高亮路径时，无关节点降低为 `0.24`（Token Monitor 实测值）。

### 11.2 Token Monitor 与 MyPulse 实际渲染参数实测对照

| 参数 | Token Monitor（真实运行实例 CDP 实测） | MyPulse 退化前（真实 WebView 实测） | MyPulse 修复后（真实 WebView 实测） |
|---|---|---|---|
| html 原生材质类 | `native-liquid-glass` | 未设置 | `native-liquid-glass` |
| 窗口外壳背景 | `rgba(0, 0, 0, 0)` | `rgba(18, 18, 18, 0.38)`（双层 tint） | **`rgba(0, 0, 0, 0)`** |
| `--line-alpha` / `--line-strong-alpha` / `--control-alpha` | `0.129` / `0.225` / `0.044` | `0.138` / `0.238` / `0.049` | **`0.129` / `0.225` / `0.044`** |
| 字体族 / 正文 | `-apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif` / `11px` | 同 / `11px` | **同 / `11px`** |
| 统计卡 / 卡片 | `bg rgba(236,235,232,0.01)`、border `rgba(236,235,232,0.067)`、14px、shadow `none` | 同（新 tokens 已生效） | **完全一致** |
| 节点标题 | `11.5px / 600`、`color: rgb(236,235,232)` | `12px / 500`（旧 CSS） | **`11.5px / 600`、`rgb(236,235,232)`** |
| 离线/静默节点 opacity | —（TM 用 `.is-stale`，本轮 MyPulse 按要求不用整卡透明度） | `0.56` / `0.66` / `0.72` | **`1`** |
| 普通/活跃连线 | `1.3px`、`.topo-edge-base` `0.17` / active `0.22` | `0.3`（旧 CSS） | **`1.3px`、`0.17` / `0.22`** |
| 端口 | `5.5px`、每侧一个共享端口 | 匹配到旧 SVG `<circle class="fg-port">`（旧 JS 语义残留） | **5.5px DOM 节点级端口，每侧 ≤1** |
| 悬停非相关 / 相关 | 节点 `0.24`；连线 `0.12`；相关轨线 `2.1px` / `0.86` | 旧 CSS 数值混杂 | **`0.24`；`0.12`；`2.1px` / `0.86`** |
| Tooltip 模糊 | `blur(28px) saturate(1.25)` | 部分文字 `opacity: 0.6`（孤儿规则） | **`blur(28px) saturate(1.25)`、无 opacity 叠乘** |

### 11.3 三种业务数据场景验收（组件加载真实 `flow-graph.js` + `app.css` + `tokens.css`）

为排除「业务状态本身颜色不同」对视觉判断的干扰，用同一套真实渲染文件分别喂入三种图数据（5 成员、8 设备、3 共享项目、24 会话）：

| 场景 | 非悬停节点标题色 | 非悬停节点 opacity | 连线 opacity | 悬停成员：无关节点 opacity / 相关节点 opacity / 相关连线 / 跨归属数 |
|---|---|---|---|---|
| 全离线（全 offline + 全 stale confidence） | `rgb(236,235,232)`（100%） | **`1`** | `0.17` | `0.24` / **`1`** / `2.1px, 0.86` / `badOwners = 0` |
| 部分活跃（working/idle/offline/stopped 混合） | `rgb(236,235,232)` | **`1`** | active `0.22` | `0.24` / `1` / `2.1px, 0.86` / `0` |
| 全部活跃（全 working/active） | `rgb(236,235,232)` | **`1`** | `0.22` | `0.24` / `1` / `2.1px, 0.86` / `0` |
| 浅色部分活跃 | `rgb(31,30,28)` | **`1`** | `0.22` | — |

同组 fixture 下修改前（HEAD 旧 CSS）对照：`offline` 场景节点 opacity 为 **`0.56` 与 `1` 混合**；`partial` 为 **`1` 与 `0.74` 混合**；`partial` 浅色同样 **`1` 与 `0.74`**。

### 11.4 截图清单（`docs/assets/live-flow/r6/`）
- 修改前 vs 修改后并排对比（同一 fixture 数据与同一渲染引擎，仅替换 HEAD 的 CSS/JS）：
  - `compare-before-after-offline.png`（全离线场景：左 0.56 幽灵卡，右全对比度）
  - `compare-before-after-partial.png`（部分活跃场景）
  - `compare-before-after-hover.png`（部分活跃悬停成员）
  - `compare-before-after-light.png`（浅色部分活跃）
- 修改后各状态独立高清图（2x DPR）：
  - 真实模拟器数据（深色/浅色、默认/悬停成员/悬停项目/悬停会话）：`web-dark-default.png`、`web-dark-hover-member.png`、`web-dark-hover-repo.png`、`web-dark-hover-session.png`、`web-light-hover-repo.png`
  - 三态场景图：`scene-offline-default.png`、`scene-partial-default.png`、`scene-active-default.png`、`scene-partial-light.png` 及各自 `-hover-member.png` / `-hover-repo.png`

### 11.5 尚未完全一致的部分与原因
1. **含原生玻璃背景的整窗像素级并排截图仍缺系统权限**：macOS「屏幕录制」权限仍未授予（`permStatus.screen_recording = false`），`screencapture` 返回 `could not create image from window`，因此：
   - 报告中的 MyPulse 流向图像素图使用真实磁盘 CSS/JS 在 Chromium 渲染，`body` 透明时用与深色玻璃等效的纯色底（`#161616`/`#151518`）模拟原生玻璃背景；真实 MyPulse App 的 computed styles 已逐条核实为 `rgba(0,0,0,0)` + Liquid Glass。
   - Token Monitor 的 CDP `Page.captureScreenshot` 只截 Chromium 层，不含底层 `NSGlassEffectView`（透明处变黑），不能代表真实桌面效果；因此 Token Monitor 基准采用**其运行中窗口的真实 computed styles + 参数表**对照，而非拼接假背景图冒充真实桌面截图。
2. **Token Monitor 流图连线默认中性/工具色，MyPulse 按业务要求用成员身份色**：Token Monitor 默认 `--node-accent: rgba(var(--overlay-rgb), 0.45)`（中性色），脉冲色来自工具色；MyPulse 遵循「每个成员一种稳定高对比度颜色、完整路径同色」要求保留成员色连线与端口，线宽（1.3px 普通 / 2.1px 聚焦）、透明度（0.17/0.22/0.86）、曲线控制点（`dx=max(24, 0.48*dx)`）与波导脉冲渲染器与 Token Monitor 一致。
3. **列数与单行卡片**：MyPulse 保留 4 层业务拓扑与单行精简卡（核心名称 11.5px/600），Token Monitor 为 3 层两行卡；卡片材质、边框、圆角、字体、tooltip、聚焦动画参数完全一致。
4. **Web 端原生玻璃不适用**：Web 浏览器无原生窗口材质，`body` 使用 `var(--glass)` 叠在不透明页面底色上属正常浏览器行为；本轮修复针对原生窗口（Tauri）的双层 tint，Web 端同时受益于正确的同步 CSS 与去除离线透明度降低。

### 11.6 回归与一致性（本轮 CI 文件已按用户要求删除，以下为本地等价检查）
- 二进制内嵌校验：对打包后的 `MyPulse.app` 二进制做 brotli 解压比对，`tokens.css`、`app.css`、`flow-graph.js`、`app.js` 与磁盘最新源码**逐字节相等**；`mypulse-server` release 已重新编译嵌入最新静态资源。
- App 稳定性：`open` 启动后持续运行、`sse relay connected`、`ui ready: members=5 projects=3`，窗口在前台可见；临时诊断命令已全部从代码移除（`main.rs` 无 `debug_*`/`MYPULSE_DIAG` 残留，`Cargo.toml` 无临时依赖）。
- 共享同步：`python3 scripts/sync_live_flow.py --check` 通过，且已独立断言 `flow-graph.css` 全文包含在两端 `app.css` 中。
- `cargo test --workspace`、`cargo clippy --workspace --all-targets -- -D warnings`、schema `--check`、20 个跨语言 fixtures 校验；桌面 `cargo +1.97.0 fmt --check` 与 `cargo +1.97.0 test -p mypulse-desktop`（结果见提交说明）。
- Token Monitor 原项目未做任何修改；临时以调试参数启动的 Token Monitor 实例已关闭，并恢复原样通过 `open -a "Token Monitor"` 正常启动。
