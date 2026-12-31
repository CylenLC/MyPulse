# 桌面端验证报告 / Desktop verification

环境：macOS 27.3（arm64，Apple M1 Pro），Rust 1.97.0（Tauri 2.13 依赖要求），真实 `mypulse-server` + 三个真实 `mypulse-daemon`（Alice / Bob / Carol，`.demo-team`，端口 8788）。

## 1. 真实运行证据（非截图）

| 项目 | 证据 |
|---|---|
| 真实 Tauri 应用启动并渲染 | Debug 与 Release（打包后的 `MyPulse.app`）均验证：`CGWindowListCopyWindowInfo` 显示 on-screen 窗口 `MyPulse`，`Width=1280, Height=821`；Release 版诊断日志 `client: ui ready: view=overview members=3 projects=2 activity=12 cursor=353` |
| WebView 成功加载真实 UI 与数据 | 应用诊断日志 `desktop.log`：`client: ui ready: view=overview members=3 projects=2 activity=12 cursor=298`（重建后重启为 `cursor=308`） |
| 真实 Server + SSE | 日志 `sse relay connected (generation 1/2)`；服务端游标随后推进至 308，证明 SSE 中继收到并转发了新状态 |
| 关闭/崩溃不影响 Agent | 对桌面进程执行 `kill -9` 后，Alice Agent（pid 69757）仍为 `running: true`；随后在 Alice 仓库修改 `README.md`，Agent `pending_events=1` 并在 `08:27:55Z` 完成同步 |
| 重启不产生重复设备 | 桌面应用被杀后重启，`/api/v1/mypulse/state` 仍为 3 台设备（Alice-alice / Bob-bob / Carol-carol），同一 `device_id`，`ui ready` 再次出现（cursor 308） |
| Web 端无回归 | `cargo test --workspace` 全绿；新增 `/dashboard/shared.js` 路由测试（内容类型、模块导出字符串）；原有 dashboard 静态资源测试保持通过 |
| 真实多用户状态 | 通过 `mypulse session start`（Alice / Bob / Carol 各一个）与真实 `git commit`（`4426c4b`、`164583e`、`10782ac`）产生：3 在线成员、3 个 active 会话、2 个活跃项目（alpha / gamma）、3 个工作树（Bob、Carol 有未提交改动）、12 条真实活动 |

说明：以上均为真实进程 / 真实 HTTP 数据，不是浏览器内存 mock；`desktop.log` 位于桌面数据目录（测试时 `/tmp/mypulse-desktop-test/desktop.log`）。

## 2. 截图与预览环境说明（重要限制）

**限制**：当前执行环境没有 macOS"屏幕录制"权限。`screencapture -x` 返回 `could not create image from display`；`screencapture -l <windowid>` 返回 `could not create image from window`；`CGWindowListCreateImage` 被系统标记为 obsolete 且同样受限；Computer Use 通道返回 `permission_denied`（"请授权屏幕录制后重新观察窗口"）。因此**无法截取真实 `NSVisualEffectView` 窗口的像素**。

**采用的替代流程**（`docs/design/mypulse-desktop-design-system.md` §6）：

- `scripts/desktop_preview.py` 直接提供**与 Tauri 打包完全相同的 `ui/` 静态资源**，通过注入 `window.__TAURI__` 垫片把 `invoke` 转发到真实 MyPulse Server（`/api/v1/mypulse/state`、`/healthz`、`/activity`）与真实 Agent home（`mypulse --json status`、`config.toml`、`credentials.json`）；`backdrop-filter: blur(50px) saturate(...) brightness(...)` + 圆角 + 阴影模拟 `NSVisualEffectView (HUD)`；交通灯以 CSS 圆点模拟。
- `scripts/capture_desktop_preview.py` 用无头 Chrome CDP 驱动真实点击（导航、筛选、引导步骤、诊断按钮）后截图，尺寸 1360×900 @2x（窗口 1280×820 居中）。
- 真实 Tauri 应用侧的 GUI 渲染由 `ui ready` 诊断日志与窗口列表佐证；同一套 HTML/CSS/JS 在 WKWebView 中完成初始化、状态应用与视图渲染且无 `render error` 日志。

**因此**：`docs/design/screenshots/` 中的图片是"同一桌面 UI 资源在模拟原生材质上的预览截图"，不是原生窗口像素；`docs/design/comparison/` 的 Token Monitor 一侧来自其仓库官方 showcase 截图（本机 Token Monitor 同样因权限无法截图）。上线前应在有屏幕录制权限的机器上补拍真实窗口截图替换/补充这些图。

## 3. 截图清单

