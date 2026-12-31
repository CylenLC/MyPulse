# Token Monitor 源码研究报告 / Token Monitor source research

研究时间：2026-12-31 · 研究方式：直接克隆并阅读开源仓库源码与官方 showcase 截图，未凭截图主观猜测参数。

## 1. 参考项目确认 / Reference identification

| 项目 | 值 |
|---|---|
| 仓库 | <https://github.com/Javis603/token-monitor> |
| 研究对象 commit | `35caa4f1ea4230c263fc13045da1cb2287f0adb0`（2026-12-31 15:36:03 +0800，`fix(edge-dock): make Windows backdrop click-through across processes (#2471)`） |
| 版本 | `0.117.0`（`package.json`） |
| 许可证 | **MIT**，`Copyright (c) 2026 Javis`（仓库根 `LICENSE`） |
| 本地路径 | `/tmp/tm-research`（浅克隆，仅用于研究，不随仓库提交） |
| 官方站点 | <https://javis-ai.com/token-monitor> |

**为什么确认是这个项目**：它是 Homebrew Cask `token-monitor` 对应的主仓库（5000+ stars，README 提供 `brew install --cask token-monitor`），README 明确描述 macOS 主窗口、毛玻璃 / Liquid Glass 背景、活动热力图与 **3D 活跃天际线（Activity Skyline）** 等与本任务描述一致的能力。

**同名项目排除**：

