# 开发线 C × PR #9（身份迁移与设备 presence）兼容性检查

检查时间：2026-12-31 16:35（Asia/Shanghai）。PR #9 `fix/identity-presence` 在检查时仍为 **OPEN**（`gh pr view 9` → `state: OPEN`, `mergedAt: null`），head `35cefec193fe41e9a943f38e42e0195f34826eb8`；本开发线**没有**合并、复制或修改其核心实现，只在桌面端/shared client 中按公开接口契约做前向兼容。

阅读材料：`PR #9` 变更（`git show pr-9:docs/identity-presence.md`、`crates/mypulse-protocol/src/{models,events,api}.rs` diff、`crates/mypulse-server/src/views.rs` diff）以及 `web/shared/mypulse-shared.js`、桌面端 `ui/js/app.js`、`src/tray.rs`。

## 1. 结论

| 维度 | 兼容性 |
|---|---|
| 协议版本 | `schema_version` 仍为 1；新增字段全部可选、新增事件为追加 → 旧桌面端可反序列化新响应 |
| 旧服务端（main） | 新桌面端兼容：响应缺少 `presence` / `lifecycle` 时走隔离的遗留回退，不会崩溃 |
| 新服务端（PR #9） | 新桌面端直接使用 `DeviceView.presence`、`repositories.lifecycle` / `merged_into`、新事件标签 |
| Rust 侧 | 桌面端不直接反序列化这些结构，SSE 帧原样转发 `serde_json::Value` → **零 Rust 协议耦合** |
| Web 端 | PR #9 自己更新了 `crates/mypulse-server/static/app.js` 的 presence 文案；本开发线的 shared 模块是追加式修改，合并时只需保留 server 端改动 |
| 需要的调整 | 仅前端/shared 展示层（见 §3），已在 `feat/desktop-client` 完成 |

## 2. 接口变更 → 本开发线影响

| PR #9 变更 | 本开发线原实现 | 影响 / 处理 |
|---|---|---|
| `DeviceView.presence`: `working / idle / stopped / unknown / offline` | 用 `device.online` + 成员开放会话推断状态 | **已改为 presence 驱动**：`memberView` 只聚合服务端 `presence`；`working` 只等于 `presence == "working"`，不再用 `online` 或会话数替代。`online` 仅保留服务端聚合语义用于"在线人数" |
| `DeviceView.online` 只在 `working/idle` 为 true | 作为在线标记、且在会话过期后显示错误状态 | 已更新：设备在线态/徽标由 presence 决定；成员在线数继续用 `member.online`（服务端聚合），"正在工作"统计改为 `status === "working"` |
| `device.offline` 正常退出通知 | 无 | 新增事件标签"设备离线"；成员状态可显示"已停止"（灰色）与"连接异常"（橙色 `unknown`）区分于"离线" |
| `unknown`（心跳超时未达 offline_timeout，连接中断） | 原来统一显示离线 | 新增 `.status-dot.is-unknown`、"连接异常"标签、筛选/排序与托盘状态文案 |
| `repository.migrated` | 无 | 新增事件标签"项目身份迁移"；`eventCategory` 已归类到项目（violet） |
| `repositories.lifecycle` / `merged_into`，列表只返回 active | 直接展示全部返回项目 | `projectView` 追加 `lifecycle` / `mergedInto`；非 `active` 显示"历史/孤立"徽标，`merged_into` 显示迁移去向；当前列表由服务端保证只返回 active |
| `workspace_id` / `local_repository_id` 迁移稳定；会话/工作区跟随新 `repository_id` | 项目详情按 `repository_id` 关联 worktree/session；活动按 `repository_id` 过滤 | 活跃数据自动跟随新 ID。历史活动若仍携带旧 `repository_id`，项目详情"最近事件"可能少算旧身份时期的事件（见 §5 风险） |
| 心跳/快照 `generation` 字段 | 不消费 | 无影响（Rust 原样转发 JSON；前端忽略未知字段） |
| SQLite migration v5 / daemon 生命周期 | 不访问服务端数据库、不内嵌 daemon | 无影响；桌面端 `agent_start/stop` 仍通过 IPC + 独立进程，daemon 正常退出时由 PR #9 逻辑发送 `device.offline` |

## 3. 本开发线已完成的调整（仅限桌面端与 shared client）

1. `web/shared/mypulse-shared.js`（同步到 `crates/mypulse-desktop/ui/shared/`）：
   - 新增 `PRESENCE_LABELS`（正在工作 / 空闲 / 已停止 / 连接异常 / 离线）、`presenceLabel`、`presenceIsOnline`、`devicePresence(device, legacyMemberHasOpenSession)`。
   - `devicePresence` 在响应带 `presence` 字段时**只读该字段**；仅当连接旧服务端（字段缺失）时才回退到 `online + 开放会话` 的旧行为，回退逻辑集中在单个函数并注明"旧服务端兼容"。
   - `memberView`：`status` / `presence` 由成员各设备 presence 按优先级 `working > idle > unknown > stopped > offline` 聚合；`working` 字段仅供"正在工作"判断；`onlineDevices` 由 presence 在线定义计数；`online` 仍取 `member.online`。
   - `overview.activeMembers` 改为 `working` 计数（语义从"专注中"改为"正在工作"）。`devices` 在线计数也按 presence。
   - 事件标签新增 `repository.migrated` → "项目身份迁移"、`device.offline` → "设备离线"；`eventCategory` 已映射到 `repo` / `device`。
   - `projectView.projectView` 增加 `lifecycle`（缺省 `active`）与 `mergedInto`（缺省 null）。
