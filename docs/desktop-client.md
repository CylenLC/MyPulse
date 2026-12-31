# MyPulse Desktop（Tauri 2 原生 macOS 客户端）

分支：`feat/desktop-client`（独立 worktree 开发）。首版面向 macOS 13+，保留 Linux / Windows 扩展边界。

## 1. 职责分离 / Architecture

```
┌──────────────────────────── MyPulse Desktop (Tauri 2) ───────────────────────────┐
│  WKWebView: ui/index.html + css/tokens.css + css/app.css + js/app.js + shared.js │
│      │  window.__TAURI__.core.invoke / event.listen （无 token、无网络权限）        │
│  Rust core (crates/mypulse-desktop/src)                                           │
│    main.rs      命令注册、窗口生命周期、关闭到菜单栏、通知、诊断 sink                 │
│    bridge.rs    server HTTP 客户端 + SSE 中继 + 生成号取消 + desktop.log            │
│    agent.rs     Unix Socket IPC / 启停 Agent / 配置读写 / launchd 助手              │
│    settings.rs  Desktop 偏好 + 钥匙串令牌（0600 文件兜底）                           │
│    tray.rs      菜单栏图标与动态菜单                                                 │
│      │ HTTP/SSE（Bearer 仅存在于 Rust 侧）       │ Unix Socket NDJSON（mypulse-core）│
└──────┼────────────────────────────────────────────┼──────────────────────────────┘
       ▼                                            ▼
  mypulse-server（身份/聚合/事件/SSE）          mypulse-daemon（独立后台进程，持续采集）
```

- **Agent 不内嵌**：桌面端通过 `mypulse-core` 的 `ipc::ipc_call` 读取状态、暂停 / 恢复、触发 shutdown，并通过 `nohup … &` 脱离进程组启动独立的 `mypulse-daemon`。关闭窗口或桌面应用崩溃不会影响采集。
- **业务逻辑共享**：`web/shared/mypulse-shared.js` 是唯一事实来源，包含格式化、事件元数据、`DashboardState` 纯选择器（`derive.overview / activityByHour / activityByDay / activityByProject / memberView / projectView / filterActivity`）、可观察 Store 与 transport 无关的 API facade。Web 端通过 `/dashboard/shared.js` 加载（已用共享相对时间与事件标签），桌面端打包同一文件（`ui/shared/`，`scripts/sync-shared-ui.sh` 同步，`cargo test -p mypulse-desktop` 校验字节一致）。
- **平台专属边界**：窗口材质（`tauri.conf.json` + `apply_material`）、tray、通知、launchd、目录选择器都在 Rust 模块内隔离，前端只调用语义化命令。

### Rust 命令（白名单）

| 命令 | 说明 |
|---|---|
| `bootstrap` | 返回偏好、Agent 快照（不含 access token）、服务器 URL 与是否已存看板令牌、桌面版本 / 自启状态 |
| `server_probe(url, token?)` | 校验 `http(s)` URL，测试 `/healthz`、`/me`、`/state`，不落盘 |
| `save_server(url, token?, clearToken?)` | 保存 URL；令牌写入登录钥匙串（失败则 0600 文件）；重启 SSE 中继 |
| `server_state` / `server_health` / `server_me` / `server_activity(after, limit)` | Rust 侧附带 Bearer 的只读请求；`activity` 用于加载最多 500 条历史 |
| `save_preferences(theme, glassOpacity, material, notifications, onboardingComplete)` | 校验并规范化偏好，应用材质 |
| `apply_material(native)` | 启用 / 移除 `hudWindow` 窗口效果 |
| `stream_start` | 启动 / 替换 SSE 中继 |
| `agent_status` / `agent_start` / `agent_stop` / `agent_restart` / `agent_pause` / `agent_resume` / `agent_doctor` / `agent_logs` | Agent 管理（IPC + 独立进程） |
| `agent_save_discovery(roots, exclude)` | 通过 `mypulse_core::discovery::validate_scan_root` 校验根目录（拒绝 `/` 与整个 HOME）后写回 `config.toml` |
| `agent_pick_directory` | macOS `osascript` 选择文件夹（不引入文件系统插件） |
| `agent_set_autostart(enabled)` / `desktop_set_autostart(enabled)` | 写 / 删 launchd plist 并 `bootstrap` / `bootout` |
| `notify(title, body)` / `tray_refresh(status)` / `show_window` / `report_client` | 通知（受偏好开关约束、长度截断）、托盘状态、窗口显示、诊断日志 |

