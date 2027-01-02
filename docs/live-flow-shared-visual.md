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
> 历史章节（Round 4 记录）。Round 7 起成员色板改为 Token Monitor 原生 `fallbackModelColors`（6 色），Round 9 起改为无碰撞稳定槽位分配并把浅色亮度上限收紧到 `0.34`，最新基线见 §12.3 与 §14。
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
   - **Round 9 更新**：成员数 ≤ 色板容量（6）时已由粘性无碰撞槽位分配器保证互不相同，且刷新/排序/新增成员不改变在席成员颜色；超过 6 人时因色板只有 6 色数学上必然复用，但既有成员颜色仍不跳动、溢出成员跨刷新稳定。色板保持 Token Monitor 原生 6 色未扩展，详见 §14。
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

---

## 12. Round 7 — 运行态动态边框、连线/端口/配色同源与同步加固（最终合并前验收）

> 分支与 PR（均**不自动合并**，CI workflows 保持删除）：
> - PR #20：`feat/live-flow-shared-visual`（base `feat/dashboard-live-flow`，上游 PR #19）— 共享源 `shared/live-flow/`、严格同步脚本与测试、Web 端嵌入资源、本节文档与截图。
> - PR #21：`feat/desktop-live-flow-visual`（base `feat/desktop-client`，上游 PR #10）— 桌面端 `ui/`、`bridge.rs` clippy 清理、`assets.rs` 同步守卫，以及与 PR #20 **逐字节相同**的 `shared/live-flow/`、`scripts/sync_live_flow.py`、`tests/live_flow_sync/`。
> - 本轮未修改 Token Monitor 原始项目任何文件；`topology-beams.js` 正文与 Token Monitor 逐字节一致（仅保留原 MIT 许可头）。最后追加反馈（默认连线看不出颜色、只有选中才显色）已在 §12.2 专项核对并修复。

### 12.1 Token Monitor 参考源码路径与关键位置

以下路径均相对于 `/Users/cylenlc/work/token-monitor`：

| 主题 | 文件与行号 | 关键源码事实 |
|---|---|---|
| 主题预设与色板 | `src/electron/renderer/themePresets.js:33-61`（`DEFAULT_THEME`、`THEME_PRESETS`）、`:88-94`（`LIGHT_*` 表面）、`:178-227`（`themeCssVarEntries`） | dark `bg #121212` / `text #ecebe8` / `muted #a3a19f` / `accent #ecebe8`；light `bg #ffffff` / `text #1f1e1c` / `muted #54524e` / `accent #1f1e1c`；`bg→--glass-rgb`、`text→--number`、`accent→--accent-rgb`；浅色仅把 `--success` 改为 `#18794e`（`--orange/#f4a073`、`--purple/#b394f4`、`--yellow/#f1d973`、`--red/#f47788` **在浅色下保持不变**）。 |
| 基础 CSS 变量与原生材质 | `src/electron/renderer/styles.css:52-105`（`:root`）、`:125-136`（滚动条）、`:208`（`body` 11px）、`:216-282`（`.shell` 与 `html.native-liquid-glass .shell` 透明）、`:8525`（`--liquid-glass-specular`） | 基础 `--line-strong-alpha: 0.238`、`--control-alpha: 0.049`；原生材质下 `.shell` `background: transparent; box-shadow: none`。 |
| Dashboard 外观与窗口 alpha | `src/electron/renderer/dashboard/dashboard.js:560-568`（`applyAppearance`） | `glassOpacity` 默认 35 → `--glass-alpha: 0.35`；原生材质 `depth = 0.32` → `--line-alpha = (0.1+0.32*0.09).toFixed(3) = 0.129`；**不覆盖** `--line-strong-alpha` 与 `--control-alpha`（故在 `dashboard.html` 实测为 `0.238` 和 `0.049`，上一轮 `tokens.css` 误用了主 widget 的 `0.225/0.044`，本轮已纠正）。 |
| 分类色板（成员色源） | `src/electron/renderer/usageCharts.js:448`（`fallbackModelColors`）、`src/shared/vendorPresentation.js:155-160`（`vendorColors`） | `fallbackModelColors = ['#6ab4f0', '#5fbf8a', '#a57df0', '#d97bc4', '#f0d66a', '#f06a7b']`，专为非厂商分类键设计、刻意避开厂商品牌色（成员不是工具，选用它可避免成员色看起来像某个具体工具厂商）。 |
| 深色提亮 | `src/electron/renderer/dashboard/dashboard.js:816-824`（`displayColor`） | `lum = 0.2126r+0.7152g+0.0722b < 42` 时才向 `205` 提升 62%，否则原 hex 不变。 |
| 卡片、扫描边框、端口、连线、聚焦 | `src/electron/renderer/dashboard/dashboard.css:1044-1193`（容器/列头）、`:1208-1397`（节点/hover/active/selected/stale/聚焦）、`:1235-1371`（`topo-sweep-*` 与 `topo-workspace-border`/`has-tool-gradient`）、`:1564-1611`（标题/数值）、`:1804-1850`（端口及角色绑定）、`:1852-2019`（连线、`topoSweep*`、`topoWorkspaceSweep`、`topoPort*` keyframes）、`:3375-3435`（`.dash-tooltip`） | 全部宽度、透明度、渐变、mask、圆角、过渡和 keyframes 数值均已逐项提取。 |
| 连线几何、端口锚点、线宽 | `src/electron/renderer/dashboard/dashboard.js:2743-2816`（`layoutTopologyLinks`） | `viewBox = "0 0 round(w) round(h)"`；端口锚点读取真实 `[data-port]` DOM 矩形中心相对画布坐标；`dx = Math.max(24, (p2.x-p1.x)*0.48)`；**线宽 `swNum = 1.15 + clamp(share,0,1)*0.85`，写入 SVG `stroke-width` 属性（`toFixed(2)`），CSS 不声明默认宽度**。 |
| 波导脉冲与 hop 时钟 | `src/electron/renderer/dashboard/dashboard.js:2734-2741`（`syncTopologyAnimationClock`）、`:2839-2883`（`TOPOLOGY_HOP_DELAY`、`layoutTopologyBeams`）、`topologyBeams.js` 全文 | `HOP_DELAY = {1:0.16, 2:0.62, 3:1.08}`；`edgeAlpha` 聚焦时无关连线返回 **`0.12`**（非 0）；`width: spec.swNum`（与轨线同源宽度）；`dark` 判定用 `getComputedStyle(document.documentElement).colorScheme.trim() !== 'light'`。 |
| 活跃定义与多色工作区边框 | `src/electron/renderer/dashboard/dashboardModel.js:1227`、`:2403`、`:2807`、`:2847`、`src/electron/settings/defaults.mts:84` | Token Monitor `isActive = (activityState === 'running' || activityState === 'waiting')`；默认 `flowMode: 'sync'`（`dashboardFlowMode: 'sync'`）；共享 hub 多个活跃工具色时用 `linear-gradient(115deg, color-mix(in srgb, c 54%, transparent), ...)` 的 `has-tool-gradient`。 |
| 悬停与 tooltip 时序 | `src/electron/renderer/dashboard/dashboard.js:6438-6505`（`previewTopologyNode`、`leaveTopologyNode`） | `pointerover` **立即**高亮 lineage；tooltip 冷延迟 **350ms**，刚关闭后 **500ms** 暖窗口内即时显示；`leaveTopologyNode` 仅在离开到非节点（`left && !entered`）时清除聚焦。 |
| 原生玻璃材质（Token Monitor 主进程） | `src/electron/macLiquidGlass.js:67`、`:175-181`、`:194-215`、`src/electron/renderer/glassRendering.js` | `set_subduedState: 1`（Regular 样式去聚焦提亮泛白层）、`setAppearance:`、`setTintColor:`；MyPulse 已在 `bridge.rs` 对应实现并保持不变（本轮日志确认 `respondsToSelector` 为真，`set_subduedState: 1` 已发送，未出现 `unsupported` 日志）。 |

### 12.2 专项核对：默认连线为什么“只有选中才显色”（回应本轮实时反馈）

**Token Monitor 源码设计（`dashboard.css:1386-1393`、`:1866-1875` + `dashboard.js:2774`）**：
- 未选中/未悬停（默认）：`stroke-opacity: 0.17`（普通）/ `0.22`（活跃）——即**不透明度较低、更通透**，但 **`stroke` 是纯色（工具色或这里的成员色）**，默认就有颜色（活跃线另有波导脉冲）。
- 悬停/选中关联线：`stroke-opacity: 0.86`（**不透明度升高、更实更亮**）、`stroke-width: 2.1px`；无关联连线 `<g>` `opacity: 0.12`（叠乘 `0.17 ≈ 0.02` 有效不透明度）。
- 因此“没选中更通透（透明度更高）、选中更实更亮（透明度更低）”的方向与 Token Monitor 源码**完全一致**，本轮实现严格为 `0.17/0.22 → 0.86`（`stroke-opacity` 数值 `0.17 → 0.86`）。

**为什么之前 App 里默认线条看起来像灰色、只有选中才显色**：
1. 用户当时屏幕上的 `MyPulse.app` 仍是 **Round 6 旧二进制**（改动前 PID 21364），尚未包含 Round 7 渲染器与色板。
2. Round 6 成员色板为自定义低饱和色（`#20B69E/#489FB5/#CC9276/#9382C8/#7298C6/#91A77C`），在 `0.17` alpha 叠到 `#121212` 背景后的理论像素色与色度（`max(R,G,B)-min(R,G,B)`）为：
   - `#91A77C` → 像素约 `(40,43,36)`，色度仅 **7**（肉眼等同灰线）；`#CC9276` → `(47,40,35)`，色度 12。
3. 同时 `8801` 上昨天启动的模拟器早已停止编排，设备大多离线/停止、会话 `updated_at` 过期，绝大多数连线无活跃脉冲。
4. **本轮修复**：成员色板换为 Token Monitor 原生 `fallbackModelColors` 6 色（dark 下 100% 原 hex 不掺灰）。在 `0.17` alpha 叠到 `#121212` 下各色像素色度达 **16–23**（例如 `#6ab4f0` → `(33,46,56)` 蓝调、 `#d97bc4` → `(52,36,48)` 粉调、`#f0d66a` → `(56,51,33)` 金调），未悬停即可清楚分辨颜色；悬停时同源颜色升到 `0.86` 并加粗到 `2.1px`。已在**新启动的真实模拟器（`http://127.0.0.1:8805`）+ 重新编译正式 Server 与正式 App** 上验证并启动替换给用户查看（见 §12.7）。

### 12.3 完整配色对照表（源码色值 + alpha/混合规则 + 实际使用位置）

