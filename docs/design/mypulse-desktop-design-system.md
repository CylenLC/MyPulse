# MyPulse Desktop 设计系统 / Design system

所有桌面端页面只消费 `crates/mypulse-desktop/ui/css/tokens.css` 中的变量；任何页面代码都不允许硬编码新的透明度、颜色、圆角或阴影。数值来源与对照见 `docs/design/token-monitor-reference.md`。

## 1. Token 映射 / Token map

| 设计维度 | Token Monitor 原值（深色） | MyPulse Token | 说明 |
|---|---|---|---|
| 玻璃基色 | `--glass-rgb: 48, 52, 56` | `--glass-rgb: 34, 38, 44` | 略深，保证浅色壁纸下正文对比度 |
| 玻璃色调透明度 | `glassOpacity` 默认 35%（CSS 基线 .68） | `--glass-alpha`（默认 0.38，可在设置 15–75% 调节；浅色模式自动 `+0.42`） | 叠加在原生 `NSVisualEffectView` 上 |
| 叠加色 / 边线色 | `--overlay-rgb: 255,255,255`；`--line-rgb: 232,238,244` | 同 | 浅色模式翻转为 `24,30,38`（遵循 Token Monitor `themeCssVarEntries` 的翻转思路） |
| 发丝边线 | `--line-alpha .138` / `--line-strong-alpha .238` / `--control-alpha .049` | 同 | |
| 行分隔线 | `--row-divider: rgba(line, .06)` | `rgba(line, .055)` | |
| 主文本 / 次级 / 数字 | `#eef5fb` / `#a3adbb` / `#f3fbf7` | 同 | 浅色：`#17212b` / `#5c6b7c` / `#101820` |
| 主强调色 | `#b7ead4` | `#b7ead4`（浅色 `#147a69`） | 浅色保留深青强调以符合品牌 |
| 图表蓝 | `#73bdf5` | `#73bdf5`（浅色 `#2f7fd0`） | Skyline 柱体渐变 |
| 语义色 | orange `#f4a073`、purple `#b394f4`、yellow `#f1d973`、red `#f47788` | 同 | |
| 卡片 | radius 14px；bg 1.2% overlay；border 6.8%；shadow none；padding 15×18 | `--r-lg: 14px`；`--card-bg` 2.4%；`--card-border` 7.2%；`--shadow-card: none`；`--card-pad-*` | 边框/背景略高以便玻璃上可读 |
| 间距 | gutter 22px、card gap 14px | `--gutter: 22px`、`--card-gap: 14px`、`--content-max: 1240px` | |
| 字体 | `-apple-system, BlinkMacSystemFont, "SF Pro Display"…`；body 11px；hero 46px/500；card value 17/650；label 10.5/500 | `--font-ui` / `--font-display` / `--font-mono`；`--fs-*` 10–46px；`.hero-number` 46px/500 clamp；`.kpi dd` 18px/600；标签 10.5px | 数字全部 `tabular-nums` |
| 圆角 | 卡片 14px；分段 9px/6px；控件 6–7px | `--r-lg 14`、`--r-md 10`、`--r-sm 7`、`--r-xs 5`、`--r-pill 999` | |
| 动效 | 约 140–180ms ease；减少动效禁用 | `--dur-1 120ms`、`--dur-2 180ms`、`--dur-3 280ms`、`--ease cubic-bezier(.22,1,.36,1)`；`prefers-reduced-motion` / `[data-reduce-motion=on]` 全局降为 0ms | 仅用于背景、颜色、数字滚动、行进入 |

**与原版的刻意差异**：
- MyPulse 没有 `--ui-font` 用户自定义字体（沿用系统 SF Pro），避免引入额外设置面。
- 浅色浅色叠加透明度高于 Token Monitor 的单色预设（+0.42），以适配任意彩色壁纸下的可读性。
- 状态色扩展了 `--status-online / --status-idle / --status-offline`，用于成员在线态（在线=薄荷、空闲=琥珀、离线=灰）。

## 2. 原生窗口材质实现

### 2.1 Tauri 配置（`crates/mypulse-desktop/tauri.conf.json`）