### SSE 中继

1. 前端 `listen("mypulse://stream")` 后调用 `stream_start`；Rust 生成号 +1 使旧任务失效。
2. `bridge.rs` 用 `reqwest` 流式读取 `text/event-stream`，解析 `event/id/data`，以 `{kind:"state"|"update"|"connection", data}` 事件发给前端；连接断开自动重连（800ms 起指数退避至 8s），携带 `Last-Event-ID`（`?since=`）续传，服务端返回新的 `state` 帧时全量对齐。
3. 前端 `update` 帧只合并活动项并 debounce 320ms 拉取一次 `server_state`，不进行高频轮询；Agent 状态通过本地 IPC 每 7s 刷新（窗口隐藏时暂停）。
4. 诊断写入 `settings.data_dir()/desktop.log`（不含 token）：启动、保存配置、SSE 连接 / 结束、前端 `ui ready` / 渲染错误。

## 2. 原生能力 / Native features

| 能力 | 实现 |
|---|---|
| 窗口玻璃 | `hudWindow` + `followsWindowActiveState` + `transparent` + `active` 窗口；`titleBarStyle: Overlay` + 原生交通灯（`trafficLightPosition 18,26`）；14px 圆角由系统窗口 + `windowEffects.radius` 提供 |
| 关闭窗口 | `WindowEvent::CloseRequested` → `prevent_close()` + `hide()`，Dock 点击（`RunEvent::Reopen`）或托盘"打开 MyPulse"恢复；真正退出走托盘菜单 |
| 菜单栏托盘 | 模板图标（`icons/tray.png`，`icon_templated`），动态菜单：Agent 状态 / Server 连接 / 当前工作项目 / 打开 / 暂停或恢复采集 / 启动或停止 Agent / 设置… / 退出；左键点击即弹出菜单 |
| 首次启动 | 4 步玻璃面板：连接服务器（探测并显示成员 / 项目数）→ 选择扫描目录（复用 CLI 配置，不默认扫 HOME）→ 启动 / 检测独立 Agent → 确认进入 Dashboard；支持复用 `mypulse init/login` 的既有身份与 `device_id` |
| 通知 | `tauri-plugin-notification`：仅在连接中断 / 恢复、Agent 异常停止时触发；测试通知入口；权限由 `__TAURI__.notification.requestPermission()` 申请 |
| 开机自启 | Agent：`~/Library/LaunchAgents/dev.mypulse.daemon.plist`（指向真实 daemon 二进制，`render_launchd_plist`）；桌面：`dev.mypulse.desktop.plist`；均用 `launchctl bootstrap gui/<uid>`，失败回退 `load -w` |
| 凭证 | 看板令牌：`security add/find-generic-password`（`dev.mypulse.desktop` / `dashboard-token`），失败回退 0600 文件；不写入 `settings.json`，不传给前端；Agent 的设备令牌由 `mypulse_core::auth::load_credentials` 读取 |
| 设置 | 服务器、身份与设备、扫描目录 / 忽略目录（CRUD 后保存并自动重启 Agent）、采集状态与隐私开关只读展示、启动与后台、通知、主题 / 材质 / 透明度 / 辅助功能、Agent 状态 / 诊断 / 日志 |
| 页面 | 总览、成员（列表 + 详情）、项目（列表 + 详情）、活动（成员 / 项目 / 类型 / 时间 / 搜索筛选 + 历史加载 + 新事件悬浮提示）、设置 |
| 键盘快捷键 | `⌘,` 设置 · `⌘R` 立即刷新（数据 + Agent）· `⌘1…⌘5` 切换五个视图 |

## 3. 安全 / Security