| 角色/位置 | Token Monitor（来源） | MyPulse（本轮实际 computed/变量值） | 一致性说明 |
|---|---|---|---|
| 深/浅窗口底色（玻璃 tint `bg`） | dark `#121212`（`rgb(18,18,18)`）/ light `#ffffff` | `--glass-rgb: 18, 18, 18` / `255, 255, 255`；原生 `setTintColor:` α=`0.20`，`--glass-alpha: 0.35` | 完全一致（实测 computed） |
| 原生材质 body/shell 背景 | `transparent`（`styles.css:271-275`） | `html.native-liquid-glass body` 与 `.app` computed `rgba(0, 0, 0, 0)`，`box-shadow: none` | 完全一致（无双层 tint） |
| 主文字 `--text` | `#ecebe8` / `#1f1e1c` | `#ecebe8` / `#1f1e1c`（非悬停非折叠标题实测 `rgb(236,235,232)` / `rgb(31,30,28)`） | 完全一致 |
| 次级/辅助文字 `--muted` / `--readable-muted` | `#a3a19f` / `color-mix(in srgb, #a3a19f 78%, #ecebe8)`；浅 `#54524e` / 对应 mix | 同值；`--faint: rgba(163,161,159,0.72)`（浅 `rgba(84,82,78,0.72)`，MyPulse 辅助小字派生） | 主/次文字完全一致；`--faint` 为派生辅助色 |
| 交互 accent `--accent` | 单色 dark `#ecebe8` / light `#1f1e1c`（`--accent-rgb` 对应 `236,235,232` / `31,30,28`） | 相同（仅用于选中框 `.fg-selected`、focus outline、主按钮交互文字；**不再用于分类色条/分类圆点填充**） | 完全一致；修复了把单色 accent 当分类色导致白色区段的问题 |
| 语义色 `--success` / `--blue` / `--orange` / `--purple` / `--yellow` / `--red` | dark：`#b7ead4` / `rgb(115,189,245)` / `#f4a073` / `#b394f4` / `#f1d973` / `#f47788`；light：**仅 `--success` 变 `#18794e`**，其余与 dark 相同 | dark 全相同；light 本轮已把 `--yellow`/`--red` 从自行加深的 `#c9a227/#cf4457` 改回 `#f1d973/#f47788`，`--success` 为 `#18794e` | 与 `themeCssVarEntries()` 完全一致（纠正上一轮浅色过度覆盖） |
| 线条深度 alpha 变量 | `--line-alpha: 0.129`、`--line-strong-alpha: 0.238`、`--control-alpha: 0.049`（`dashboard.html` 实测） | 本轮已改为 `0.129 / 0.238 / 0.049` | 完全一致（纠正上一轮 `0.225/0.044`） |
| 卡片 `--dash-card-bg` / `--dash-card-border` / 圆角 | `light-dark(rgba(overlay,0.0208), rgba(overlay,0.0117))` / `light-dark(rgba(line,0.085), rgba(line,0.068))` / `14px`；流图节点卡 `transparent` + `var(--dash-card-border)` + `10px` | 同值（流图卡 `background: transparent`、边框 `var(--fg-card-border)`、`border-radius: 10px`） | 完全一致 |
| 活跃卡片边框与光晕 | `border-color: color-mix(in srgb, node-accent 34%, rgba(line-rgb,0.1))`；`box-shadow: 0 0 0 1px color-mix(node-accent 14%, transparent), 0 0 22px -13px color-mix(node-accent 44%, transparent)` | 同公式，参数名 `--node-accent` | 完全一致 |
| 成员身份色（身份映射） | TM 无“成员”概念，其分类兜底为 `fallbackModelColors`（`usageCharts.js:448`） | `PALETTE = ["#6ab4f0","#5fbf8a","#a57df0","#d97bc4","#f0d66a","#f06a7b"]`，`memberColor(memberId) = PALETTE[FNV1a(memberId) % 6]`（**Round 9 起改为实例级粘性无碰撞槽位分配，色板本身不变**，见 §14） | 同一成员跨刷新/设备/主题/Web/Desktop 恒定同一 canonical hex（实测 dark→light 切换 canonical 不变） |
| 线条/端口/边框/脉冲的同源显示色 | `displayColor`（dark `lum<42` 提亮；浅色 TM 不额外压暗） | `memberDisplayColor(id) = effectiveColor(memberColor(id))`：dark 走原样 `displayColor`（6 色全部原 hex 返回）；light 仅对 HSL 亮度封顶（**Round 7 为 `l=0.44`；Round 9 收紧为 `l=0.34`** 使 6 色（尤其金色/绿色）在浅色底均达 ≥3:1；**HSL 色相 h 与饱和度 s 完全不变**，实测最大色相偏差 **0.34°** 仅来自 8-bit 取整） | dark 与 TM 公式完全一致；浅色为满足浅色可读性最小亮度封顶，色相身份不变，且线条/端口/边框/脉冲使用同一 `ef.color`/`--node-accent` |
| 普通连接线 | `stroke = 纯色色板`，`stroke-opacity: 0.17` | `stroke = ef.color`（成员纯色），`stroke-opacity: 0.17` | 完全一致（机制） |
| 活跃连接线 | `stroke-opacity: 0.22`（首跳 TM 用 `topo-rail-neutral` 渐变因为 TM 设备端口为中性色） | `stroke-opacity: 0.22`，纯色 `memberDisplayColor` | 透明度一致；首跳渐变为业务适配差异（见 §12.11） |
| 悬停关联连接线 | `stroke-opacity: 0.86`、`stroke-width: 2.1px`，父 `<g>` `opacity: 1` | 同值（WebKit 与 Chromium computed 均实测 `2.1px`/`0.86`、`<g>` `1`） | 完全一致 |
| 悬停非关联连接线 | 父 `<g>` `opacity: 0.12`（叠乘 `path` `0.17` 或 `0.22`） | `.fg-link` `opacity: 0.12`；`stroke-opacity` 不被重复覆盖 | 完全一致（叠乘结构与 TM 相同：仅父 `<g>` `0.12`） |
| 普通端口（非 live） | `5.5px` 圆点，`1px` 边，border `light-dark(rgba(line,0.28), rgba(255,255,255,0.26))`，fill `light-dark(rgba(line,0.14), rgba(255,255,255,0.14))` | 逐字相同（实测 `border-color: rgba(255,255,255,0.26)`、`bg: rgba(255,255,255,0.14)`） | 完全一致 |
| 悬停/相关非 live 端口 | border `0.48` alpha、fill `0.28`（dark 另 `0.3`）alpha，180ms ease；**无 hover 缩放** | 本轮已去掉自加的 `scale(1.18)/scale(1.35)` hover 变换，只保留 TM 的 border/fill 提亮 | 完全一致（去掉了上一轮自加的缩放） |
| 活跃/live 端口 | `border-color` & `background` = `var(--node-accent)`，角色 keyframes 光晕峰值 `scale(1.36)`、`color-mix(node-accent 36%, #fff 64%)`、外圈 2px 26% 环 + 10px 1px 76% 光晕 | 逐字相同（全部 6 套 `fgPort*` keyframe 与 TM `topoPort*` 的 keyText/transform/opacity/background 实测 100% 相等） | 完全一致 |
| 成员身份色映射的浅色可辨识度 | 浅色 `--success: #18794e` 等 | 浅色下 6 个成员 `--node-accent` 为同 hue 的 `l<=0.44` 版本，纯白/浅玻璃上端口与活跃线清晰可辨 | 身份 hue 不变 |
| 顶部统计条/事件构成色段 | Token Monitor ribbon 按语义/工具色（`dash-token-swatch.kind-*`：`--blue`、`--success`、`--purple`、`--orange`、`--readable-muted`）或厂商色，**不用单色 `--accent` 填色块** | 桌面 `app.css` / `app.js` 所有 `.tone-*`（hero track、hero legend、`bk-compose` 事件构成、时间线 `.tl-dot`、活动 `.act-dot`）统一改用 `.tone-*` class 语义色：git=`--blue`、session=`--success`、worktree=`--violet`、repo=`--orange`、device=`--yellow`、github=`--red`、other=`--muted`；`.pill.mint` 改 `--success`；`.prow-bar.today` 与当前柱状高亮改 `--chart-bar` (`#6ab4f0`)；移除行内 `style="background:..."` 覆盖 | **白色区段已确认为误用单色 `--accent`（dark 为 `#ecebe8`）而非有意设计，现已消除**：实测深色 hero 段 `rgb(115,189,245)` / `rgb(183,234,212)` / `rgb(179,148,244)`，浅色 `rgb(115,189,245)` / `rgb(24,121,78)` / `rgb(119,87,207)`，无白/黑 accent 区段 |
| Liquid Glass 分段控件 `.seg` | `dashboard.css:293-401`、`:394-409`：底 `rgba(overlay,0.045)`、边 `rgba(line,0.085)`、active 底 `rgba(overlay,0.11~0.12)`，原生玻璃下胶囊 `border-radius: 999px` + `--liquid-glass-specular` | 桌面 `app.css` 补齐 `html.native-liquid-glass` 胶囊与 `--liquid-glass-specular` | 完全一致 |
| 原生 CSS 扫光渐变 | 边框 95deg：0–34% 透明 → 44% `node-accent` 55% → 50% `node-accent` 70% + 白 30% → 56% 55% → 66–100% 透明；sheen 105deg 50% `node-accent` 10% + `rgba(255,255,255,0.04)` | 逐字相同（computed `background-image` 实测数值一致） | 完全一致 |

### 12.4 连接线线宽、透明度、颜色对照（含 computed styles 实测）

**纠正上一轮报告的关键错误**：上一轮写“默认线宽 `1.3px` 与 Token Monitor 一致”**不准确**。Token Monitor 的 CSS `.topo-edge-base` **根本不声明 `stroke-width`**，宽度由 SVG `<path stroke-width="...">` 属性给出（`dashboard.js:2775`：`swNum = 1.15 + clamp(share,0,1)*0.85`，`sw = swNum.toFixed(2)`）。实测真实运行中 Token Monitor 的轨线 computed `stroke-width` 为 **`1.15px / 1.33px / 1.41px / 1.56px / 1.96px / 2px`**（区间 `1.15px–2.00px`）。`1.3px` 只是该区间内的一个值，不是默认固定值。本轮已移除 `.fg-rail` 的固定 `stroke-width: 1.3` 声明，改为与 TM 完全相同的**SVG presentation 属性 + 公式**，悬停 CSS `2.1px` 在级联中覆盖属性（移出后自动回到属性值，已实测验证）。

| 状态 | Token Monitor 源码 / 实测 | MyPulse Round 7 源码 / 实测（WebKit + Chromium） | 一致结论 |
|---|---|---|---|
| 默认普通轨线宽度 | `stroke-width` 属性 `1.15 + share*0.85`（实测 `1.15–2.00px`） | 同一公式写 `stroke-width` 属性；MyPulse 图协议无边级 token 数，link 权重取**结构性会话数**（与 active 状态无关），`share` 为源节点内结构权重占比（同 TM `share=weight/total` 分母模式）。实测 MyPulse 活跃与离线轨线分布约 `1.17px–2px`（WebKit `['1.17','1.35','1.51',...,'2px']`） | 公式、载体、范围完全一致；share 输入因协议无 token 数改用真实会话结构权重（见 §12.11） |
| 活跃连接线宽度 | `is-active` 只改 `stroke-opacity: 0.22`，**不因 active 加粗** | 完全相同：`is-active` 只改 `stroke-opacity` 到 `0.22`（普通与活跃同权重时宽度完全一致，不会因活跃单独变粗） | 完全一致 |
| 悬停关联连接线宽度/不透明度 | `stroke-width: 2.1px`、`stroke-opacity: 0.86`，父 `<g>` `opacity: 1` | `2.1px` / `0.86` / 父 `<g>` `1` | 完全一致（两端实测） |
| 悬停非关联连接线 | 父 `<g>` `opacity: 0.12`，宽度仍为其属性宽度（非 `2.1`） | `<g>` `opacity: 0.12`，`path` 宽度仍为原属性宽度 | 完全一致 |
| 轨线颜色 | 普通/非活跃也为工具纯色（实测 `rgb(13,200,165)`、`rgb(204,124,94)`），无灰混 | 所有成员连线（包括未活跃非悬停）为成员纯色（实测 `rgb(165,125,240)`、`rgb(240,106,123)`、`rgb(217,123,196)` 等） | 机制一致（色源按成员身份业务映射） |
| 悬停/移出过渡 | `stroke-opacity 180ms ease, stroke-width 180ms ease`；`<g>` `opacity 180ms ease` | 逐字相同 | 完全一致 |
| 普通/活跃/悬停透明度叠乘审计 | `path` 无 `opacity` 属性或样式（`opacity: 1`）；祖先无额外降透明度（默认 `g` 为 `1`）；`stroke-opacity` 用纯值不用 `color-mix` 二次弱化 | WebKit 与 Chromium 实测 `.fg-rail` `opacity: 1`、祖先容器 `opacity: 1`（默认状态）；`stroke` 为纯 hex 的 rgb 解析值（无 `color-mix` 灰色混合）；`stroke-opacity` 直接 `0.17/0.22/0.86` | 无重复叠乘、无灰色混合 |
| 离线/暂停/静默节点连线 | TM `.topo-edge-base` 默认 `0.17`（不因节点 offline 在 CSS 加 opacity） | 默认 `stroke-opacity: 0.17`；且后端 `workspace` 边在 `open_sessions>0` 时即使设备离线也会给 `active: true`（本轮实测线上 10 条），前端用真实执行态门控，**绝不让离在线设备上的静态连线冒活跃脉冲**（全离线场景注入 10 条 `active=true` 的 `workspace` 边仍实测 0 脉冲、0 `is-active`、canvas 像素 0） | 比直接盲信 `e.active` 更真实，且不会虚报活跃 |

### 12.5 贝塞尔曲线、端口与 SVG 渲染参数对照

| 项目 | Token Monitor | MyPulse Round 7（WebKit + Chromium 实测） | 结论 |
|---|---|---|---|
| 曲线方程 | 三次贝塞尔 `M p1 C (p1.x+dx, p1.y) (p2.x-dx, p2.y) p2` | 同（`pathD`） | 完全一致 |
| 控制点水平延伸 `dx` | `Math.max(24, (p2.x - p1.x) * 0.48)` | 逐字相同（62 条路径逐一比对 `d` 字符串：`mismatchesFromTMFormula = 0`） | 完全一致 |
| 坐标精度与切线 | `toFixed(1)` 拼接；控制点与起止点同 y（水平切线） | `toFixed(1)`；实测 `nonHorizontalTangentEndpoints = 0`（起终点切线严格水平，无硬折角） | 完全一致 |
| 曲线起点/终点 | 真实 DOM `[data-port]` 元素矩形中心（相对画布 `rect.left/top`） | `computePorts` 读取 `spaceEl.querySelectorAll("[data-port]")` 的真实矩形中心（含 `left/right: -3px` 与 `5.5px` 圆点产生的 `±0.25px` 偏移） | 完全一致（轨线端点落在圆点中心而非边框内侧） |
| 共享端口策略 | 每侧 1 个 `[data-port]`，多条边共用同一端口锚点 | 每节点每有连线的侧边最多 1 个 `.fg-port`（member 仅 out、session 仅 in、device/repo in+out；实测 `sharedPortViolations = 0`、`perLinkPortElements = 0`、标题前状态圆点 `0`） | 完全一致且符合共享端口约束 |
| 轨线与端口屏幕对齐误差 | TM 实测 `0/14` 端点误差 `<0.6px` | **Chromium**：普通端点经 `getScreenCTM` 实测最大误差 **`0.105px`**（展开 + 内部滚动 `180px` 后）；**Tauri WKWebView 实测**：真实运行 App 内最大误差 **`0.048px`**，测试大图滚动后 **`0.082px`** | 两端均亚像素精确衔接，无 WebKit/Chromium 差异偏差 |
| `viewBox` | `"0 0 round(rect.width) round(rect.height)"` | `"0 0 round(svgRect.width) round(svgRect.height)"`（去掉上一轮多余写入的 `width`/`height` HTML 属性） | 完全一致 |
| SVG CSS 几何与层级 | `.dash-topo-links, .dash-topo-beams { position:absolute; inset:0; width:100%; height:100%; pointer-events:none; overflow:hidden; z-index:1 }`；canvas 在 SVG 之后 DOM，同 z-index 1 使 canvas 绘于 SVG 之上；列 `z-index: 2` | `.fg-edges, .fg-beams` 同值；DOM 顺序 `svg` → `canvas` → `.fg-grid`（`z-index: 2`）；端口在卡片内 `z-index: 3` | 完全一致 |
| `stroke-linecap` / `stroke-linejoin` / `vector-effect` / `path opacity` | `round` / `miter`（默认）/ `none` / `1` | `round` / `miter` / `none` / `1`（WebKit 实测与 Chromium 相同） | 完全一致（不使用 `non-scaling-stroke`，1:1 映射） |
| 端口圆点几何与定位 | `width/height: 5.5px`、`border-radius: 50%`、`top: 50%`、`left/right: -3px`、`transform: translateY(-50%) scale(1)`、transition 只含 `background-color 180ms, border-color 180ms` | 逐字相同（WebKit 实测 `width: 5.5px`、`height: 5.5px`） | 完全一致 |