- [`Michael-OvO/TokenMonitor`](https://github.com/Michael-OvO/TokenMonitor)：Tauri 2 + Svelte 的菜单栏弹层，GPL-3.0，359 stars；是本次**技术栈参考**（Tauri 2 透明窗口配置），但不是本任务所指的 Token Monitor 视觉基准（无活动天际线 / 团队 Dashboard 设计语言）。
- [`ViviQuan/Token-Monitor`](https://github.com/ViviQuan/Token-Monitor)：悬浮球式 Tauri 面板，不是本任务参考对象。

**重要事实**：目标 Token Monitor 的实际技术栈是 **Electron 45**（`package.json` devDependencies：`electron@45.8.2`、`electron-builder@26.18.1`）而不是 Tauri。它的渲染层是 **原生 HTML/CSS/JS（无前端框架）**，因此其设计变量、组件样式和窗口材质配置可以直接从源码读取；MyPulse Desktop 用 **Tauri 2 + WKWebView** 实现等价的原生材质与同一套设计语言，而不是复制 Electron 运行时。

## 2. 技术栈与目录 / Stack and key paths

| 路径 | 作用 |
|---|---|
| `src/electron/main.js` | Electron 主进程：主窗口、Dashboard 窗口创建（`createWindow`，约 7120 行起） |
| `src/electron/settings/defaults.mts` | 外观默认值：`glassOpacity: 35`、`macBackdrop: 'vibrancy'` 等 |
| `src/electron/macBackdropMode.js` | macOS 玻璃模式（`vibrancy` / `liquid-glass` / `liquid-glass-clear`） |
| `src/electron/nativeMaterialVisibility.js` | 原生材质可见性与 reduce-transparency / high-contrast 处理 |
| `src/electron/renderer/styles.css`（13,624 行） | `:root` 设计变量、玻璃 shell、标题栏、滚动条、通用控件 |
| `src/electron/renderer/dashboard/dashboard.css`（4,197 行） | 仪表盘布局、卡片、指标、Skyline、Tabs、Segmented |
| `src/electron/renderer/dashboard/dashboard.html` | 仪表盘 DOM 结构（`dash-header`、`dash-hero-band`、`dash-glass-card`） |
| `src/electron/renderer/dashboard/activitySkyline3d.js` | 3D 活动天际线（WebGL/Canvas） |
| `src/electron/renderer/themePresets.js` | 主题预设与 light/dark 表面翻转逻辑（`themeCssVarEntries`） |
| `src/electron/renderer/dashboard/dashboard.js` | 仪表盘数据绑定与渲染 |
| `.github/assets/showcase/*.png` | 官方 showcase 截图（本研究并排对比的参考图来源） |

## 3. 原生窗口配置 / Native window material

`src/electron/main.js` 的 `createWindow()`（约 7121–7150 行）：

```js
const windowOptions = {
  width: bounds.width, height: bounds.height,
  frame: false,                 // 无原生标题栏，自绘标题栏（-webkit-app-region: drag）
  transparent: !windowsTrayPopover,
  resizable: true, show: false,
  backgroundColor: '#00000000',
  // macOS:
  vibrancy: 'hud', visualEffectState: 'active',
  webPreferences: { contextIsolation: true, nodeIntegration: false }
};
```

- 窗口是 **真透明 + NSVisualEffectView（`hud` 材质）+ `visualEffectState: 'active'`**，不是 CSS `backdrop-filter` 模拟。
- 默认 `glassOpacity: 35`（Linux 68），`macBackdrop: 'vibrancy'`；macOS 26+ 支持可选 Liquid Glass（`liquid-glass` / `liquid-glass-clear`），由 `macBackdropMode.js` 归一化。
- 渲染层 `.shell`：`border-radius: 14px; clip-path: inset(0 round 14px); background: var(--glass); box-shadow: 0 22px 55px var(--shadow);`，并且**刻意不使用 `backdrop-filter`**（注释：透明窗口中它采样不到内容，却让 Chromium 每帧重过滤整个窗口）。
- 标题栏 `.titlebar`：`-webkit-app-region: drag`，`min-height: 30px`；`.shell` padding `12px 14px 14px`；可交互元素显式 `-webkit-app-region: no-drag`。
- 主窗口默认 340×650（组件型窗口），Dashboard 窗口最小 720×520，使用同一套透明/材质配置（`main.js` 7480–7500 行附近）。
- 辅助功能：`native-reduced-transparency` 时 shell 使用 `rgb(var(--glass-rgb))` 实底并移除所有 `backdrop-filter`；`native-high-contrast` 时提高边线 alpha；`prefers-reduced-motion` / `reduceMotion` 时把过渡降到接近 0。
- 注：Token Monitor 主窗口 `frame: false` 并自绘窗口按钮（`⇧ − ×`），不显示 macOS 原生交通灯。MyPulse Desktop 依任务要求改用 **原生交通灯 + `titleBarStyle: Overlay`**，保留 14px 玻璃与拖拽区设计语言。

## 4. 设计变量 / Design tokens（源码提取）

来源：`styles.css` `:root`、`dashboard.css` `:root`、`themePresets.js`。

### 4.1 颜色（深色默认）

| Token | 值 | 说明 |
|---|---|---|
| `--glass-rgb` | `48, 52, 56` | 默认深色玻璃基色（`#303438`） |
| `--overlay-rgb` | `255, 255, 255` | 表面高亮叠加色；浅色主题翻转为深色 |
| `--line-rgb` | `232, 238, 244` | 边线基色；浅色翻转为深色 |
| `--glass-alpha` | `0.68`（CSS 基线），用户默认 `glassOpacity: 35%` | 叠加在原生材质上的色调 |
| `--line-alpha` / `--line-strong-alpha` | `0.138` / `0.238` | 发丝线 |
| `--control-alpha` | `0.049` | 控件底色 |
| `--text` | `#eef5fb` | 主文本 |
| `--muted` | `#a3adbb` | 次级文本 |
| `--number` | `#f3fbf7` | 大数字 |
| `--accent` / `--accent-rgb` | `#b7ead4` / `183, 234, 212` | 薄荷绿主强调 |
| `--success` | `#b7ead4`（浅色 `#18794e`） | 语义成功，与自定义强调色解耦 |
| `--blue` | `#73bdf5`（`115, 189, 245`） | 信息 / 图表蓝 |
| `--orange` / `--purple` / `--yellow` / `--red` | `#f4a073` / `#b394f4` / `#f1d973` / `#f47788` | 语义 / 图表色 |
| `--shadow` | `rgba(0, 0, 0, 0.36)` | 仅用于浮层 / 外层投影；卡片默认无阴影 |

浅色主题（`THEME_PRESETS` 的 `light` 预设 + `themeCssVarEntries`）：背景 `#ffffff`，文本 `#1f1e1c`，muted `#54524e`；`--overlay-rgb` / `--line-rgb` 翻转为 `31, 30, 28`；`--success` 变深为 `#18794e`；强调色在浅色预设中变为单色 `#1f1e1c`。MyPulse 浅色模式保留深青色强调（`#147a69`）以保证品牌一致，其余表面翻转逻辑沿用。

### 4.2 卡片与布局

| 参数 | Token / 值 |
|---|---|
| 卡片圆角 | `--dash-card-radius: 14px` |
| 卡片背景 | `rgba(overlay, .0208)`（浅）/ `rgba(overlay, .0117)`（深）→ 约 1–2% 白/黑 |
| 卡片边框 | `rgba(line, .085)`（浅）/ `rgba(line, .068)`（深） |
| 卡片阴影 | `--dash-card-shadow: none` |
| 卡片内边距 | `15px 18px` |
| 页面留白 / 栅格间距 | `--dash-gutter: 22px` / `--dash-card-gap: 14px` |
| 内容最大宽度 | `--dash-content-width: 1380px` |
| Hero 栅格 | `minmax(0, 1.85fr) minmax(292px, 0.95fr)` |
| 圆角分段控件 | 外框 `radius 9px; padding 2px; bg overlay .045; border line .085`；滑块 `radius 6px; bg overlay .11`；Liquid Glass 时圆角 999px |
| 滚动条 | 8px，透明轨道，滑块 `overlay .24`（hover `.36` / active `.48`），`background-clip: content-box` |

### 4.3 字体

| 层级 | 规格 |
|---|---|
| 字体栈 | `--ui-font`（用户可配）→ 回退 `-apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, sans-serif`；主窗口默认用 `ui-monospace, SFMono-Regular, Menlo…` 等宽栈（Token Monitor 是数字密集型小组件） |
| 基准字号 | 主窗口 body `0.6875rem`（11px）；Dashboard 使用 11–12px 标签体系 |
| Hero 数字 | `--display-font`（SF Pro Display），`clamp(30px, 11vw, 46px)`，`font-weight: 500`，`line-height: 1.05`，`font-variant-numeric: tabular-nums`，`letter-spacing` 默认 |
| 卡片数值 | `.dash-card-v` 17px / 650 / line-height 1.15 / tabular-nums |
| 卡片标签 | `.dash-card-k` 10.5px / 500 / muted |
| 分区标题 | 12px / 600 / letter-spacing .02em；大写 eyebrow 10.5–11px / 600 / letter-spacing .07em |
| 辅助文本 | 10–11px，`--muted`，tabular-nums |
| 平滑 | `-webkit-font-smoothing: antialiased`；窗口内文本默认不可选中，输入类可选中 |

### 4.4 图标与动效

- 图标为内联 SVG，通过 CSS `mask: url("../icons/actions/*.svg")` 以 `currentColor` 着色（线性、单色、小尺寸 10–14px）。
- 分段控件滑块有位置过渡（`cubic-bezier` 类缓动，约 160–180ms）；hover 以背景/边框 alpha 变化为主，不使用位移动画。
- 数值变化使用等宽数字的纵向 roll 动画（`data-token-number-animation="roll"`，`token-number-glyphs`）；减少动态效果时禁用。
- 快捷键式按钮（icon-button）：`width 34px; height 28px; border-radius 约 6px; hover bg overlay .072; active 用 accent rgba(.08)`。

## 5. 组件结构观察 / Structure

- **标题栏**：`.titlebar` 依次为 app 标题（含 live dot 与速率 reveal）、周期 Tabs（DAY / MONTH / TOTAL）、窗口操作；`.titlebar` 为拖拽区，按钮 `no-drag`。
- **Dashboard Header**：三栏 Grid（左品牌 + Device Scope，中周期 Segmented + 视图 Tabs，右刷新 / 设置 / 最小化 / 关闭）；`-webkit-app-region: drag`；desktop-mode 下 `no-drag`。
- **Hero Band**：大号数字卡（TOTAL TOKENS / 成本 / 活跃指标 / 用量 Ribbon）+ Live Velocity 卡（速率数字 + Sparkline 折线）；本仓库截图中的 Ribbon 即"多段彩色用量条"。
- **Activity 区域**：可在 Live Flow（设备→工作区→会话）、3D Skyline、2D Heatmap 间切换；Skyline 用蓝色柱体（`--chart-bar: #6ab4f0` / 热力梯度 `--chart-heat-*`）在透明画布上绘制。
- **列表**：无卡片包裹的紧凑行，靠行分隔线（`--row-divider: rgba(line, .06)`）与排版建立层次；数值右对齐等宽。
- **浮层**：`settings-help-popover`、设备 Scope 菜单等采用 `popover` + 磨砂 + 13px 圆角，打开时可对背景内容做 SVG blur。

**关于 Sidebar**：Token Monitor 源码**没有左侧导航栏**（主窗口是单列列表，Dashboard 是顶部 Tabs）。MyPulse 的任务要求是"半透明侧边栏 + 主内容区"的完整桌面工作台，因此本实现把 Token Monitor 的材质、比例、字体、卡片和色彩变量映射到 MyPulse 自己的侧边栏 Shell 上；这是**有意适配**而非像素级复制。

## 6. 托盘与窗口行为

- macOS 菜单栏/系统托盘弹出窗口、刘海面板、Edge Dock、悬浮气泡均为独立窗口，复用 `vibrancy: 'hud'`；菜单栏弹出层默认 `skipTaskbar`。
- 主窗口可选择常驻置顶 / 桌面固定 / 普通窗口；关闭行为由托盘模式控制。MyPulse Desktop 采用"关闭窗口 = 隐藏到菜单栏、退出菜单才结束桌面进程"，Agent 则是完全独立的进程。

## 7. 许可证与复用声明 / License and reuse

Token Monitor 以 MIT 许可证发布，允许复用与再分发，条件是保留版权与许可声明。本仓库：

- **未复制** Token Monitor 的任何源代码、HTML 结构、品牌标识、图标资源或截图素材进产品运行时代码。
- **复用了设计参数与实现思路**：调色板、透明度 / 边线 alpha、卡片圆角与内边距、字体层级、HUD 材质配置（`vibrancy: 'hud'` + `active`）等，并在 `crates/mypulse-desktop/ui/css/tokens.css` 文件头与 `THIRD-PARTY-NOTICES.md` 中注明出处与 MIT 许可。
- 文档中引用的两份 Token Monitor 截图来自其仓库 `.github/assets/showcase/`，仅作对比研究用途，保留出处与许可证说明。

## 8. 参考截图

- `docs/design/reference/token-monitor-dashboard-skyline.png`（仓库 `showcase/dashboard-skyline.png`）
- `docs/design/reference/token-monitor-sessions-view.png`（仓库 `showcase/sessions-view.png`）
- 并排对比见 `docs/design/comparison/token-monitor-vs-mypulse-dark.png`。

## 9. 未能执行的验证

- 本机确实运行着 Token Monitor 应用（CGWindowList 可见），但当前执行环境未获得 macOS"屏幕录制"权限（`screencapture` 返回 `could not create image from display`），因此**未能截取 Token Monitor 的实时窗口**；对比使用其官方 showcase 截图与源码参数。这一点在 `docs/desktop-verification.md` 中同样说明。