- **Capabilities 最小化**：`capabilities/default.json` 仅 `core:default`、`core:window:allow-start-dragging`、`notification:default`；无 shell、无 fs、无 http 插件。自定义命令为固定白名单（见上表），不接受任意路径 / 任意 URL / 任意方法。
- **CSP**：`default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data: https:; connect-src 'self' ipc: http://ipc.localhost; font-src 'self' data:`；前端无内联 `<script>`、无远程脚本 / 样式、无 CDN。
- **凭证隔离**：看板令牌只在 Rust 侧读取并附加；`bootstrap`、日志与错误信息都不包含 token。桌面设置文件 `settings.json` 以 0600 写入（`mypulse_core::config::restrict_file`）。
- **服务器 URL**：仅接受 `http://` / `https://` 且必须含 host，拒绝 `file:`、`javascript:`、空 host 与含空白字符的输入（有单元测试）。
- **扫描范围**：`agent_save_discovery` 使用项目既有 `validate_scan_root`，拒绝文件系统根、HOME 及 HOME 祖先；保留"至少一个根目录"约束。
- **通知内容**：仅固定模板文本，不含活动数据细节；长度截断到 80/240 字符。
- **不上传敏感内容**：桌面端自身不采集、不上传任何源码或对话；采集完全沿用现有 Agent 的隐私过滤与开关。

## 4. 构建与运行 / Build, run, package

前置：macOS 13+，Rust **1.97+**（Tauri 2.13 的 `cargo-platform 0.3.5` 要求 rustc ≥ 1.97；例如 `rustup toolchain install 1.97.0`）、Xcode Command Line Tools。无需 Node 即可构建（前端是静态资源，无打包步骤）；打包 `.app/.dmg` 使用 `npx @tauri-apps/cli@2`。

```bash
# 1. Debug 构建
cargo +1.97.0 build -p mypulse-desktop

# 2. 本地运行（复用演示团队 Agent 与 Server）
MYPULSE_HOME=$PWD/.demo-team/alice \
MYPULSE_DAEMON_BIN=$PWD/target/release/mypulse-daemon \
MYPULSE_DESKTOP_DIR=/tmp/mypulse-desktop-test \
  ./target/debug/mypulse-desktop
# settings.json: { "server_url": "http://127.0.0.1:8788", "onboarding_complete": true }
# 首次使用可省略 onboarding_complete，即进入 4 步新手引导。

# 3. 测试 / 静态检查
cargo +1.97.0 test -p mypulse-desktop
cargo +1.97.0 fmt --all -- --check
cargo +1.97.0 clippy --workspace --all-targets -- -D warnings
node --check crates/mypulse-desktop/ui/js/app.js crates/mypulse-desktop/ui/js/charts.js web/shared/mypulse-shared.js

# 4. Release 打包（在 crates/mypulse-desktop 下执行；使用 Tauri CLI）
cd crates/mypulse-desktop
# 注意：workspace 的 release profile（strip=true + lto=thin + codegen-units=1）在本机
# macOS 27 + Rust 1.97 下会让 proc-macro dylib 加载失败（mis-aligned LINKEDIT string pool）。
# 打包时用环境变量覆盖（不改动 workspace 全局 profile）：
CARGO_PROFILE_RELEASE_STRIP=none CARGO_PROFILE_RELEASE_LTO=off \
CARGO_PROFILE_RELEASE_CODEGEN_UNITS=16 CARGO_BUILD_JOBS=4 \
RUSTUP_TOOLCHAIN=1.97.0 npx --yes @tauri-apps/cli@2 build --bundles app,dmg
# 产物：target/release/bundle/macos/MyPulse.app 与 target/release/bundle/dmg/MyPulse_0.1.0_aarch64.dmg
```

环境变量：

- `MYPULSE_HOME`：Agent home（默认平台数据目录；演示环境指向 `.demo-team/<member>`）。
- `MYPULSE_DAEMON_BIN`：显式指定 `mypulse-daemon`；否则依次查找桌面二进制同级目录、`PATH` 中的 `mypulse-daemon`、`mypulse`（追加 `daemon` 子命令）。
- `MYPULSE_DESKTOP_DIR`：覆盖桌面设置 / 诊断日志 / 令牌兜底文件目录（默认 `~/Library/Application Support/dev.mypulse.desktop`）。
- `MYPULSE_DESKTOP_DASHBOARD_TOKEN`：覆盖看板令牌（仅本地开发 / 自动化用）。
- `MYPULSE_CREDENTIAL_BACKEND=file`：让 `mypulse-core` 使用演示用 0600 凭据文件（演示环境）。