### 12.6 运行态边框动画与流向脉冲实现及参数对照

**6 种业务状态如何区分（均不降低整卡或标题 opacity；卡片恒 `opacity: 1`，仅悬停无关节点 `0.24`）**

| 业务状态 | 判定依据（只用现有真实字段，不伪造） | 卡片与端口表现 | 动效 |
|---|---|---|---|
| **正在执行** `executing` | 会话：`status === "active"` 且 `confidence === "observed"`（即后端 `graph.rs:362` 自身的 `fresh` 新鲜窗口判定，`runs.active` 同源条件）且所属设备不在线异常/停止/暂停/unknown；成员：`status==="working"` 且名下有执行中会话设备；设备：`status==="working"`、`!paused` 且有 `executing` 会话；项目：至少 1 个 `executing` 会话归属该项目 | 标题满色；会话右侧 `执行中`、成员/设备 `工作中`（`--success` 绿）；对应活跃侧端口 `.is-live`（成员色 `--node-accent`） | 边框 `fg-sweep-*` + sheen 扫光（多活跃成员项目走 `fgWorkspaceSweep` 多色边）、角色端口光晕闪烁、沿真实 lineage 的波导脉冲 |
| **近期活跃** `recent` | 会话 `status==="active"` 但 `confidence==="inferred"`（未在新鲜窗口内获服务端确认）；或成员/设备 `working` 但名下没有新鲜确认的执行会话 | 卡片 hairline 正常、**无 `is-active`、无扫光、无 live 端口**，右侧 muted 文字 `近期活跃` | 无扫光、无波导脉冲（严格不把“近期活跃”伪装成正在执行） |
| **在线** `idle` | 成员/设备 `status==="idle"`（在线心跳正常、无执行会话） | hairline 正常，右侧 faint `在线` | 无扫光、无脉冲，端口非 live 中性 |
| **静默** `stale` | 会话 `status==="stale"` 或设备 `status==="unknown"`（心跳超时未达离线） | 标题满色 `opacity:1`，右侧 faint `静默` | 无扫光、无脉冲 |
| **暂停** `paused` | 成员/设备 `status==="stopped"` 或设备 `detail.paused === true` | 边框 `rgba(line,0.045)`，右侧 faint `已暂停` | 无扫光、无脉冲 |
| **离线** `offline` | `status==="offline"` | 边框 `rgba(line,0.045)`，右侧 faint `离线`，标题恒 `#ecebe8`（dark） | 无扫光、无脉冲（即使后端 workspace 边误标 `active:true` 也不动） |
| 其他业务态 | `blocked` / `completed` | `受阻`（`--red`）/ 干净卡面无状态文字 | 均非执行态，不扫光、不脉冲 |

**沿真实关联关系的状态与脉冲传播**：
- 对每个 `executing` 会话 `S`（成员 `M`、设备 `D`、项目 `R`、工作树 `wsid`）：
  - 节点激活：`S`、所属设备 `D`、所属成员 `M`（有 ≥1 个执行设备才激活）、项目 `R`（有 ≥1 个执行会话才激活）。
  - 活跃连线（`.is-active` + 波导脉冲）：仅 3 段真实链路 `owns (M→D)`、`workspace (D→R)`、`runs (R→S)`。其中 `workspace` 边用 **`session.detail.workspace_id === edge.detail.workspace_id`** 精确匹配工作树（仅当会话无 `workspace_id` 时才回退 `(device, repo)` 对），彻底避免同设备同项目其他工作树或陈旧 `open_sessions` 计数造成假活跃（解决了旧版线上 `workspace` 边在离线设备上乱亮的问题）。
- **共享项目多运行成员（对应 Token Monitor `has-tool-gradient`）**：
  - 项目 `R` 若只有 1 种活跃成员色 → 单色 `fg-sweep-border` + `fg-sweep-sheen`（`fgSweepArrive`）；
  - 若有 `>1` 种活跃成员色（多成员共享项目同时执行）→ 采用 Token Monitor `hubsHtml` 的 `has-tool-gradient` 机制：`border-color: transparent; box-shadow: none`，渲染 `<span class="fg-workspace-border">`，`--workspace-gradient = linear-gradient(115deg, color-mix(in srgb, c1 54%, transparent), color-mix(in srgb, c2 54%, transparent), ...)`（按 memberId 排序保证跨刷新不洗牌），配 `topoWorkspaceSweep` 同款 mask 扫光与 `brightness(1.75) saturate(1.28)`。各成员自己的轨线、端口和波导仍严格用**各自身份色**，绝不混色串归属（实测悬停 `m1` 时 `badRunsCount = 0`）。

**运行态动态边框参数对照（直接移植 Token Monitor 机制，非重新发明）**：

| 参数 | Token Monitor | MyPulse Round 7 | 结论 |
|---|---|---|---|
| DOM 结构 | `.topo-sweep-border > .topo-sweep-gradient` + `.topo-sweep-sheen > .topo-sweep-gradient` | `.fg-sweep-border > .fg-sweep-gradient` + `.fg-sweep-sheen > .fg-sweep-gradient`（live fold 同样带 sweep；多色项目用 `.fg-workspace-border`） | 一致 |
| 扫光外框 mask | `inset:-1px; padding:1px; border-radius:inherit; z-index:2; -webkit-mask:...; -webkit-mask-composite:xor; mask:...; mask-composite:exclude` | 逐字相同（WebKit 实测 `mask-composite: exclude`、`-webkit-mask-composite: xor`、圆角 `10px`、`inset: -1px`、`padding: 1px`） | 完全一致 |
| 扫光宽度与缓动 | `.topo-sweep-gradient` `width: 280%`、`cubic-bezier(0.35, 0.05, 0.25, 1)`、`--topo-dur: 2.9s`、`fill-mode: both`、delay `var(--topo-phase-offset)`（sync 模式 0s） | 逐字相同（computed `2.9s` 与 `cubic-bezier(0.35, 0.05, 0.25, 1)` 实测一致） | 完全一致 |
| 角色窗口映射 | TM 4 段链 `device→hub→endpoint→subagent`：sweep `Emit(0–21%)` / `Pass(38–62%)` / `Arrive(84–100%)` / `Branch(30–50%)` | MyPulse 4 列映射同一 4 段链：`成员 = Emit`、`设备 = Pass(hub)`、`项目 = Arrive`、`会话 = Branch(subagent)`（12 套 `fg*` keyframe 与 TM `topo*` keyframe 的 `keyText/transform/opacity/maskPosition/background` 在浏览器 `CSSKeyframesRule` 解析后**12/12 完全相等**） | 完全一致且数学相位吻合 |
| 端口闪烁与脉冲到港/出发对齐 | `topoPortEmit` 峰 16%、`topoPortHubIn` 峰 38%、`topoPortHubOut` 峰 62%、`topoPortArrive` 峰 84%、`topoPortBranchOut` 峰 8%、`topoPortBranchIn` 峰 30% | 相同 keyframes 绑定到 `.fg-port-out/in`：成员 out=Emit(16%)、设备 in=HubIn(38%)、设备 out=HubOut(62%)、项目 in=Arrive(84%)、项目 out=BranchOut(8%≡1.08−1)、会话 in=BranchIn(30%≡1.30−1) | 与 hop delay `{0.16,0.62,1.08}` + `TRAVEL_END=0.22` 严丝合缝：16%、0.16+0.22=38%、62%、0.62+0.22=84%、1.08 mod 1=8%、1.08+0.22 mod 1=30% |
| 动画时钟 | `syncTopologyAnimationClock`：名字 `topo*` 的动画 `startTime = 0` | `syncFlowAnimationClock`：`fg*` 动画 `startTime = 0`（在节点更新/连线结构变化时调用，不在 hover 时重刷） | 一致 |
| 默认启用策略 | TM 默认 `reduceMotion: 'system'`（若 macOS「减弱动态效果」开启则关扫光） | 按本轮明确指令“**所有已有动画默认启用，不增加动画开关或显示设置**”：动画默认开启，仅显式 `html[data-reduce-motion="on"]` 退出；桌面 `app.js` 与共享 JS 的 `reduceMotion` 默认不再绑定 OS `prefers-reduced-motion` 媒体查询（本机 `defaults read com.apple.universalaccess reduceMotion` 实测为 `1`，若不解除默认绑定会导致扫光和波导在用户机器上永远不播放） | 按用户本轮显式要求默认全开启（保留显式属性无障碍退出） |

**流向脉冲（波导）参数对照**：

| 参数 | Token Monitor | MyPulse Round 7 | 结论 |
|---|---|---|---|
| 渲染引擎文件 | `dashboard/topologyBeams.js` | `vendor/topology-beams.js`（同步源 `shared/live-flow/vendor/topology-beams.js`），**正文逐字节等于 TM 源文件**（diff 验证仅多 8 行 MIT 头） | **直接复用原实现**（非相似仿制） |
| 脉冲长度/宽度 | `span = max(54, L*0.86) * waveLength(rate)`（`waveLength = 0.85 + 0.3*smoothstep(0,160,rate)`），`drawEdge` 四层描边宽度 `rail+7`、`rail+3.6`、`rail+1`、`max(1.25, rail*0.75)`，`rail = edge.width` | 同一 `topologyBeams.js` 原函数执行；`width` 传**该轨线的精确 `swNum`**（不再像上一轮硬编码 `1.5`） | 完全一致 |
| 脉冲亮度/能量与衰减 | `energy = waveEnergy(rate) = 0.82+0.3*smoothstep(...)`；`waveProfile(u) = sin(π·u^0.88)^1.65`；4 层 alpha：dark `0.06/0.13/0.5/0.95`（light `0.04/0.08/0.36/0.88`），前层向白/黑 crest 混色 `55%`（light `30%`） | 原引擎原逻辑执行 | 完全一致 |
| 脉冲颜色与模式 | `palette` 色带 + `ctx.globalCompositeOperation = dark ? 'lighter' : 'source-over'` | 单成员边传成员 `ef.color`（无多工具混色带），`dark` 用与 TM 相同的 `colorScheme !== 'light'` 判定；主题切换自动刷新（实测浅色脉冲正常绘制） | 一致（成员色源替代工具色） |
| 触发频率/速度/方向 | `--topo-dur`（2.9s）周期，每周期每边 `lp ∈ (0, 0.25)` 发射，`TRAVEL_END=0.22` 到港、`BEAM_END=0.25` 收尾，`cubic-bezier(0.32,0.04,0.22,1)` 缓动，`CREST_OFFSET = 0.5^(1/0.88)-0.5`，方向沿边 `p1→p2` 左→右；`msUntilNextWave` 在无脉冲的 75% 间隙 `setTimeout` 休眠 | 原引擎原逻辑；实测真实未暂停帧中波导像素数周期性 `0 → 12352 → 6030 → 0`（起搏与休眠间隙与 TM 完全一致） | 完全一致 |
| 路径采样 | `buildPathLut(p1,p2,steps=48)` 48 步弧长查找表 + 二分插值 `pointAt`（控制点 `dx=max(24,0.48*dx)` 与 SVG 完全一致） | 原引擎 `buildPathLut`，`p1`/`p2` 与 SVG 共用同一 `[data-port]` 锚点 | 完全一致 |
| 层级延迟 `delay` | `flowPhase + TOPOLOGY_HOP_DELAY`：`0.16 / 0.62 / 1.08`（默认 sync 模式 `flowPhase = 0`） | `HOP_DELAY = { owns: 0.16, workspace: 0.62, runs: 1.08 }`，sync 模式 phase `0` | 完全一致 |
| 多活跃路径并发 | 每条 active 边独立进入 renderer，`edges.map` 并发绘制；`paused: () => prefersReducedMotion() \|\| document.hidden`；`IntersectionObserver` 离屏暂停 | 原引擎并发策略；`paused: reduceMotion() \|\| document.hidden`；hover 不再调用 `beams.update`（`edgeAlpha` 每帧闭包读取 `focusState`，hover 时 0 LUT 重建，零卡顿） | 一致且性能更好 |
| 悬停叠加 | `edgeAlpha` 聚焦时：相关 `1`，**无关节点脉冲 `0.12`**（`dashboard.js:2857`） | 本轮把上一轮错误的 `0` 改回 **`0.12`**（轨线 `<g>` 同步 `0.12`） | 完全一致（纠正上一轮差异） |
| `rate`（速率） | `spec.edge.liveRate || 0` | MyPulse 图边协议无 `live_tok_per_sec`，传 `rate: 0`（`lengthScale=0.85`、`energy=0.82`），**不伪造 tok/s** | 诚实缺省，引擎公式一致 |

### 12.7 截图与视觉验收清单（`docs/assets/live-flow/r7/`）

> **截图性质如实说明**：macOS「屏幕录制」权限仍未授予（`CGPreflightScreenCaptureAccess() = False`，`screencapture` 返回 `could not create image from display`，此前 WKWebView `takeSnapshot` 也抛 NSException），因此：
> - **不包含**冒充真实 AppKit 原生窗口的 `screencapture` 像素图；
> - 下述截图为**真实 Token Monitor 源码/函数渲染结果**与 **MyPulse 真实共享渲染文件（及正式 Web Server 8805 实时页面 / 桌面端真实 `ui/` 文件）在 Chromium 中的页面渲染**（透明 WebView 底色用 `#121212` / `#ffffff` 玻璃底色呈现），原生玻璃参数、WebKit computed styles、SVG `getScreenCTM`、动画与 canvas 像素则在真实 Tauri WKWebView 进程中实测验证。

- **修改前（Round 6 `620a7f1`） / Token Monitor / 修改后（Round 7）三并排对比**：
  - `compare-r6-before-tm-r7-after-dark.png`（部分活跃·深色）
  - `compare-r6-before-tm-r7-after-offline.png`（全离线·深色，含注入假 active workspace 测试）
  - `compare-r6-before-tm-r7-after-light.png`（部分活跃·浅色）
  - `compare-tm-hover-mp-hover-session.png`（Token Monitor 会话悬停 vs MyPulse 会话悬停 + 350ms 冷延迟玻璃 tooltip）