| 文件 | 内容 | 数据 |
|---|---|---|
| `docs/design/screenshots/overview-dark.png` | 总览（深色） | 真实：3 成员 / 2 项目 / 3 会话 / 12 事件 |
| `docs/design/screenshots/overview-light.png` | 总览（浅色，浅色壁纸） | 同上 |
| `docs/design/screenshots/members-dark.png` | 成员列表 + Alice 详情 | 真实 |
| `docs/design/screenshots/projects-dark.png` | 项目列表 + alpha 详情 | 真实 |
| `docs/design/screenshots/activity-dark.png` | 活动时间线 + 筛选 | 真实 |
| `docs/design/screenshots/settings-dark.png` / `settings-light.png` | 设置（服务器 / 身份 / 扫描目录） | 真实配置 |
| `docs/design/screenshots/settings-appearance-dark.png` | 设置（通知 / 外观 / Agent / 诊断 / 日志） | 真实 Agent，doctor 为预览夹具 |
| `docs/design/screenshots/onboarding-step1..4.png` | 首次启动 4 步流程 | 真实连接探测与真实配置 |
| `docs/design/screenshots/presence-states-preview-fixture.png` | presence 五态呈现（Bob 选中） | **预览夹具** `?presence=demo`，见 `docs/desktop-presence-compatibility.md` |
| `docs/design/reference/token-monitor-*.png` | Token Monitor 官方 showcase 截图 | MIT，来源已署名 |
| `docs/design/comparison/token-monitor-vs-mypulse-dark.png` | Token Monitor × MyPulse 并排 | 上两行合成 |

## 4. 三轮视觉迭代记录

### 第 1 轮：建立材质、栅格与密度（overview v1 → v3）
- 首次捕获发现：预览页主题为 `system` 在无头 Chrome 中解析为浅色，导致浅色文字变量叠在深色背景上（计算色 `rgb(16,24,32)`）→ 预览夹具显式传主题、按 `prefers-color-scheme` 正常路径验证。
- 预览 `.app` 尺寸被产品 CSS 覆盖、背景层顺序错误导致"玻璃色调不生效" → 将模拟材质下沉到独立层、修正加载顺序，窗口 1280×820 居中于 1360×900，圆角 14px + 投影可见。
- 深色底过亮（饱和度/亮度偏高）→ 调整为 `brightness(0.44) saturate(1.12)`；卡片 2.4% 白 + 7.2% 边线在深色玻璃上可读。
- 侧边栏选中态：过强的边缘竖条改为柔和亮底 + 内描边 + 薄荷色图标。
- 字体核对：全分辨率裁剪确认 SF Pro 字重、46px 数字、10.5px 标签清晰，无"网页大标题"。

### 第 2 轮：层级、可读性与真实数据（v3 → v6）
- KPI 带改为**数值在上、标签在下**（对齐 Token Monitor 的指标带），6 列 + ≤1120px 折 3 列。
- Hero 组成条按真实事件类别着色，图例显示计数；空数据时只显示"今日暂无新事件"，不伪造。
- 项目分布卡增加"事件构成"底栏（3px 分类比例条 + 图例），填充卡片留白且全部来自真实事件。
- 头像由单一灰绿改为 8 色相族 + 渐变，提升成员辨识度；删除成员详情重复的"查看动态"按钮。
- 浅色主题可读性：`--glass-tint-alpha = alpha + 0.42`（默认约 80%），预览浅色材质 `brightness(1.18) saturate(0.85)`；修复浅色下蓝底深字对比不足。
- 真实多用户数据补充：三位成员各启动 `mypulse session start`，产生 3 个真实 commit 与 2 个 dirty worktree，KPI/成员/活动/项目全部转为"正在工作"真实状态。
- 修复预览中暴露的真实缺陷：`startDashboard` 引用未声明的 `agentTimer` 导致启动异常（已补声明并在真实 Tauri 构建中验证 `ui ready`）；日志中的 ANSI 转义符清理。

### 第 3 轮：材质层序、状态细节与最终核对（v6 → final）
- 发现模拟材质模糊层位于色调层之上（色调 opacity 实际不影响结果）→  Preview 改用 `backdrop-filter` 作用于 `.app` 自身，色调叠加在模糊之上，滑动不透明度才真实生效；此前的暗/亮背景参数重新标定。
- 统一状态语义：presence 接入（PR #9 兼容），新增"正在工作 / 空闲 / 已停止 / 连接异常 / 离线"；托盘、侧边栏 Agent 卡、成员列表/详情、设备列表一致化；新增 presence 夹具截图。
- 设置页：移除与工具栏重复的"设置"大标题，保留版本说明行；"同步状态 ok" 映射为中文"已同步"；ANSI 颜色码剥离后日志可读。
- 最终重新截取全部主页面（深/浅色、4 个引导步骤、presence 夹具），并生成并排对比图。