2. 桌面端 `ui/js/app.js` / `ui/css/app.css`：
   - 状态点新增 `.is-working` / `.is-unknown` / `.is-stopped`；成员行、成员详情、设备列表、概览成员卡全部使用 `presenceLabel`。
   - 成员详情"设备与智能体"逐设备显示 presence 胶囊（正在工作 / 空闲 / 已停止 / 连接异常 / 离线）与对应状态点。
   - 侧边栏 Agent 卡与托盘菜单：区分"Agent 正在工作 / Agent 空闲 / Agent 已停止 / Agent 连接异常 / Agent 未运行 / Agent 未配置 / Agent 已暂停"；连接状态单独一行"服务器实时连接 / 连接异常 / 连接中"；`refreshTray` 使用同一组文案。
   - 本地 Agent 进程状态（IPC）与服务器 presence 分离：IPC 决定进程是否运行，presence 决定工作状态展示；若进程在运行但服务器状态为 `stopped/unknown` 则按 presence 显示，避免把"进程活着"误报为"正在工作"。
   - 托盘触发的 stop/restart 不再触发"Agent 异常停止"通知；正常停止与异常断开区分。
   - 项目列表/详情显示 `lifecycle` 与 `merged_into` 徽标（防御式，服务端当前只返回 active）。
3. 预览/验证设施（非产品代码）：
   - `scripts/desktop_preview.py` 新增 `?presence=demo` 夹具：基于真实演示数据，为 Alice 添加 working + stopped 设备、Bob 添加 idle + unknown 设备、Carol 设为 offline，并追加预览成员 Dana（stopped）。仅用于在 PR #9 合并前验证五种 presence 的组件呈现，界面截图标记"preview fixture"。**产品代码没有任何写死/合成数据。**

## 4. 已执行的验证

- **shared 单元校验（Node）**：10 组 presence 聚合矩阵（`working` 优先、`idle` 与 `unknown` 并存、`stopped` 与 `offline` 并存、多设备等）全部通过；旧设备无 `presence` 字段时回退为 `idle`；`presenceLabel` 与 `repository.migrated` 标签断言通过。
- **旧服务端（main，无 presence 字段）**：预览环境中 `memberView` 走遗留回退，三位有活跃会话的成员显示"正在工作"，`online` 计数不变 → 向前兼容成立。
- **presence 夹具**：截图 `docs/design/screenshots/presence-states-preview-fixture.png`（成员页，Bob 选中）显示 4 成员 · 2 在线 · 1 正在工作；Alice 正在工作、Bob 空闲、Dana 已停止、Carol 离线；Bob 设备列表同时出现"空闲"与"连接异常"两种徽标。
- **真实 Tauri 进程（旧协议）**：仍可启动、SSE 连接、`ui ready`（改动后由于 release 构建问题重新用 debug 二进制验证，见 `docs/desktop-verification.md`）。

## 5. 剩余集成风险 / 待合并后回归

1. **合并后同步**：已用 `git merge --no-commit --no-ff pr-9` 做过 dry-run：`README.md`、`crates/mypulse-server/static/app.js`、`crates/mypulse-server/tests/api.rs` 全部自动合并，**无冲突**（随后 `git merge --abort`，未保留任何 PR #9 代码）。合并后需将 `main` 合并进 `feat/desktop-client`，在 PR #9 的 Server + Agent 上重跑桌面端回归：确认 `device.offline` 正常停止后成员显示"已停止"（而非 3 分钟后"离线"）、断连设备显示"连接异常"、迁移项目只出现新项目且 worktree/会话不丢失。
2. **历史活动的 repository_id**：迁移前产生的活动项可能保留旧 `repository_id`；项目详情"最近事件"按当前 `repository_id` 过滤，迁移后的旧活动可能不计入新项目。可考虑合并后按 `repository_name` + 迁移映射补充，或在 UI 上标注。
3. **成员级聚合优先级**：多设备成员（一台 working、一台 stopped）聚合为 working；若产品希望显示"部分设备已停止"的提示，可在成员详情设备列表查看（当前已有逐设备 presence）。该聚合口径需与开发线 B/D 确认一致。
4. **活动流中的 `device.offline`**：会在活动时间线显示"设备离线"事件；不会单独触发 macOS 通知（通知只针对连接异常 / Agent 异常 / 恢复，符合"避免噪音"要求）。若需要"成员停止工作"协作通知可后续接入。
5. **本地 Agent 与服务器 presence 的短暂不一致**：Agent 刚启动时本地 IPC 已 running，服务器 presence 可能仍为 `stopped/offline` 直到首个心跳/快照（≤ 数秒），界面会短暂显示"已停止/离线"，这不是重复判断在线状态，而是服务端权威状态尚未更新；若体验需要，可在合并后结合 `generation` 做乐观展示（需产品确认）。
6. **旧服务端的回退逻辑**：仅在响应无 `presence` 字段时启用；PR #9 服务端上线后不会执行。合并回归时需确认（检查响应确实携带 `presence`）并按计划在下一个版本移除回退，避免长期维护两套判断。