- **动态同步与真实连续帧验证**：
  - `dynamic-sync-phases-tm-vs-mp.png`（4 组相同 `document` 时钟相位 12% / 38% / 64% / 86%：左列 Token Monitor，右列 MyPulse；两边 CSS 扫光、端口光晕与 Canvas 波导脉冲锁定同一相位绘制，相邻对比扫光角度、端口光晕位置与脉冲推进位置一致；各帧实测 beam 像素数见 `comparison-meta.json`）
  - `live-realtime-frames-mp.png`（**无任何暂停/override 的真实运行连续 6 帧**，跨约 2.1 秒墙钟时间：证明默认状态下动态边框扫光、端口脉冲与波导持续自然运动，无闪烁）
- **正式构建运行实景（真实 `mypulse-server` 8805 嵌入资源与 SSE 实时数据 / 桌面真实 `ui/` 文件）**：
  - `web-dashboard-live-full-dark.png`、`web-dashboard-live-dark.png`、`web-dashboard-live-hover-member-dark.png`、`web-dashboard-live-light.png`
  - `desktop-ui-overview-dark.png`、`desktop-ui-overview-light.png`（桌面完整 Overview 布局，验证顶部 hero track 白色区段已消除、原生材质外层透明、流向图嵌入效果）
- **关键业务场景高清图**：
  - `s04-single-exec-dark.png`（单个会话执行：仅 4 节点激活、3 条轨线活跃、6 个方向性端口 live，其余全部静态）
  - `s05-multi-exec-dark.png`（多会话并发执行）
  - `s14-large-scrolled-dark.png`（131 节点大图展开 + 内部纵向滚动 120px）
  - `before-r6-partial-hover-member-dark.png`（修改前 Round 6 悬停基准）
- **机器可读验收原始数据（随 PR 提交）**：`verification-chrome.json`（Chromium 14 场景全部 PASS + 贝塞尔/共享端口断言）、`verification-webkit.json`（真实 Tauri WKWebView 内嵌资源字节一致、computed styles、CTM 对齐、实时动画与 canvas 像素、悬停与确定性场景全部 PASS）、`verification-keyframes.json`（12 套 keyframes 与 TM 完全相等）。

### 12.8 动态效果验收结果（非仅静态截图）

1. **WebKit（真实 Tauri 进程 WKWebView 605.1.15）实测**：
   - 实时采样 10 次（间隔约 240ms）：`fg*` 运行中的 CSS 动画最多 **37** 个同时处于 `playState === 'running'`；扫光渐变 computed `opacity` 随时间出现 **8** 个不同取值，live 端口 `transform` 出现 **8** 种不同矩阵值（证明边框扫光与端口缩放光晕真实在动，非静态贴图）。
   - `.fg-beams` `<canvas>` 实时 `getImageData`：非透明脉冲像素峰值出现（抽样步长 4px 下 `846` 个样本点，约合数千像素），离线场景恒为 **`0`**。
   - WebKit `set_subduedState: 1`、`DarkAqua`/`Aqua` appearance 与 `0.20` tint 日志正常，窗口连续运行无崩溃（所有临时诊断桥代码在验证后已 100% 从源码移除，最终二进制经字节扫描确认不含 `MYPULSE_DIAG_R7` / `r7_diag_report` / `wk-req.json` 字符串）。
2. **Chromium（Chrome 160）实测**：
   - 未暂停真实时间采样：波导像素按周期发射与休眠间隙平滑变化（`0 → 12352 → 6030 → 0`），发射周期与 `2.9s` 周期、hop 延迟对齐。
   - 同步时钟相位锁定帧（§12.7 `dynamic-sync-phases-tm-vs-mp.png`）显示：hop1 发出瞬间成员 out 端口在 `16%` 峰值闪烁；hop1 crest 于 `38%` 抵达设备端口时 `fgPortHubIn` 峰值闪烁且设备 `fgSweepPass` 扫光进入窗口；hop2 `62%`/`84%` 与 hop3 `8%`/`30%` 同理精确衔接。
3. **悬停与恢复过渡**：悬停加粗/提亮为 `180ms ease` CSS transition，无布局抖动（`lineage` 只改属性/class，零卡片位移）；鼠标移出立即清除 `data-focus`（60ms 内测得 `focus: null`），300ms 后全部节点 `opacity: 1`、无残留 `2.1px` 轨线、tooltip 关闭。

### 12.9 共享组件同步机制回归测试结果（加固 + 负向测试）

重写 `scripts/sync_live_flow.py` 并新增 `tests/live_flow_sync/test_sync_live_flow.py`（stdlib `unittest`）与 `flow_graph_unit.test.js`（Node 内置 `node:test`）。主要机制：

- **显式目标清单，绝不字符串拼接路径**：`TARGETS` 显式列出 Web 与桌面的 `js/flow-graph.js`、`vendor/topology-beams.js`、`tokens.css`、`app.css` 共 8 个目标路径（彻底根除旧版 `replace("app.css", ...)` 把 `css/app.css` 变成 `css/js/flow-graph.js` 的 bug）。
- **绝不静默跳过**：目标文件或其父目录缺失时，`sync` 与 `--check` 都立即失败（退出码非 0）；`sync` 预检失败时**不会重建缺失的目标文件/目录来掩盖路径错误**。源 `shared/live-flow/` 文件缺失同样立即失败。
- **标记完整且唯一**：每个 `app.css` 中 `BEGIN` 和 `END` 必须各恰好出现 1 次且顺序正确；重复、缺失、END 在 BEGIN 前一律报错；首次无标记注入若遇到遗留 `.fg-*` 规则则拒绝注入，不再使用易残留孤儿的行扫描替换。
- **无标记外孤儿 `.fg-*`**：解析注释剥离后的 CSS（包含 `@media` 块内部），禁止任何非白名单 `.fg-*` 选择器或 `@keyframes fg*` 出现在标记块外（白名单仅 Web 的 `.flow-card.fullscreen .fg-root` 布局拉伸规则）。**已清理桌面 `app.css` 末尾 `@media (max-width: 1200px)` / `@media (max-width: 980px)` 里遗留的 6 行孤儿规则**（其中 `.fg-node { padding: 0 8px; height: 46px }` 和 `.fg-col-head { font-size: 9px ... }` 在窄窗口下覆盖共享卡片样式，是此前卡片内边距偏差的隐藏来源之一）。
- **逐字节一致与幂等**：`--check` 要求 `tokens.css` / `flow-graph.js` / `vendor/topology-beams.js` 与 `shared` 源逐字节相等，`app.css` 标记块与 `BEGIN\n{css.strip()}\nEND` 逐字节相等、且 `inject_css(text)` 再跑一遍零字节变化（幂等），并跨根比对 Web/Desktop 共享块哈希一致。
- **跨 worktree 发现安全边界**：不带 `--target` 时默认通过 `git worktree list --porcelain` 发现处于 live-flow 分支（`feat/live-flow-shared-visual`、`feat/desktop-live-flow-visual`、`main`）的 worktree 并全部检查（当前为 2 个根）；**绝不会触碰其他开发线 worktree（如 `feat/coding-activity`）**。
- **编译/打包守卫**：
  - Web `mypulse-server/src/dashboard.rs` 新增 Rust 单测，断言二进制 `include_str!` 嵌入的 `FLOW_JS/BEAMS_JS/TOKENS_CSS` 与 `shared/live-flow/` 源逐字节相等且 `app.css` 块精确一致；
  - 桌面 `crates/mypulse-desktop/tests/assets.rs` 新增同名 Rust 测试守卫 `ui/` 与 `shared/` 一致。

**测试结果**：
- Python 同步专项单测：**21/21 通过**（含 **15+ 负向场景**：tokens/JS/beams 漂移、块内 CSS 漂移、Round 4 路径错配回归模拟、目标文件缺失、目标目录改名、目标 `app.css` 删除、重复 BEGIN、缺失 END / 顺序倒置、块外顶层孤儿 `.fg-*`、**`@media` 内孤儿 `.fg-*`**、孤儿 `@keyframes fg`、无标记含遗留 `.fg` 拒绝注入、缺失源文件、跨 worktree 一端漂移）。每个负向场景都实测了 `--check` 退出码非 0 且错误信息指向对应原因，而不是只测正常情况。
- Node `node --test` 单元测试：**6/6 通过**（色板与 TM `fallbackModelColors` 一致、身份色跨刷新/顺序/主题恒定、dark 纯色显示色与 light 同 hue 显示色、`displayColor` 公式、`HOP_DELAY`、关键 CSS 参数与“非悬停不降低整卡 opacity”静态检查）。
- 真实仓库默认运行：`python3 scripts/sync_live_flow.py --check` → `roots=2` 全部通过；连续执行两次 `sync` 第二次输出 `(0 file(s) changed)`（幂等验证）。
- 编译产物内嵌资源与磁盘一致（双重验证）：
  - 正式 `mypulse-server` 8805 二进制通过 HTTP 提供 `/dashboard/app.css`、`tokens.css`、`js/flow-graph.js`、`vendor/topology-beams.js`、`app.js` 与磁盘文件 **5/5 逐字节相等**（`sha256` 记录）。
  - 在真实 Tauri `MyPulse.app` 的 WKWebView 内部通过 `fetch` 读取**运行二进制经 Tauri 协议内嵌提供**的 `js/flow-graph.js`、`css/tokens.css`、`css/app.css`、`vendor/topology-beams.js`、`js/app.js`，分块 base64 传回逐字节比对：**5/5 与磁盘及共享源逐字节相等**。

### 12.10 全量测试结果（GitHub Actions 保持删除，全部本地等价执行）

| 检查项 | 命令 / 方式 | 结果 |
|---|---|---|
| Rust 主仓格式化 | `cargo fmt --all -- --check` | 通过（0 diff） |
| Rust 主仓 clippy | `cargo clippy --workspace --all-targets -- -D warnings` | 通过（0 warning） |
| Schema 漂移 | `cargo run -q -p mypulse-protocol --bin export-schemas -- schemas/v1 --check` | 通过（`schemas up to date (42 files)`） |
| 跨语言 fixtures | `python3 tests/cross_language/validate_samples.py` | **20 fixtures, 20 schema branches, 0 failure(s)** |
| Rust workspace tests | `MYPULSE_CREDENTIAL_BACKEND=file cargo test --workspace` | 全部通过（`0 failed`，含新增 `dashboard::shared_live_flow_tests`） |
| 模拟器测试 | `python3 -m unittest discover -s tests/team_simulator -p "test_*.py"` | **17 tests OK** |
| 同步专项测试（Python） | `python3 -m unittest discover -s tests/live_flow_sync -p "test_*.py"` | **21 tests OK** |
| 共享逻辑 Node 单测 | `node --test tests/live_flow_sync/flow_graph_unit.test.js` | **6 tests pass** |
| 桌面端格式化 | `cargo +1.97.0 fmt -p mypulse-desktop -- --check` | 通过（本轮改动文件全部格式化） |
| 桌面端测试 | `MYPULSE_CREDENTIAL_BACKEND=file cargo +1.97.0 test -p mypulse-desktop` | 全部通过（lib 3 + integration `assets.rs` 4，含新增 `desktop_live_flow_assets_match_shared_source`） |
| 桌面端 clippy | `cargo +1.97.0 clippy -p mypulse-desktop --all-targets -- -D warnings` | 通过（顺手修复 `bridge.rs:262` 遗留的 `explicit_auto_deref` 一处 lint） |
| Web 端渲染与交互 | 正式 `mypulse-server`（8805 实时 SSE）在 Chromium 实测：默认/悬停成员/浅色 | 默认轨线 `0.17`/`0.22` 纯色、悬停 `2.1px`/`0.86`、无关 `0.24`、tooltip 显示、全标题满色、非悬停 opacity 全 `1` |
| 桌面 UI 完整 Overview | 桌面真实 `ui/index.html` + `app.css` + `app.js` + `flow-graph.js`（8805 真实状态数据）在 Chromium 深/浅主题实测 | hero 统计条无白色/黑色 accent 段、`.app` 与 `body` 原生模式透明、连线 `0.17`/`0.22`、light 下标题 `rgb(31,30,28)` |
| 成员路径归属 | 悬停成员/设备/项目/会话 + 共享项目隔离断言（Chromium + WebKit） | 跨成员 `runs` 串色数 **0**（`badRunsCount = 0`） |
| 活跃状态传播 | 单会话执行、多会话并发、近期活跃 vs 正在执行、全离线假 active 注入 | 全部按预期精确传播，无伪造运行状态 |
| 动态边框与脉冲 | WebKit 实时动画/像素 + Chromium 连续未暂停帧 + 同步相位对比图 | 运行中动画 37 个、扫光/端口随时间变值、波导像素周期性出现 |
| 深浅主题与悬停 | dark / light 及 dark→light 原地切换（MutationObserver 自动刷新） | canonical 身份色不变、light hue 偏差 `≤0.34°`、悬停 `0.24/1/0.86`、移出恢复 |

### 12.11 尚未完全一致的部分及具体原因（业务适配或协议客观限制）