```json
"transparent": true,
"decorations": true,
"hiddenTitle": true,
"titleBarStyle": "Overlay",
"trafficLightPosition": { "x": 18, "y": 26 },
"windowEffects": {
  "effects": ["hudWindow"],
  "state": "followsWindowActiveState",
  "radius": 14
}
```

- `hudWindow` 对应 `NSVisualEffectMaterialHUDWindow`（Token Monitor 的 `vibrancy: 'hud'` 同款材质），由 `window-vibrancy` 在 WKWebView 之下插入 `NSVisualEffectView`；WebView 背景透明，仅叠加 `--glass-tint-alpha` 色调，不出现黑色底板。
- `followsWindowActiveState` 让材质随窗口激活状态变化（失焦时系统自动减弱），等价于并改进了 Electron 的 `visualEffectState`。
- `titleBarStyle: Overlay` + `hiddenTitle` 保留原生圆角、原生交通灯与原生窗口阴影；`.sidebar-head` 预留 73px 左侧安全区，交通灯位于侧边栏标题栏内。
- 窗口拖拽：`data-tauri-drag-region` 放在 `.sidebar-head`、`.brand-name`、`.toolbar`、`.toolbar-title`、`h1`、`.toolbar-sub`；按钮区域不声明属性，因此不拦截点击。未使用 CSS `-webkit-app-region`（WKWebView 无效）。
- 不涉及 `NSVisualEffectView` 的自定义 Liquid Glass（macOS 26+ Tauri 也支持 `liquidGlassRegular`，作为后续可选项，未默认启用）。

### 2.2 降级与辅助功能

| 场景 | 行为 |
|---|---|
| 设置 → 外观 → 窗口材质 = 不透明 | `apply_material(native=false)` 清空窗口效果；`html[data-material=solid]` 使 `.app` 与 body 使用 `rgb(var(--glass-rgb))` 实色 |
| 系统"降低透明度" | CSS `@media (prefers-reduced-transparency: reduce)` 回退实色；前端监听变化并同样调用 `apply_material(false)` |
| 系统"减少动态效果" | `@media (prefers-reduced-motion: reduce)` 与 `[data-reduce-motion]` 下动画/过渡 ≈ 0ms |
| 系统深色 / 浅色切换 | `theme = system` 时监听 `prefers-color-scheme` 并切换 `data-theme`；用户可强制浅色/深色 |
| 非 macOS | 配置项在 Tauri 内被忽略；`apply_material` 为空操作，保持可移植 |

### 2.3 为什么不用 CSS `backdrop-filter` 伪造窗口玻璃

与 Token Monitor `.shell` 的做法一致：WebView 位于透明窗口内，`backdrop-filter` 在原生材质之上拿不到可采样内容，只会让 WebKit 每帧重过滤整窗。桌面端仅在引导层遮罩等处使用局部 `backdrop-filter`（带 `-webkit-` 前缀）；窗口级玻璃完全交给 `NSVisualEffectView`。

## 3. 布局体系

```
┌────────────────────────── 1280×820（最小 1040×680）──────────────────────────┐
│ Sidebar 216px                 │ Toolbar 50px：标题+副标题 / 实时状态·时钟·刷新  │
│ · 标题栏 50px（交通灯 + 品牌）  ├──────────────────────────────────────────────┤
│ · 导航分组（工作区/系统）      │ Content（gutter 22px，max 1240px）             │
│ · 可滚动留白                  │  Overview: Hero Band → KPI Strip → Skyline+分布 │
│ · Agent 状态卡（底部）         │            → 成员实时 + 最近事件               │
│                               │  Members / Projects: 300px 列表 + 详情面板     │
│                               │  Activity: 筛选条 + 时间线                      │
│                               │  Settings: 840px 分组设置                        │
└───────────────────────────────┴──────────────────────────────────────────────┘
```

- 侧边栏与主区的层次来自 **不同透明度的叠加**（侧边栏 `--sidebar-tint` 叠加 1px 内高光边 + 柔和内阴影），而非实色块或粗边框。
- 所有视图 `.view` 采用统一 `gap: 14px`，卡片统一 `--r-lg` / `--card-bg` / `--card-border` / `--card-highlight`。
- 卡片不嵌套卡片；列表行用行分隔线，不使用独立圆角容器；详情页以分区 + 发丝线组织。