## 5. Token Monitor 与 MyPulse 关键设计参数对比

| 参数 | Token Monitor（源码） | MyPulse（实现） | 差异说明 |
|---|---|---|---|
| 窗口玻璃 | Electron `vibrancy:'hud'` + `visualEffectState:'active'`，`frame:false`，默认 glassOpacity 35% | Tauri `windowEffects: hudWindow` + `followsWindowActiveState`，原生 Overlay 标题栏 + 交通灯，`--glass-alpha` 默认 38% 可调 | 同为 NSVisualEffectView HUD；MyPulse 保留原生交通灯（任务要求） |
| 壳层圆角 / 投影 | 14px + 系统阴影（CSS 层另有 0 22px 55px shadow） | 原生窗口圆角 + 系统阴影（`windowEffects.radius: 14`），无 CSS 窗口阴影 | 避免与系统阴影叠加 |
| 卡片圆角 / 内边距 | 14px / 15×18px | 14px / 15×18px | 一致 |
| 卡片背景 / 边框 | overlay 1.2% / line 6.8%（卡片 shadow none） | overlay 2.4% / line 7.2%（shadow none） | MyPulse 略高，提升玻璃上对比度 |
| 页面 gutter / 卡片间距 | 22px / 14px | 22px / 14px | 一致 |
| 内容最大宽度 | 1380px | 1240px（侧边栏后主区限制） | 适配侧边栏布局 |
| 主强调色 | `#b7ead4` 薄荷 | `#b7ead4` 薄荷（浅色 `#147a69`） | 浅色保留品牌青 |
| 图表蓝 | `#73bdf5` | `#73bdf5`（浅色 `#2f7fd0`） | 一致 / 浅色加深 |
| 文本 | `#eef5fb` / muted `#a3adbb` / number `#f3fbf7` | 同 | 一致 |
| 大数字 | clamp(30px, 11vw, 46px) / 500 / tabular | clamp(34px, 4.1vw, 48px) / 500 / tabular | 接近 |
| 卡片数值 / 标签 | 17px/650；10.5px/500 | 18px/600；10.5px/500 | 接近 |
| 边线 alpha | .138 / .238 / control .049 | 同 | 一致 |
| 动效 | 约 140–180ms；减少动效禁用 | 120–280ms；`prefers-reduced-motion` 禁用 | 接近 |
| 导航结构 | 顶部 Tabs + 主窗口单列，无侧边栏 | 左侧 216px 半透明导航 + 主区 | 任务要求的适配差异 |
| 天际线 | 3D WebGL + 2D 热力 + Live Flow | 2D SVG 柱状天际线（24h / 14d） | 真实数据量小；未复刻 3D |

**并排对比图**：`docs/design/comparison/token-monitor-vs-mypulse-dark.png`。

## 6. 原生能力验证矩阵

| 能力 | 状态 | 依据 |
|---|---|---|
| 真实 macOS 应用构建/启动 | 已验证（debug 可执行 + release `.app`） | 进程 / 窗口 / 诊断日志；release 产物见 §7 |
| 原生透明玻璃窗口配置 | 已配置并通过启动验证 | `tauri.conf.json` `hudWindow` + `transparent` + Overlay；真实像素因权限未验证 |
| 连接真实 MyPulse Server（SSE） | 已验证 | 诊断日志 + 游标 298 → 308；预览与真实应用均连 8788 |
| 多用户真实状态展示 | 已验证（数据层 + 预览） | 3 成员 / 3 会话 / 2 项目 / 12 事件；真实 Tauri `ui ready members=3 projects=2 activity=12` |
| 本地 Agent 状态检测（IPC） | 已验证（链路上） | 真实应用 `bootstrap` 返回运行中 Agent 快照；预览读取真实 CLI status；前端轮询 `agent_status` 无报错 |
| 关闭窗口保留在菜单栏 | 代码路径完成，未交互验证 | `CloseRequested → prevent_close + hide`；`RunEvent::Reopen` 恢复；无法在无辅助功能权限下点击关闭按钮 |
| 系统托盘菜单 | 构建成功，未交互验证 | 应用启动未报错、菜单栏图标创建；无法模拟菜单点击；托盘触发动作走与设置相同的 `agent::*` 函数 |
| 开机自启（launchd） | 已实现，未注册验证 | 写入 `dev.mypulse.daemon.plist` / `dev.mypulse.desktop.plist` 的代码与 `render_launchd_plist` 复用；为避免改动当前登录项未实际启用 |
| 原生通知 | 已接入，未目视验证 | `tauri-plugin-notification` + 权限请求 + 仅在连接/Agent 状态转换时调用；无法查看通知中心 |
| 崩溃隔离 / Agent 持续采集 | 已验证 | `kill -9` 桌面进程后 Agent 继续同步 |
| 桌面重启不重复注册设备 | 已验证 | 重启后设备数仍 3、`device_id` 不变 |
| 首次启动 4 步引导 | 已交互验证（预览） | 真实点击 `ob-test` / `ob-roots-next` / `ob-agent-next` 产出 step2–4 截图 |
| Web 版本继续正常 | 测试通过 | 全 workspace 测试 + 新 `/dashboard/shared.js` 测试；`ago` 共享实现有降级 |