1. **macOS 原生窗口含 AppKit 背景的像素级整窗截图**：缺少「屏幕录制」系统权限（`CGPreflightScreenCaptureAccess = false`），无法截出包含 `NSGlassEffectView` 层在内的整窗像素图。已用真实 WKWebView computed styles/CTM/动画像素实测 + 浏览器渲染对比替代，未把模拟底色图冒充原生窗口截图。
2. **成员身份色替代工具厂商色，且无 hop-1 `topo-rail-neutral` 渐变**：Token Monitor 连线色来自工具厂商色（Claude `#cc7c5e` 等），其设备端口为中性色 `rgba(overlay,0.45)` 所以首跳活跃线用中性→工具色渐变过渡。MyPulse 按核心业务要求保留“每成员一种稳定身份色”，成员端口本身即为成员色，因此首跳 `owns` 线也直接用同源成员纯色（避免线条端部中性而端口有色的不同源问题）。色板选 Token Monitor 的 `fallbackModelColors` 纯色，渲染/透明度/宽度机制与 TM 相同。
3. **结构会话数代替 token `share` 作为线宽输入**：Token Monitor `swNum = 1.15 + share*0.85` 的 `share` 来自 token 吞吐占比。MyPulse 图边协议不含 token 数，因此 `share` 改用真实、与活跃无关的**结构会话数占比**（保证同一连接在活跃前后线宽不变，粗细差异仅来自拓扑规模占比，绝不因“活跃”额外加粗）。
4. **脉冲 `rate = 0`（无 token 速率输入）**：协议无边级 `live_tok_per_sec`，按 Token Monitor 引擎原生 `rate=0` 基线（`lengthScale=0.85`、`energy=0.82`）运行，不伪造 tok/s。
5. **“正在执行”在协议粒度上的客观边界（重要，按用户要求明确记录缺失字段与建议）**：
   - 源码追踪确认：Claude Code / Codex 适配器的 `PreToolUse`、`PostToolUse`、`UserPromptSubmit`、`Notification`、`Stop` 只触发 `AdapterAction::Heartbeat`，而本地 `session::heartbeat`（`crates/mypulse-core/src/session.rs:665-684`）**只更新本地 `last_reported_at`、不产生协议事件**，因此服务端的 `sessions.updated_at` 只在 `session.started`、带语义字段的 `session.updated`（`has_semantic`）、`blocked`/`completed`/`stale` 时更新。
   - 所以**服务端现有字段无法区分**“某个工具/模型 turn 正在运行的亚分钟级瞬间”与“会话仍开放、近期有语义上报但当前正等待用户输入”的精确差别。Token Monitor 自身也是把 `running` 和 `waiting` 都归为 `isActive` 来驱动边框扫光与脉冲（`dashboardModel.js:1227`）。
   - 本轮做法：**不发明假状态**，而是严格采用后端自己定义的活跃判据（`status==="active" && confidence==="observed"`，即 `runs.active` 的 `status_open && fresh`）作为 `executing` 驱动动态边框与脉冲；对开放但超出新鲜窗口的 `active/inferred` 会话明确归为 `recent`（近期活跃）并**静态不扫光不脉冲**，再加上所属设备离线/停止/暂停/unknown 排除门控。这比后端裸 `workspace` 边 `active`（混入了陈旧 `open>0`）更准确。
   - **缺失字段与后续协议建议（需另开协议迭代，不在本轮视觉范围改协议）**：若要精确区分“turn 正在执行”与“等待输入”，需在协议中新增：
     1. `SessionPayload.turn_state`（枚举 `running_turn` / `waiting_input` / `idle_open`，由适配器把 `UserPromptSubmit`/`PreToolUse` 映射为 `running_turn`、`Stop`/`Notification` 映射为 `waiting_input` 上报）；
     2. `SessionPayload.last_heartbeat_at`（独立于语义 `updated_at` 的心跳时间戳，使服务端能看到 `PreToolUse`/`PostToolUse` 心跳而不覆盖语义步骤）；
     3. 可选 `SessionPayload.live_tok_per_sec` 或 `rate_hint`（用于驱动 Token Monitor `waveLength(rate)` / `waveEnergy(rate)` 的真实速率伸缩）。
6. **四列业务结构、单行精简卡片与折叠规则保持**：按第 6 节要求保留成员→设备→项目→工作会话四列、单行卡（`6px 11px` 内边距、`40px` 最小高度、11.5px/600 标题）、`fit-to-height` 折叠（初始折叠刚好放下保证居中的视图，点击“展开全部/更多”后在 `.fg-scroll` 内部纵向滚动）与成员归属精确 lineage；未改动折叠卡片无独立端口圆点的既有设计（fold 聚合边端点精确落在 fold 卡边缘中心，实测误差 `<0.35px`）。Token Monitor 默认卡为 `8px 11px` 两行 + mini-bar 卡（卡片边框、透明底、圆角、文字、阴影、transition 均一致，仅行结构与内边距保留上一轮已验收布局）。

### 12.12 PR #20 与 PR #21 依赖关系、合并顺序与冲突检查

- **当前分支栈关系**（`origin/main` 为 `a007fe9`）：
  - PR #19 `feat/dashboard-live-flow` → `main`（`MERGEABLE`）。`feat/dashboard-live-flow` 是 `origin/main` 的直接下游（`origin/main` 领先其 0 个提交）。PR #20 `feat/live-flow-shared-visual` 的 base 是 `feat/dashboard-live-flow`（stacked PR）。
  - PR #10 `feat/desktop-client` → `main`（`MERGEABLE`）。`feat/desktop-client` 从较早的 `main`（`3cae4e6`）分出，与 `origin/main` 双向各有 4 个提交（主仓 `main` 新增的是 PR #9 修复、#17 模拟器等文件，与桌面客户端目录基本正交）。PR #21 `feat/desktop-live-flow-visual` 的 base 是 `feat/desktop-client`。
- **为什么本 PR 不能让 PR #20/#21 互相覆盖共享组件**：
  - PR #20 只改 `shared/live-flow/`、`scripts/sync_live_flow.py`、`tests/live_flow_sync/`、`crates/mypulse-server/`、`THIRD-PARTY-NOTICES.md`、文档与 `r7` 截图，**完全不触碰 `crates/mypulse-desktop/`**。
  - PR #21 只改 `crates/mypulse-desktop/`（含 `ui/`、`bridge.rs` 1 行 lint、`tests/assets.rs`），加上 **与 PR #20 逐字节完全相同** 的 `shared/live-flow/*`、`scripts/sync_live_flow.py`、`tests/live_flow_sync/*` 新增文件；PR #21 **不触碰** `crates/mypulse-server/static/`（已清掉上一轮旧脚本误生成的未跟踪 `crates/mypulse-server/static/tokens.css`），也不修改 `THIRD-PARTY-NOTICES.md`。
  - 两个分支都删除 `.github/workflows/ci.yml`（同一文件同向删除，不冲突，合并后仍无 GitHub Actions）。
  - 因此两边对 `shared/live-flow`、同步脚本和同步测试的修改在 git 合并时是**同路径同内容 blob**（clean），非共享文件路径集合互不重叠。
- **推荐合并顺序**：
  1. 先合并基础 PR **#19（`feat/dashboard-live-flow` → `main`）** 与 **#10（`feat/desktop-client` → `main`）**（二者目录范围 `crates/mypulse-server` vs `crates/mypulse-desktop` 分离；若 GitHub 因 `feat/desktop-client` 与 `main` 分叉要求先 update branch，在 PR #10 上正常 merge `main` 即可）。
  2. 再将 PR #20 与 PR #21 的 base 切到 `main`（GitHub 在 base 分支合并删除后通常会自动 retarget，或手动改 base 为 `main`）。**PR #20 与 PR #21 彼此之间没有先后依赖**：推荐先合 **PR #20（Web + 共享源 + 同步工具）**，再合 **PR #21（桌面端）**，因为共享源已在 `main` 就位；即便反过来先合 PR #21 再合 PR #20，结果树也完全相同（下方 merge 仿真验证两种顺序均 0 冲突且合并后 `--check` 全部通过）。
  3. 合并完成后在 `main` 上执行 `python3 scripts/sync_live_flow.py --check`：由于合并后的 `main` 同时拥有 `crates/mypulse-server/src/graph.rs` 和 `crates/mypulse-desktop/ui/index.html`，`--check` 会自动按 `all` 范围检查同一仓库内的全部 **8 个共享目标**，确保没有任一一端被旧文件覆盖。

- **实测合并仿真结果（git `merge-tree` 与临时 detached worktree 真实 `git merge`，不触碰任何真实分支）**：
  - `PR20` 相对自身 base（`feat/dashboard-live-flow`）：`git merge-tree` **rc = 0，0 冲突**。
  - `PR21` 相对自身 base（`feat/desktop-client`）：`git merge-tree` **rc = 0，0 冲突**。
  - 直接把 `PR20` head 与 `PR21` head 合并（merge-base `3cae4e6`）会出现 **5 个冲突文件**：`THIRD-PARTY-NOTICES.md`、`crates/mypulse-server/src/dashboard.rs`、`crates/mypulse-server/src/routes.rs`、`crates/mypulse-server/static/app.js`、`crates/mypulse-server/static/index.html` —— **与直接合并两个上游基线分支 `feat/dashboard-live-flow` 和 `feat/desktop-client` 得到的冲突文件集合 100% 相同**。这 5 个冲突全部继承自上游 PR #10 与 PR #19 的分叉；PR #21 自身 diff **完全不触碰**这 5 个文件中的任何一个，PR #20 在 `dashboard.rs` 也仅追加独立 `#[cfg(test)]` 模块。
  - 在临时 detached worktree 按真实顺序执行 `git merge`：合并基线 PR #19 与 PR #10 并解决这 5 个基线冲突后，再合并 PR #20 → **rc = 0**、再合并 PR #21 → **rc = 0**；反向先合 PR #21 再合 PR #20 同样 **全部 rc = 0**。
  - **顺序无关性证明**：先 PR20 后 PR21 与先 PR21 后 PR20 得到的最终 git tree hash **完全相同**（均为 `5287a60276d4c280d69a132646fc53f3f12c2c55`）。
  - 将该合并后最终树导出为非 git 归档（单仓库 checkout），运行 `python3 scripts/sync_live_flow.py --repo-root <归档> --check`：单根 `auto` 自动识别同时具备 server 与 desktop → 检查全部 **8 个目标**逐字节一致，**退出码 0 通过**；`.github/workflows/ci.yml` 在最终合并树中**不存在**（CI 保持删除）。

---

## 13. Round 8 — 字体清晰度、信息密度与实时流向原生滚动精简（关联 Issue #22，独立 PR，暂不合并）

> - 基线：最新 `origin/main` = `7a5b2da`（PR #10/#19/#20/#21 全部合并后的稳定视觉基线）。
> - 分支与 worktree：`refactor/live-flow-typography-density` @ `/Users/cylenlc/work/MyPulse-typography`（独立 worktree，未触碰 `main` 工作区与 `feat/coding-activity` 开发线 D）。
> - 变更边界：**Rust `src/` 与后端协议零改动**；只修改 `shared/live-flow/`（JS/CSS）、两端 `app.css` 的 `.nav-item` 与面板标题规则、同步脚本的分支发现规则及对应测试。Issue #22 采用 `Refs #22` 关联（本 PR 覆盖字号/字重/透明度文字层级与流向密度部分，#22 中“执行路径颜色一致性规范”等更广议题仍留后续单独迭代）。
> - GitHub Actions：`.github/` 在分支上不存在，推送未触发任何 Actions run，保持删除不变。

### 13.1 真实运行环境字体与缩放诊断（Electron vs Tauri WKWebView vs main）

诊断手段：在真实 Token Monitor Electron（`--remote-debugging-port` 连接 dashboard 窗口）与真实 Tauri `MyPulse.app` 的 WKWebView（临时环境变量门控 IPC 诊断桥，**验收后已 100% 还原 `main.rs` 并重新编译正式 release 二进制，经二进制字节扫描确认不含任何诊断标记**）中采集 `getComputedStyle`、`getBoundingClientRect`、字体宽度匹配、祖先 `transform`/`zoom` 与样式表规则。

| 检查项 | Token Monitor 真实 Electron | MyPulse `main` 真实 WKWebView（优化前） | 本轮优化后（真实 WebKit / Chromium 实测） |
|---|---|---|---|
| UA / 引擎 | Electron Chromium | `AppleWebKit/605.1.15`（Tauri WKWebView） | 同左（同一引擎） |
| `font-family` 栈 | `-apple-system, "system-ui", "Segoe UI", Roboto, sans-serif` | `-apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, sans-serif` | 完全保持 Token Monitor 体系不变 |
| 西文/中文实际字体 | 西文 `BlinkMacSystemFont`（SF Pro），中文 `-apple-system` 系统回退（苹方）——字形宽度匹配误差 `0px` | 西文 `-apple-system`（SF Pro），中文系统苹方回退（误差 `0px`） | 同左（字体族完全未变，不涉及回退切换） |
| `devicePixelRatio` / `visualViewport.scale` | `2` / `1` | `2` / `1`（系统屏 `1728×1117` Retina，`matchMedia('(resolution: 2dppx)') = true`） | `2` / `1` |
| WebView / 全局缩放 | `zoom: 1`（body 与 html） | `zoom: 1`，根 `font-size: 16px`（无 text zoom），无 `body` transform | `zoom: 1`、根 `16px`、无全局 zoom/scale |
| 字体平滑与抗锯齿 | `-webkit-font-smoothing: antialiased`、`text-rendering: auto` | `antialiased`、`auto` | 保持 `antialiased`、`auto`；未使用 `text-shadow`、`-webkit-text-stroke` 或任何 transform scale |
| 节点/标题祖先 transform（稳态） | 0 个（仅端口自身 `translateY(-50%)`） | 稳态 0 个（SSE 触发的 300ms FLIP 平移期间卡片短暂 `translate`，播完归位 `none`） | 同左（保留 TM FLIP，稳态 `transform: none`） |
| 节点主标题 | `11.5px / 600`（行高 normal ≈ `13.5px`），`color rgb(236,235,232)`，`opacity 1` | `calc(11.5px * 1)` = `11.5px`，`line-height: 14.95px`（非整数行高），`font-weight 600` | **`13px` / `600` / `line-height: 18px` / `letter-spacing: 0`**，`color: var(--text)`，`opacity: 1` |
| 节点状态文字 `.fg-state` | 卡片值 `.topo-node-val` 与副标题 `.topo-node-sub` `10px / 400`（`--readable-muted`） | **`10px` / `500`**，`letter-spacing: 0.1px`；非活跃用 `--fg-faint`（alpha `0.72`） | **`11.5px`**，`line-height: 16px`，`letter-spacing: 0`；live `500`，近期活跃/非活跃 `400`（**用字重区分层级而非透明度**），muted 用实色 `--muted` / `--fg-muted`，`opacity: 1` |
| 列标题 `.fg-col-head` | `9.5px / 600` + `0.76px` 字距 + `opacity: 0.72` | 同 TM：`9.5px` + `0.76px` 字距 + `opacity: 0.72` + `text-transform: uppercase`（中文松散发灰） | **`12px` / `500`** / `line-height: 16px` / `letter-spacing: 0` / `color: var(--fg-muted)` / **`opacity: 1`** / `text-transform: none` |
| 列数量 `.fg-col-n` | 继承列头 `9.5px` 并受父级 `0.72` 透明层影响 | `9.5px` monospace，`rgba(163,161,159,0.72)` 且父级再乘 `0.72`（双重变暗） | **`12px` / `500`** / `line-height: 16px` / `color: var(--fg-muted)` / `opacity: 1` / `tabular-nums` |
| 卡片计数 `.fg-num` | — | `11px` mono / `600` / **`opacity: 0.9`** | `12px / 500` / `line-height: 16px` / **`opacity: 1`** / `var(--fg-muted)` |
| 节点图标 | `10px` 工具标识 | `14px × 14px` | 保持 **`14px`**（试验目标一致） |
| 面板标题 | — | 桌面 `.card-title` `12px / 600` 且 **`opacity: 0.92`**；Web `.card-head h2` `12px / 600`、`opacity: 0.92`、`color: var(--muted)` 且存在**重复的 `font-weight` 与 `letter-spacing` 声明**（旧 CSS 冗余） | 桌面 `.card-title` 与 Web `.card-head h2` 统一 **`14px` / `600`** / `line-height: 20px` / `color: var(--text)` / **`opacity: 1`**，清理 Web 重复属性 |
| 侧边栏导航 `.nav-item` | — | `11.5px / 500`（两端） | **`13px` / `500`**（桌面高度 `30px → 32px` 适配 13px 字高） |