## 4. 组件清单

| 组件 | 说明 |
|---|---|
| Sidebar / Nav Item | 15px 线性图标 + 12.5px 文本；选中态：叠加 9.5% 亮底 + 内描边 + 薄荷色图标；数字徽标胶囊 |
| Agent 状态卡 | 状态点（在线/暂停/离线）+ 状态标题 + 同步状态副标题 + 待上传/当前项目脚注 |
| Toolbar | 13.5px 标题 + 11px 动态副标题；连接胶囊（实时/连接中/重连中/连接中断）；等宽时钟；刷新按钮（旋转反馈） |
| Card | 统一 14px 圆角、2.4% 表面、7.2% 边线、顶部 1px 内高光；`.card-head`：12px/600 标题 + 11px 副标题 |
| Hero KPI | 46px/500 大数字 + 单位 + 说明行 + 右侧 3 个辅助指标；底部按事件类别着色的 4px 组成条（真实事件计数） |
| Live Velocity | 28px 成员在线读数 + 24h 活动 Sparkline（真实小时桶；无数据时虚线空态）+ 三格脚注 |
| KPI Strip | 6 列指标带（≤1120px 折 3 列），竖分隔线为 5.5% 发丝线，数值在上标签在下 |
| Skyline | 自绘 SVG 活动天际线（24h / 14d 切换）：蓝色渐变柱 + 顶部高光 + 当前小时薄荷柱 + 峰值虚线 + hover 浮层；零值只画 2px 基线柱，不伪造数据 |
| Project Breakdown | 按仓库聚合的真实事件数 + 进度条 + "事件构成" 类别比例条与图例 |
| Member Row | 头像（按姓名稳定的 8 色相族）+ 姓名/@handle + 项目·分支·改动摘要 + 状态点/相对时间 |
| Timeline Row | 等宽时间 38px + 6px 类别色点 + 摘要 + 类型标签/项目/来源；活动视图使用带轨道的 `act-row` |
| Split Detail | 列表（选中态亮底）+ 详情卡：头部（头像/名称/胶囊）+ 4 列指标栅格 + 分区（工作树 / 会话 / 设备 / 活动） |
| Pills / Branch chip | 6 个语义色（mint/blue/violet/amber/red/outline）；分支使用等宽 chip |
| Settings | macOS 风格分组：`settings-section` + 42px 行高 + 右对齐控件（输入框、分段、开关、滑杆、目录列表、chip 输入）；无长表单 |
| Onboarding | 4 步居中面板（连接 → 目录 → Agent → 就绪），同套玻璃与控件；步骤点、结果提示块 |
| Toast / Auth Gate / Empty | 右上角浮层通知；看板令牌解锁面板；空态使用真正的引导文案，不摆假数据 |

## 5. 可读性与对比度

- 深色：正文 `#eef5fb` 在 38% 深灰叠加 + 模糊壁纸上的实测对比度满足 WCAG AA（正文 ≥ 7:1，次级 `#a3adbb` ≥ 4.5:1 在常见壁纸上）；过亮壁纸区域由 38% 暗色调与模糊压暗。
- 浅色：`--glass-tint-alpha = alpha + 0.42` 把浅灰白底提升到约 80% 不透明，深色正文 `#17212b` 在明亮/彩色壁纸上保持 ≥ 7:1。
- 所有可交互控件有 `:focus-visible` 薄荷色 1.5px 描边；开关使用 `role="switch"` 与 `aria-checked`；导航使用 `<button>` + `aria-label`。

## 6. 视觉验证用预览环境（非产品代码）

`scripts/desktop_preview.py` 用真实 UI 资源 + `window.__TAURI__` 垫片 + `backdrop-filter` 模拟 `NSVisualEffectView`（`blur(50px) saturate(1.2) brightness(0.66)` 深色 / `brightness(1.18) saturate(0.85)` 浅色），在无屏幕录制权限的环境里做设计迭代与截图。它与真实 Tauri WebView 共享同一份 HTML/CSS/JS、同一真实 Server 数据；区别仅在材质由浏览器 `backdrop-filter` 近似、交通灯由 CSS 圆点模拟。真实 Tauri 进程的运行证据见 `docs/desktop-verification.md`。