### 预览 / 截图工具（仅开发）

```bash
# 真实 UI 资源 + Tauri 垫片，代理到真实 Server 与 Agent home
python3 scripts/desktop_preview.py --port 4173 \
  --agent-home $PWD/.demo-team/alice --cli $PWD/target/release/mypulse \
  --wallpaper-dark /tmp/wallpaper-dark.jpg --wallpaper-light /tmp/wallpaper-light.jpg

# 截取任意页面（可传 --eval 执行点击 / 滚动）
python3 scripts/capture_desktop_preview.py \
  --url "http://127.0.0.1:4173/?theme=dark&wallpaper=dark&frame=1" \
  --out /tmp/overview.png --width 1360 --height 900 --scale 2 --wait 3
```

`scripts/desktop_preview.py` 只用于视觉迭代与无屏幕录制权限环境下的文档截图；生产应用从不加载它。

## 5. 已知限制与待集成 / Limits and integration notes

1. **原生窗口截图的权限限制**：当前构建环境未获得 macOS"屏幕录制"权限，`screencapture` 与 CoreGraphics 窗口截图都被系统拒绝，因此文档截图来自预览环境（同一份 UI 资源 + `backdrop-filter` 模拟材质），不是真实 `NSVisualEffectView` 的像素；真实 Tauri 进程的启动、WebView 渲染（`ui ready`）、SSE 连接与窗口存在已通过诊断日志与 `CGWindowList` 验证。需要在有屏幕录制权限的机器上补拍一轮真实窗口截图归档。
2. **Token Monitor 实时窗口**：本机虽在运行 Token Monitor，但同样受截图权限限制；参考图使用其官方 showcase 截图（MIT，已署名）。
3. **应用内身份注册**：首次启动复用 `mypulse init/login` 产生的配置、凭证与 `device_id`，不重复注册设备；应用内 OAuth / enrollment token 注册需与开发线 A 的桌面登录接口对接后在引导第 1 步接入。
4. **AI 编程工具会话**：活动与会话模型已展示 `source`、objective、step、blockers、test 状态；Claude Code / Codex 适配器字段与真实会话来源待开发线 D 接口可用后接入（当前真实数据来自 CLI `mypulse session` 与 Git watcher）。
5. **托盘 / 通知 / launchd 的交互验证**：托盘图标与菜单已成功创建且应用驻留无崩溃，但本环境无法进行鼠标点击与系统通知横幅的可视化确认；`agent_set_autostart` / `desktop_set_autostart` 未在真实登录会话中启用（避免修改当前用户的登录项），仅通过代码路径与 clippy 检查。
6. **长列表性能**：活动视图一次最多加载 500 条并直接渲染（当前演示数据 12 条）；超大数据集应增加虚拟滚动或分页窗口。
7. **3D 天际线**：MyPulse 采用 2D SVG 活动天际线而非 Token Monitor 的 WebGL 3D 地形；视觉语言（蓝色柱体、透明背景、峰值提示）一致，未复刻 3D 交互。
8. **分发**：Release `.app` 为本地 ad-hoc 构建，未使用 Developer ID 签名 / 公证；分发前需配置签名与 notarization。
9. **跨平台**：Linux / Windows 未构建验证；窗口材质不可用时自动退化为纯色窗口；Agent 本地 IPC 目前仅 Unix。
10. **Linux 字体与窗口装饰**：保留 `cfg` 边界，但未做平台专项适配。
11. **PR #9（身份迁移 / presence）**：见 `docs/desktop-presence-compatibility.md`；该 PR 在本次交付时仍为 OPEN，本线已完成前向兼容（presence 五态、新事件标签、项目 lifecycle），合并后需同步 `main` 并执行该文档 §5 的回归清单。