**字体发虚的真实根因（机制层面，非主观审美补偿）**：
1. 元素上的 `opacity < 1`（`0.72` / `0.9` / `0.92`）迫使 WebKit 创建离屏 alpha 合成层，抗锯齿变虚且叠加时二次衰减；本轮全部改为 `opacity: 1` + 明确的前景/次级文字 `color`。
2. 非整数行高 `14.95px` 与半像素字号下汉字笔画细；改用整数 `13px` 字号配 `18px` 行高。
3. `9.5px` 小字号叠 `0.76px`（`0.08em`）宽字距使中文列标题笔画稀疏散开。

### 13.2 降低实时流向信息密度与会话语义（协议核对结果）

**协议源码核对**（`crates/mypulse-protocol/src/events.rs:218-240`、`crates/mypulse-server/src/graph.rs:326-365`、`projection.rs:1783-1798`）：
- `SessionStatus` 仅有 `Active | Blocked | Completed | Stale` 四种；`SessionStatus::is_open()` **只对 `Active | Blocked` 返回 `true`**（`projection.rs` 仅对 `Completed` 写入 `ended_at` 完成时间，对 `Stale` 产生“会话已过期（近期无活动）”事件、后端 `is_open()` 同样判 `false`）。
- 而“暂停（`paused` / `stopped`）”“离线（`offline`）”“静默（成员/设备 `unknown` 心跳静默或 `confidence: stale`）”属于**成员/设备侧状态**：一个设备即使离线、暂停或心跳静默，它上面 `status === "active" | "blocked"` 的会话在协议里依然是**开放会话**。
- 因此本轮**严格以 `n.status === "active" || n.status === "blocked"` 作为“开放会话”判据**（导出纯函数 `MyPulseFlowGraph.isOpenSession`）：
  - **绝不**把处于离线、暂停或心跳静默设备上的开放会话当成“已结束”剔除（实测全部保留，右侧如实显示 `近期活跃` 且不亮执行扫光）。
  - 排除 `completed`（已结束）与后端判为非开放的守护进程过期 `stale`（非 `is_open`）会话，不再混入实时流向。历史会话继续在现有活动/记录页查看（本轮未改后端协议）。
- **展示优先级（确定性排序，同输入不抖动）**：
  1. **正在执行**（`sessionExec`：open `active` 且 `confidence === "observed"` 且设备非离线/暂停/静默，严格沿用 `main` 已验收的真实执行判据，绝不伪造执行态）→ 序号 `0`；
  2. **近期活跃且仍开放**（开放 `active` 但不在执行新鲜窗口内）→ 序号 `1`；
  3. **其他符合实时展示条件的开放会话**（如开放 `blocked` 受阻会话）→ 序号 `2`。
  - 同级内按项目 → 成员 → 设备重心与标题稳定排序，不用历史顺序覆盖优先级。
- **数量限制**：成员、设备、项目**全部取消硬性数量上限与按父节点折叠**（实测单成员 8 台设备全量列出、无折叠卡、列头计数为真实总数 `10`）。工作会话只按上述开放条件过滤，不设人为截断上限。

### 13.3 移除显式折叠，改为原生单容器纵向滚动

**已删除的 UI 与代码**（已用正则扫描确认 JS/CSS 零残留）：
- `+N` 折叠节点（`foldList`、`columnCap`、`groupNodes`、`groupMeta`、`collapsedCount`、`fg-fold`、`edge:agg:` 聚合连线与 `.fg-rail.is-agg` 虚线样式）。
- 「展开全部 / 展开更多 / 收起」按钮（`expand-all`、`collapse-all`、`colQuota`、`expanded`、`updateFoldButton`、`.fg-linkbtn` 等）。
- 右下角冗余节点总数（`.fg-foot`、`.fg-foot-count`、`.fg-foot` 整行 DOM 与 CSS，连同多出的一行垂直占位一并释放给流图）。
- 折叠专用的状态文字、`onNodeEnter`/`activateNode` 折叠分支与 `lineageForNode` 的 `group` 分支。

**滚动与布局机制（实测验证）**：
- **单一滚动坐标系**：`.fg-scroll` 是唯一 `overflow-y: auto` 容器，四列、SVG `.fg-edges`、Canvas `.fg-beams` 均在 `.fg-space` 内；`.fg-col` 与 `.fg-col-list` 强制 `overflow: visible`（断言计算样式为 `visible`，禁止各列独立滚动）。支持鼠标滚轮与触控板自然滚动（`-webkit-overflow-scrolling: touch`、`overscroll-behavior: contain`），无任何画布缩放、拖拽平移或新增设置项。
- **视口与居中规则**：`.fg-root` 高度 `clamp(400px, 50vh, 520px)` 随窗口自适应（在 1280×820 默认窗口下 `50vh = 410px`，配合 `50px` 卡高 + `10px` 间距自然放下约 5–6 张会话卡且 6 张完整可见；实测窗口变大至可用上限 `1600×1021` 时 `50vh = 510.5px`、小窗口 `1040×680` 时 `400px`）。采用 `.fg-grid { align-content: center }` + `.fg-col-block { margin: 0 }`：**内容未超出视口时四列整体垂直居中且四列列标题严格共线**（稀疏小图实测上留白 ~`164px`、下留白 ~`170px` 对称，`canScroll = false`）；**内容超出视口时四列列头在同一顶线对齐、整块画布自然纵向滚动**，短列不再漂浮到长列中间。
- **滚动条风格**：保持原生低干扰细滚动条（`scrollbar-width: thin`、`8px` 透明轨道 + 半透明圆角滑块），网格右侧内边距 `10px` 避免列数量贴到滑块。
- **SSE/实时刷新滚动位置保持**：`.fg-scroll` 设置 `overflow-anchor: none` 阻止浏览器自动锚定跳变；`renderColumnsDom` 在 DOM 更新前记录 `scrollTop`、设置 `minHeight` 后立即恢复，并在下一帧 `measureAndDraw` 再次兜底恢复一次（`restoreScrollTop` 单次消费，绝不覆盖用户后续手动滚动）。
  - 真实 WebKit 实测：滚到 `scrollTop = 3600` 后连续 8 次 SSE 模拟刷新（间隔 110ms），整个过程中 `scrollTop` 最小值与最大值**全程精确为 `3600`**（0 偏差）。
  - Chromium 实测：滚到 `1900` 连续 8 次刷新采样 16 次全部为 `1900`；随后用户手动滚到 `2450` 再连刷 4 次也保持 `2450`（不会把用户拽回旧位置）。
- **端口与曲线锚点（滚动与虚拟窗口下不失真）**：
  - 连线 `d` 与 `[data-port]` 测量均以 `svg`/`gridEl` 坐标为基准，滚动偏移自然抵消；`computePorts` 只查询 `gridEl`（排除 FLIP ghost 上的 `data-port` 干扰）。
  - 三次贝塞尔两端控制点与起终点同 `y`（曲线 `y` 严格介于两端点 `y` 之间），因此窗口化只绘制已挂载端点的曲线时，视口外未挂载的曲线**数学上不可能进入可视区域**，无断线。
  - 实测滚动后 `getScreenCTM` 屏幕坐标对齐最大误差：**WebKit `0.025px`、Chromium `0.041px`**。滚动后悬停仍为 `2.1px / 0.86`、无关节点 `0.24`、tooltip 正常显示、动画持续运行（实测滚动态下 162 个动画 `running`）。

### 13.4 大列表渲染性能（不挂载数千历史会话，开放会话窗口化）

- **历史会话零挂载**：先过滤再构建 `colItems`，历史会话不创建 DOM。实测注入 **2500 条 `completed` + 500 条 `stale`（共 3000 条非开放历史）+ 9 条开放会话**：实时流只挂载 **9 张**会话卡、列头计数为 `9`，根容器内总 DOM 元素仅约 **243 个**（`< 400` 断言通过）。
- **开放会话窗口化（单滚动容器内虚拟窗口）**：单列条目 `> 48` 时只挂载可视区 + 上下各 10 张 overscan 卡片；上下占位使用 `<div class="fg-virt-spacer">`（`display: none` 时不产生 flex gap；显示时高度精确补偿 `row-gap`：`H = n*60 - 10`），使浏览器原生排版把每张卡片放在精确的逻辑偏移处，**列表总高度与全量未窗口化时逐像素相等**（滚动条比例准确、拖动不跳）。实测 **324 个开放会话**：
  - 顶部时只挂载 `17` 张会话卡（总计约 625 个流图内部 DOM 元素），滚动中间位置挂载约 `27` 张；列头数量始终显示真实总数 `324`。
  - 总滚动高度 `19470px` 与公式 `324*60 - 10 + 头/内边距` 精确吻合。
- **波导 Canvas 纹理尺寸保护**：正常高度（`layoutH ≤ 2400px`）下 Canvas 与 Token Monitor 原版完全相同（`top`/`height` 内联清空，CSS `100%` 铺满 `.fg-space`）；仅在超大会话列表导致舞台高于 `2400px` 时，Canvas 使用有界滑动窗口（高度 ≤ `2×视口` 且 ≤ `2400px`，绘制坐标减去 `beamBaseY`），避免数千像素高的 Canvas 超出 GPU 纹理上限或内存膨胀。`topology-beams.js` 引擎文件本身**未改一字节**（哈希仍为 `ba5d9ba99cfb`）。

### 13.5 严格保护项核查（第 4 节清单逐项确认未改）

| 保护项 | 本轮状态 |
|---|---|
| 原生 Liquid Glass 材质、窗口背景与 tint 参数 | 未改 Rust `bridge.rs` / `tauri.conf.json`；运行日志确认 `glass appearance=DarkAqua tint=#121212@0.20`、`body`/`.app` 透明、SSE 正常连接 |
| 深浅主题基础 Design Tokens | `shared/live-flow/tokens.css` 零改动（同步哈希仍为 `8a2b75af1b46`） |
| 卡片圆角、基础边框与透明背景 | `border-radius: 10px`、`1px solid var(--fg-card-border)`、`background: transparent` 原样保留 |
| 贝塞尔控制点 `dx = max(24, (p2.x-p1.x)*0.48)` | `pathD` 函数逐字未改 |
| 连线线宽与透明度公式 | `swNum = 1.15 + share*0.85`（仅权重计数改为按开放会话 O(1) 统计，公式不变）；`stroke-opacity` `0.17` / `0.22` / 悬停 `0.86` 与父 `<g>` `0.12` 未改 |
| 共享端口尺寸与锚点 | `5.5px`、`left/right: -3px`、`top: 50%`、每侧最多 1 个共享端口未改 |
| 悬停聚焦机制 | `pointerover` 立即 lineage、`350ms` 冷延迟 / `500ms` 暖窗口 tooltip、`pointerout` 按 `relatedTarget` 离开判定全部未改 |
| 动态边框扫光 / `topology-beams` / 动画时序缓动 | `SWEEP_HTML`、所有 `fgSweep*`/`fgPort*`/`fgWorkspaceSweep` keyframes、`--topo-dur: 2.9s`、`cubic-bezier(0.35, 0.05, 0.25, 1)` 及 `vendor/topology-beams.js` **全部零改动** |

### 13.6 截图与运行验收清单（`docs/assets/live-flow/r8/`）

> **截图性质如实说明**：macOS「屏幕录制」系统权限仍未授予（`CGPreflightScreenCaptureAccess() = False`），无法获取含原生 AppKit 玻璃层的真实整窗截图。下列并排像素图为在相同视口（`1280×820 @2x`）、相同 `devicePixelRatio=2`、相同主题与**完全相同确定性 graph JSON** 下，用 `origin/main` (`7a5b2da`) 固化静态文件与本轮共享文件分别在 Chromium 渲染的结果（玻璃底色 `#121212` / `#ffffff`），其中 Token Monitor 对照图来自**真实运行的 Token Monitor Electron 进程 CDP 截图**（裁剪其流图卡片区域，明确标注 TM 业务列结构差异）；字体与动态参数在**真实 Tauri WKWebView 进程**与真实 Electron 中单独实测。未将模拟背景图冒充原生窗口截图。