## 7. 性能测量

工具：`ps` 在当前环境被系统拒绝（`operation not permitted`），改用 Swift + `libproc`（`proc_pid_rusage`）对进程采样 5 秒。

| 进程 | 物理内存（phys_footprint） | CPU（5s 采样） | 备注 |
|---|---|---|---|
| `MyPulse.app` release 主进程（空闲 / SSE 已连接） | **34.1 MiB** | **0.01%** | PID 91772，`proc_pid_rusage` 采样 |
| WebKit 内容进程（release 对应的新增进程） | **126.7 MiB** | 0.02% | PID 93778，系统 XPC 子进程，ppid=1；按启动时间关联，无法 100% 归属 |
| 合计（release，桌面端相关） | ≈ 161 MiB | ≈ 0.03%（空闲） | |
| **活跃**：release 主进程 + 内容进程（连续 12 次 `git commit` / 约 12s，SSE 实时推送 5 条新事件） | 40.8 MiB + 96.9 MiB | **0.01% + 0.01%** | PID 74471 / 74822；活动数 12 → 17，界面实时刷新无卡顿 |
| `mypulse-desktop` debug 主进程 | 42.5 MiB | 0.00% | 对照，未 strip |
| debug 期间候选 WebKit 内容进程 | 75.0 MiB | 0.00% | 同上，按时间关联 |

说明：release 构建关闭了 strip/LTO（见 §8），实际内存会略低；数据更新时的 CPU 峰值未采样，不作结论。设计上：SSE 驱动、无轮询服务端（仅本地 Agent IPC 7s 一次，窗口隐藏时停止）、无 `backdrop-filter` 窗口级动画、SVG 图表仅在数据/尺寸变化时重绘、列表只渲染当前视图。

## 8. 发布构建

见 `docs/desktop-client.md` §4。构建时发现：workspace `[profile.release]` 的 `strip = true` + `lto = "thin"` + `codegen-units = 1` 在本机 macOS 27 + Rust 1.97 下导致 proc-macro 动态库加载失败（`mis-aligned LINKEDIT string pool` / `can't find crate for *_derive`）。使用
`CARGO_PROFILE_RELEASE_STRIP=none CARGO_PROFILE_RELEASE_LTO=off CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16` 重新构建后解决（不修改 workspace 全局 profile，避免影响其他 crate 的产物）。产物：

- `target/release/bundle/macos/MyPulse.app`（19.69 MiB，ad-hoc 签名，`CFBundleIdentifier=dev.mypulse.desktop`，`CFBundleName=MyPulse`，`LSMinimumSystemVersion=13.0`），已实际启动验证（`ui ready ... cursor=353`，窗口 `MyPulse` 1280×821）。
- `target/release/bundle/dmg/MyPulse_0.1.0_aarch64.dmg`（6.8 MB）：Tauri CLI 自带的 `bundle_dmg.sh` 在本机 macOS 27 上因 `grep` 解析 `/dev/disk4s` 失败（`unable to proceed ... interstitial disk image was not found`），因此先由 Tauri 生成 `.app`，再用 `hdiutil create -volname MyPulse -srcfolder macos/MyPulse.app -ov -format UDZO dmg/MyPulse_0.1.0_aarch64.dmg` 生成（无自定义背景的标准 DMG）。

## 9. 剩余差异与待办

- 真实 `NSVisualEffectView` 窗口像素截图缺失（权限）——上线前补拍；当前预览只能验证布局/字体/配色与模拟材质。
- Token Monitor 的 3D 天际线、刘海面板、Edge Dock、悬浮气泡与菜单栏弹窗未复刻（不在本线范围）。
- 托盘菜单点击、通知横幅、launchd 实际注册未做交互验证。
- 应用内登录/OAuth 未实现（复用 CLI 身份）。
- PR #9 合并后需按 `docs/desktop-presence-compatibility.md` §5 执行回归（presence 五态真实数据、迁移项目、正常停止立即离线）。