- `compare-before-tm-after-dark.png`：当前 `main` / Token Monitor 真实 Electron / 本轮优化后（深色三并排）。
- `compare-scenarios-before-after.png`：5 类场景（全离线、部分执行、全部活跃、单成员多设备、多成员共享项目）修改前后 2×5 对比。
- `compare-density-and-window-sizes.png`：大量开放会话、大量历史会话、小窗口 `1024×680`、大窗口 `1680×1080` 修改前后对比。
- `compare-light-before-tm-after.png`：浅色三并排对比。
- `compare-desktop-overview-dark-before-after.png`：桌面完整 Overview 修改前后对比（含侧边栏与面板标题）。
- `scroll-hover-lineage-evidence.png`：滚动前悬停、滚动后视口、连续 SSE 刷新保持位置后再次悬停 4 帧证据。
- `live-web-dashboard-after-dark.png`：由本分支**正式 release `mypulse-server` 进程**（PID 在 8805 上经 `proc_pidpath` 核验为本 worktree 二进制）提供的实时 Web Dashboard 页面浏览器截图。
- 机器可读验收 JSON：`verification-webkit.json`（真实 Tauri WKWebView 13 项全部 PASS）、`verification-browser.json`（Chromium 场景全部 PASS）。
- 标题截断检查：完整桌面 Overview 同数据实测截断会话标题数 `before 0/8（含折叠隐藏大量会话）` → `after 0/10`；单卡内放不下的超长描述保留单行省略号并通过悬停玻璃 tooltip 完整展示标题与分支。

### 13.7 全量测试与同步结果

- `python3 scripts/sync_live_flow.py --check`（不带参数默认运行）：**通过**（`scope=auto` 在本 worktree 自动识别双端共 8 个目标；Web 与桌面 `flow-graph.js`、`tokens.css`、`vendor/topology-beams.js` 及 `app.css` 标记块逐字节一致，标记外无孤儿 `.fg-*`）。
  - 顺带修复了同步脚本 `FLOW_WORKTREE_BRANCHES` 硬编码 `"main"` 与已删除分支名的问题：由于 git 不允许两个 worktree 检出同一分支，`"main"` 在 `main` 内运行时永不匹配，只会在未合并功能分支内运行时错误匹配合并前的 `main` worktree，导致跨分支误报甚至同步覆盖 `main` 工作区。现改为按 live-flow 分支前缀匹配并新增负向单测，默认检查只作用于当前分支工作流，绝不污染 `main`。
- `cargo +1.97.0 fmt --all -- --check`：通过。
- `cargo +1.97.0 clippy --workspace --all-targets -- -D warnings`：通过（0 warning）。
- Schema 检查：`schemas up to date (42 files)`；跨语言 fixtures：`20 fixtures, 20 schema branches, 0 failure(s)`。
- `cargo test --workspace`：**120 个测试全部通过，0 失败**。
- 同步 Python 测试（含负向与新增分支发现测试）：**22 项 OK**；Node `node --test`：**9 项通过**（新增 `isOpenSession` 协议语义、`sessionPriorityRank`、字体/透明度/50px 卡高/原生滚动/零折叠残留/CSS-JS 步长一致断言）；模拟器 Python 测试：**17 项 OK**；5 个 JS 文件 `node --check` 语法检查通过。
- **编译产物验证（非浏览器预览或磁盘推断）**：
  1. 在真实 Tauri `MyPulse.app` 的 WKWebView 内对 Tauri 协议内嵌的 6 个文件（`js/flow-graph.js`、`css/tokens.css`、`css/app.css`、`vendor/topology-beams.js`、`js/app.js`、`shared/mypulse-shared.js`）执行 `fetch` 并分块 base64 回传，与磁盘及 `shared/` 源 **6/6 逐字节相等**。
  2. 用本 worktree 干净 release 重新组装并重签（`codesign --verify --deep --strict` 通过）的正式 `MyPulse.app` 经 `open` 启动，确认唯一运行进程来自该 bundle；二进制字节扫描确认不含任何临时诊断标记。
  3. 本 worktree 干净 release `mypulse-server` 在 8805 运行，HTTP 输出 6 个静态资源与磁盘逐字节相等；实时 Web Dashboard 在浏览器实测为 `13px/600` 标题、`50px` 卡高、0 折叠与底部控件、`14px/600` 面板标题、`13px/500` 导航。

### 13.8 供人工验收的运行环境

- 桌面 App：本分支干净 release 重签的 `/Users/cylenlc/work/MyPulse-typography/target/release/bundle/macos/MyPulse.app`（已启动在前台）。
- 实时模拟器：`http://127.0.0.1:8805/dashboard`（workdir `/tmp/mpsim-r8`，场景 `collaborative`）。停止命令：`python3 scripts/simulate_team.py stop --workdir /tmp/mpsim-r8`。

## 14. Round 9 — 成员配色槽位分配与执行路径颜色一致性（PR #23 追加提交，暂不合并）

### 14.1 现状核对与问题复现（真实模拟器 5 名成员）

沿用 Token Monitor 原生 6 色板 `PALETTE = ["#6ab4f0","#5fbf8a","#a57df0","#d97bc4","#f0d66a","#f06a7b"]`，**未新增/改设任何色值**。对当前模拟器真实 5 名成员实测发现两类严重问题：

| 成员（真实 `member_id`） | 修复前：成员/设备/连线色（裸 id 哈希） | 修复前：工作会话卡色（`"member:"` 前缀哈希） | 问题 |
|---|---|---|---|
| Alice `mem_c74672cf937f` | `#6ab4f0` 蓝 | `#6ab4f0` 蓝 | 与 Bob、Carol 撞色 |
| Bob `mem_498af002d13a` | `#6ab4f0` 蓝 | `#f0d66a` 黄 | **撞色 + 会话与本人路径错位** |
| Carol `mem_1cec5163b5bc` | `#6ab4f0` 蓝 | `#a57df0` 紫 | **撞色 + 会话继承了 Dave 的紫色** |
| Dave `mem_dfa9a56a9e13` | `#a57df0` 紫 | `#a57df0` 紫 | 巧合一致，但与 Carol 会话同色 |
| Erin `mem_0915961cf2d0` | `#5fbf8a` 绿 | `#d97bc4` 粉 | **会话与本人路径错位** |

- **Hash 碰撞**：`memberColor(id) = PALETTE[fnv1a32(id) % 6]` 纯取模无冲突消解；6 色板下 5 人随机哈希至少一对碰撞的理论概率约 90.7%，实测 5 人只用到 3 种颜色（蓝、紫、绿）。
- **同一成员执行路径颜色不一致**：成员卡（`id.slice(7)`）、设备卡（`idx.deviceMember[id].slice(7)`）、`owns`/`workspace`/`runs` 连线（`nodeMemberId`）使用**裸 `member_id`** 哈希；工作会话卡（旧 `computeFlowStates` 第 618 行）却把带前缀的 `idx.sessionMember[id]`（`"member:mem_..."`）或 `d.member_id` 直接传给 `memberDisplayColor` 哈希，导致 5 人中 3 人的会话边框/扫光/端口颜色与本人成员卡、设备卡、连线完全不同。
- **无归属项冒用成员色**：旧 `NEUTRAL = "#6ab4f0"` 恰好等于色板第 0 色蓝色，使没有成员归属的会话/设备/连线与分到蓝色的成员同色。
- **Tooltip 色不同源**：共享项目 tooltip 的成员圆点用原始 `memberColor()`（未经浅色主题亮度适配、也未经槽位分配），浅色下金色发白低对比且与成员卡颜色不一致。
- **`buildIndex` 顺序敏感**：`workspace` 边依赖 `deviceMember[e.from]`，若 `owns` 边排在 `workspace` 之后会漏建 `memberRepos`；`d.member_id` 直接字符串拼接 `"member:" + d.member_id` 未归一化，遇到已带前缀的输入会拼成 `member:member:...`。

### 14.2 实现方案（`shared/live-flow/flow-graph.js`，已严格同步 Web/Desktop）

1. **原生色板不变，`PALETTE` 仍为 TM `fallbackModelColors` 6 色**；`NEUTRAL` 改为 `#a3a19f`（`tokens.css` 深色 `--muted` 中性灰，**不在色板内**，无归属（null）项不再冒用任一成员色）。
2. **统一规范身份键 `normalizeMemberId(raw)`**：去空白、循环剥离 `member:` 前缀，返回裸 `member_id`；`memberColor("member:abc") === memberColor("abc")`。`nodeMemberId(id)` 对成员/设备/会话节点一律返回这一裸 `memberId`，成为成员卡、设备卡、工作会话卡、所有连线与脉冲共用的唯一身份键。
3. **粘性无碰撞槽位分配器 `createMemberPaletteAllocator()`**（实例级，随每帧图数据 `reconcile`）：
   - 状态：`owned`（≤6 项的单射槽位表，同时承载在席成员与缺席成员的软保留）、`extra`（仅超容量时对在席溢出成员使用的粘性槽位），总内存恒 ≤ `PALETTE.length + |active|`，不随历史成员增长。
   - 每轮 `reconcile(memberIds)`：
     1. 在席成员保留上一轮槽位（**绝不移动**）；
     2. 缺席成员槽位在其他空槽上软保留（短暂下线/过滤不丢槽）；
     3. 新成员按 `hash32(id)` 优先探测**未被占用的空闲槽**；
     4. 仅当在席成员需要且无空闲槽时，才回收缺席成员的软保留槽；
     5. `|active| > 6` 时（数学上必然复用）新溢出成员取当前负载最少槽（`hash32` 偏好破平），并跨刷新保持粘性。
   - 推论：`|active| ≤ 6` 时任意成员永远独占一个槽（零碰撞）；刷新/乱序/列排序/筛选/主题切换/新成员加入均不改变已有在席成员颜色；同一成员集合的独立首屏加载结果确定一致（Web/Desktop 首屏同色）。
4. **全路径取色统一走实例 `memberDisplayColorOf(bareId)`**（槽位 canonical hex → 主题适配）：
   - 成员卡 `nodeFlow.accent` → `--node-accent`（边框、`.fg-sweep-gradient` 扫光、活跃端口及其 `fgPort*` 关键帧）；
   - 设备卡 `nodeFlow.accent` → `--node-accent`（边框/端口/扫光）；
   - 工作会话卡 `nodeFlow.accent`（`nodeMemberId(id)`）→ `--node-accent`（边框/端口/单色扫光，**永不带 `has-tool-gradient`/`--workspace-gradient`**）；
   - `owns` / `workspace` / `runs` 连线：`edgeFlow.color = memberDisplayColorOf(edgeMemberId(e))`（`owns`=拥有成员、`workspace`=设备所属成员、`runs`=会话所属成员），写入 SVG `stroke`；
   - 流向脉冲：`refreshBeams()` 的 `color` 直接取同一 `edgeFlow.color`，`topology-beams.js` 原引擎零改动；
   - 共享项目：`has-tool-gradient` + `--workspace-gradient`（TM 原版 115° 多成员色带）保留，色带成员按 `memberId` 排序稳定；会话 `executing`/`accent` 完全由自身状态与归属计算，不从项目继承；
   - Tooltip：头部圆点与共享项目协作成员圆点都改用 `memberDisplayColorOf(nodeMemberId(...))`，深浅色均与卡片/连线同色。
5. **`buildIndex` 加固**：先单独遍历 `owns` 边、再以设备 `detail.member_id` 兜底，最后处理 `workspace`/`runs`，与边数组顺序无关；会话/设备 `member_id` 统一经 `normalizeMemberId` 归一化。
6. **浅色主题对比度适配保留并收紧亮度上限**：`effectiveColor` 机制不变（HSL 色相 `h` 与饱和度 `s` 精确保留，仅封顶亮度 `l`），但原封顶 `l = 0.44` 时金色 `#f0d66a` 在浅色底仅 2.10:1（`#f5f5f4`）/2.29:1（白），绿色 `#5fbf8a` 也仅 2.98:1。现收紧为 **`LIGHT_L_MAX = 0.34`**：

| 槽位 / 成员（真实模拟器） | Dark 显示色（=原生色板原 hex） | Light 显示色（同 hue/sat，l 封顶 0.34） | 白底对比度 | `#f5f5f4` 底对比度 |
|---|---|---|---|---|
| slot 0 · Alice | `#6ab4f0` | `#105e9e` | 6.74:1 | 6.18:1 |
| slot 1 · Carol | `#5fbf8a` | `#327c53` | 5.07:1 | 4.65:1 |
| slot 2 · Dave | `#a57df0` | `#42129b` | 11.72:1 | 10.75:1 |
| slot 3 · Bob | `#d97bc4` | `#872771` | 8.21:1 | 7.52:1 |
| slot 4 · Erin | `#f0d66a` | `#9e8210` | 3.71:1 | 3.40:1 |
| slot 5（第 6 位新成员） | `#f06a7b` | `#9e1022` | 7.55:1 | 7.00:1 |
| 无归属（null） | `#a3a19f`（`--muted`） | `#595755`（同规则压暗的中性灰） | 7.2:1 | 6.6:1 |

- 6 色在浅色主题下全部 ≥ 3.4:1（WCAG 非文本图形对象 3:1 以上），且色相环角度与深色原色板完全一致（最大色相差仅 8-bit 取整误差 ≤ 0.34°）；canonical 色板 hex 不随主题变化（仅显示色按主题适配）。
- 未改动：`flow-graph.css`（哈希 `c770db5982c3`）、`tokens.css`、`topology-beams.js`（哈希 `ba5d9ba99cfb`）逐字节不变——CSS 早已统一消费 `--node-accent` 与 `ef.color`，本轮只修正喂给它们的颜色来源。

### 14.3 路径一致性验证矩阵（真实 DOM，双引擎：Chrome headless + 独立 Swift WKWebView）

测试页内嵌仓库真实 `tokens.css`/`flow-graph.css`/`topology-beams.js`/`flow-graph.js`，构造 5 名模拟器真实成员（含裸、`member:` 前缀、null 三种 `member_id` 会话、离线设备上的开放会话、双共享项目、6 人加入、SSE 乱序刷新、筛选后恢复、深浅色切换）及真实模拟器快照（2143 个会话节点），共 **902 项断言**：

| 验收项 | 验证内容 | 结果（Chrome / WKWebView） |
|---|---|---|
| Hash 碰撞 | 5 名真实成员 → 5 个互不相同原生色板槽位；6 名成员含乱序加入仍 6 色互异；同步测试含 40 个全部哈希到 slot0 的对抗样本 + 200 组随机集合 | 902/902（双引擎） |
| 刷新/排序/筛选稳定 | 5 次随机乱序 `nodes`/`edges` 刷新、列筛选再恢复 → 所有成员 `--node-accent` 字节不变 | 通过 |
| 新成员加入 | 第 6 人加入后原 5 人 `--node-accent` 零变化、新人取得唯一剩余色；设备/会话/连线/端口全链路同色 | 通过 |
| 成员边框与端口 | `--node-accent`、`getComputedStyle` 活跃端口静态 `background-color`（冻结动画采样）、脉冲边框色，6 名执行成员 computed `border-color` 两两互异 | 通过 |
| 设备边框与端口 | 每台工作设备 `--node-accent`、in/out 活跃端口静态 `background-color` 均等于所属成员显示色 | 通过 |
| 工作会话边框与端口 | 裸/`member:` 前缀/null 归属及离线设备开放会话 `--node-accent` 全部等于**本人**成员色；执行中会话单色扫光、活跃端口同色；无任何会话携带多色渐变 | 通过 |
| 连接线 | 全部绘制的 `owns`/`workspace`/`runs` SVG `path.fg-rail` 的 `stroke` 属性等于归属成员显示色 | 通过 |
| 流向脉冲 | 拦截真实 `beams.update(list)` 录制：每条脉冲 `color` 精确等于其连线 `stroke` 与其归属成员显示色；循环相位调用 `draw(t)` 后 Canvas 确有非透明像素（Chrome 4849 px / WebKit 19545 px） | 通过 |
| 动态扫光 | 执行中成员/设备/会话均存在 `.fg-sweep-gradient`，继承 `--node-accent` 为该成员显示色；共享项目 115° 多色带包含每个执行成员色 | 通过 |
| 共享项目渐变 & 会话隔离 | `repo:sharedA/B` 具 `has-tool-gradient` + `--workspace-gradient` 含全部成员色；所有会话卡无多色渐变；悬停成员 Bob 后所有 `[data-related="1"]` 连线均为 Bob 自己的颜色、关联会话全部属于 Bob（共享项目未带出其他成员会话） | 通过 |
| 真实模拟器快照 | 2143 会话节点 / 5 成员 / 7 设备 / 3 项目：5 位成员 5 种不同颜色，DOM 中 9 张开放会话卡 `--node-accent` 0 处不匹配 | 通过 |
| 浅色主题 | 6 色显示色互异、最低对比度 3.714:1（白）/3.40:1（`#f5f5f4`）；canonical 槽位 hex 与深色一致；浅色下端口/边框/连线/脉冲/扫光全部切换为同一浅色显示色；切回深色 `--node-accent` 精确还原 | 通过 |

- 机器可读结果：`docs/assets/live-flow/r9/verification-chrome.json`、`docs/assets/live-flow/r9/verification-webkit.json`（均 `checks=902, passed=902, failures=[]`）。
- 单元测试（`node --test tests/live_flow_sync/flow_graph_unit.test.js`）：**16 项全部通过**（新增：前缀归一化与中性灰不属于色板、对抗哈希零碰撞、乱序/筛选/新成员/软保留/溢出/内存上界、首屏跨端确定性、浅色 6 色色相保持与 ≥3:1 对比度、源码级身份键一致性断言）。
- 同步校验（`python3 scripts/sync_live_flow.py --check`）：通过，`js=d51c72dc89e6 → 92f6f3bfd66b（本轮最终）`、`css=c770db5982c3`（未改）、`tokens=8a2b75af1b46`（未改）、`beams=ba5d9ba99cfb`（未改），Web/Desktop 两端逐字节一致且标记外无孤儿 `.fg-*`。
- Python 同步测试：**22 项 OK**；其余 Rust/clippy/fmt/schema/fixtures 等复用 Round 8 基线，本轮未触碰 Rust 与协议代码（`git diff --stat` 仅 `shared/live-flow/flow-graph.js`、两端同步产物、`tests/live_flow_sync/flow_graph_unit.test.js`、`docs/`）。

### 14.4 边界与已知限制

1. **超过 6 名成员**：原生 6 色板数学上无法为 7+ 名成员提供互异颜色；溢出成员跨刷新保持稳定粘性槽位且优先落到当前负载最少的颜色，在席成员槽位永不跳动，符合“团队人员不超过色板容量时尽量不撞色”的要求，未扩展或重设色板。
2. **既有成员短暂缺席**：槽位在其他成员不需要时软保留；若在席成员已占满 6 槽且新人到来，缺席成员的软保留才会被回收（在席成员优先保持唯一色）；缺席成员回归后按新成员策略取得空闲槽。
3. **SSE 刷新期间 FLIP 退场残影**：退场卡片在 110ms 淡出动画期间仍短暂留在 DOM `.fg-space` 中（带 `.fg-leaving` class），属既有过渡动画行为，不参与颜色归属与交互。

### 14.5 成员颜色稳定性与跨客户端一致性核查（最终验收）

分配器状态**仅在当前 JS 实例内**（`createFlowGraph` 私有的 `paletteAllocator`）；模块级纯函数 `memberColor(id)` 仅作无历史回退/首选项。不写 localStorage、不写后端。随机成员集合/时间线模拟结果（机器可读：`docs/assets/live-flow/r9/color-stability-report.json`）：

| 场景 | 样本 | 实测结果 |
|---|---|---|
| 页面刷新（新实例，同成员集合，随机数组顺序） | 200 组 × 10 次 = 2000 | **0 差异（100% 一致）** |
| Desktop App 重启（等价于新 JS 实例） | 同上（2000） | **0 差异（100% 一致）** |
| Web 与 Desktop 同时首次加载同一团队（成员数组顺序不同） | 200 | **0 差异（100% 一致）** |
| 不同成员登录不同客户端（可见成员集合相同） | 同 fresh 场景 | **100% 一致** |
| 不同成员登录不同客户端（可见成员集合不同：后端 `graph.rs:148-170` 将无可见设备/工作的成员对非本人、非管理员隐藏） | 300 组（各隐藏 1 人） | 116/300（38.7%）试验至少 1 名可见成员颜色变化；可见成员比较 166/927（17.9%）受影响 |
| 单客户端内成员加入、退出、重新上线（始终 ≤6 人） | 1511 条时间线 | **既有成员 0 次变色；0 次碰撞**；重新上线恢复原色 186/198（93.9%），其余 12 次是软保留槽位在满员压力下被回收后取得新空闲槽（仍唯一） |
| 筛选与节点排序变化（子集 `reconcile` 后恢复全量） | 200 | 恢复后 **0 差异**；子集内 0 碰撞 |
| 超过 6 人后重新恢复至 6 人以内 | 150 | 剩余 6 人 **150/150 六色互异**；原独占槽成员 **0 次变色**；原溢出成员在取得释放的独占槽时 179/226 次颜色变化（其此前本就只能与其他成员共用） |
| 超过 6 人首次加载（不同成员数组顺序） | 100 | **0 差异（确定性一致）** |
| 两个长驻客户端以不同到达顺序增量加入同一批成员 | 200 | 114/200（57%）出现差异（各自均保持本实例在席成员不变色） |
| 长驻且经历增量加入的客户端 vs 新加载客户端（同一最终成员集合） | 300 | 118/300（39.3%）试验至少 1 人颜色不同；成员比较中在席 113/1217、新成员 203/1217（长驻客户端在席成员自身从不移动；差异来自新实例无历史的确定性重算） |
| 同一页面两个独立实例互不共享状态 | — | 通过（B 实例的活动不影响 A 实例结果） |

**结论与影响范围（按用户要求不做后端协议重构）：**

1. **接收成员顺序不会导致首次加载差异**：首次 `reconcile` 从空槽开始按 `(hash32(id), id)` 确定性排序线性探测，与节点/成员数组到达顺序无关；Web 与 Desktop 同团队首次加载、页面刷新、App 重启 100% 一致。
2. **跨客户端不一致仅有两类来源，且均不影响单客户端内部路径一致性**（同一客户端内成员/设备/会话/连线/脉冲/扫光的颜色归属始终同源一致）：
   - **增量加入历史差异**：为兑现“新成员加入不改变既有在席成员颜色”，长驻实例必须保留在席槽位（有状态）；而新加载实例对同一最终集合从空槽重算。当新成员哈希顺序位于某在席成员之前并改写探测链时，两者对少数成员（含原在席成员在新实例中的重算结果）给出不同槽位；两个长驻实例按不同到达顺序加入也会不同。**刷新/重启后所有客户端回到确定性分配并重新一致**。影响范围仅限颜色视觉标识（不改变归属判定、连线归属、脉冲归属与任何数据），且只发生在“长驻旧实例 + 新加载/重启实例”并存的时段。
   - **不同登录者可见成员集合不同**：`crates/mypulse-server/src/graph.rs` 对非本人且非管理员隐藏没有可见设备/工作树的“静默成员”（以及按可见性过滤的设备/会话），导致不同成员登录收到的成员集合可能不同，从而槽位分配不同。团队中每位成员都有可见设备时成员集合一致，不受影响。影响范围仅限存在静默被隐藏成员的团队/视角。
3. 若未来需要跨端强一致，需要在服务端图响应中按团队稳定下发 `member_id → slot` 映射，或引入团队级持久化槽位表（需协议/存储设计与评审），本轮明确不做。

### 14.6 PR #23 累计交付范围最终核对（相对 `origin/main` `7a5b2da`）

| 要求 | 落实情况 | 证据 |
|---|---|---|
| 字体清晰度、字号、字重及中英文字体渲染优化 | `.fg-title 13px/600/18px opacity:1`、`.fg-state 11.5px`、`.fg-col-head/.fg-col-n 12px/500 opacity:1`、`.fg-num 12px/500 opacity:1`、桌面 `.card-title` 与 Web `.card-head h2` `14px/600/20px opacity:1`、导航 `13px/500`；流向图内全部改固定 px（不再乘 `--ui-text-scale`）；`-webkit-font-smoothing: antialiased`；无 `text-shadow`/文字描边/`zoom`/transform scale；文字元素不再用 `opacity<1` 离屏合成 | `flow-graph.css`、两端 `app.css` diff；Node 单测字体断言；Round 8 真 WKWebView 验证 |
| 节点卡片尺寸和纵向间距优化 | `.fg-node height:50px; min-height:50px; padding:0 14px; border-radius:10px`；`.fg-col-list row-gap:10px`；`.fg-line1 gap:8px`；图标 `14px` | `flow-graph.css` diff；CSS/JS 步长一致性单测 |
| 默认视口减少显示节点数量，不压缩字体 | `.fg-root height: clamp(400px, 50vh, 520px)`：默认桌面窗口 1280×820 → 410px → 约 6 张卡（680/720 高约 6 张；1080 高封顶 520px 约 8 张）；字号全部提升而非缩小 | `flow-graph.css`；窗口几何实测 |
| 移除折叠卡片、展开全部、收起按钮及冗余节点数量 | 删除 `.fg-fold`/`.fg-foot`/`.fg-linkbtn`/`.fg-rail.is-agg` 及全部折叠 JS 状态；全前端扫描 `fg-fold/expand-all/collapse-all/groupMeta/foldList/colQuota` **零残留** | 残留扫描；Node 单测零折叠残留断言 |
| 使用画布内部原生纵向滚动 | 单一 `.fg-scroll`（`overflow-y:auto; overflow-anchor:none; -webkit-overflow-scrolling:touch`）；四列 `overflow:visible`；`>48` 项用精确补偿 flex gap 的 spacer 窗口化；`align-content:center` 仅内容不超出时居中、列头恒共线 | `flow-graph.css`/`flow-graph.js`；Round 8 WKWebView 滚动实测 |
| 已结束历史会话不进入实时流向 | `isOpenSession` 仅 `active\|blocked`（匹配后端 `SessionStatus::is_open()`）；`completed`/`stale` 排除；离线/暂停/静默设备上的开放会话保留为“近期活跃”而非结束；优先级 执行中 → 近期活跃开放 → 其他开放 | Node 单测 `isOpenSession`/`sessionPriorityRank`；真实快照 2143 会话仅 9 张开放会话卡 |
| SSE 更新保持滚动位置 | `renderColumnsDom` 保存并在布局后恢复 `scrollTop`（`restoreScrollTop` 兜底）+ `overflow-anchor:none`；Round 8 真实 WKWebView 连续 8 次 SSE 刷新 `scrollTop=3600` 零偏差 | `flow-graph.js`；`docs/assets/live-flow/r8/verification-webkit.json` |
| 成员颜色无碰撞及执行路径颜色一致性 | 原生 6 色板不变 + 粘性无碰撞槽位分配器；裸 `memberId` 统一成员/设备/会话/连线/脉冲/扫光；无归属中性灰不入色板；浅色 `l≤0.34` 六色均 ≥3.4:1；共享项目保留多成员渐变、会话不继承 | `docs/assets/live-flow/r9/verification-{chrome,webkit}.json`（各 902/902）；Node 19 项单测；§14.1–14.5 |

- 未改动：`tokens.css`（`8a2b75af1b46`）、`topology-beams.js`（`ba5d9ba99cfb`）、后端 Rust/协议代码；`.github/` 无任何工作流（保持删除）。`flow-graph.js` 最终 `92f6f3bfd66b`、`flow-graph.css` `c770db5982c3`，Web/Desktop 与 `shared/` 逐字节一致。
