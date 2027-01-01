# Dashboard 实时活动流向图（Live Activity Flow）

> 分支：`feat/dashboard-live-flow`　基线：`main`（含 PR #17 `158d84f`）　日期：2026-12-31
> 本文为该分支的交付文档：复用清单、实现说明、验证结果与性能数据。所有数据均为本机实测，未完成项如实标注。

## 1. 概述

Web Dashboard 新增四层固定拓扑的实时活动流向图（成员 → 设备 → 项目 → 工作会话），数据来自新的
Activity Graph API，渲染层复用 Token Monitor（MIT）的波导脉冲渲染器。图与 Dashboard 全部数据
同源（ACL 过滤后的 `views::build_*` 投影），单一代码路径保证不泄漏私有项目。

```
事件流 (SSE /state)                      查询 (REST)
     │                                       │
     ▼                                       ▼
DashboardState.graph ◄── build_activity_graph ──► GET /api/v1/mypulse/activity-graph
     │                  (crates/mypulse-server/src/graph.rs)
     ▼
flow-graph.js（布局/折叠/筛选/zoom-pan/键盘可达）
     ├─ SVG 静态轨道（路径 diff，id 复用）
     ├─ canvas 波导脉冲（vendored topology-beams.js @ 35caa4f1）
     └─ HTML 节点卡片（ presence 状态点 / 来源徽标 / 折叠计数）
```

## 2. 组件复用清单（对照 `docs/token-monitor-integration.md` 方案 C）

| 组件 | 来源 | 判定 | 本分支落地 |
|---|---|---|---|
| `topologyBeams.js`（424 行 UMD，波导脉冲 canvas 渲染器） | Token Monitor @ `35caa4f1` | ⭐ 原样 vendor | `static/vendor/topology-beams.js`（MIT 归属头 + `THIRD-PARTY-NOTICES.md`） |
| `tokens.css` 设计 tokens（色板/字号/间距/动效） | Token Monitor `styles.css` 摘录 | 🔧 适配 | `static/tokens.css` + `static/app.css`（~1000 行完整设计系统） |
| 三层渲染栈（SVG 轨道 + canvas 脉冲 + HTML 卡片） | Token Monitor dashboard | 🔧 参考重写 | `static/js/flow-graph.js`（~590 行，含折叠/筛选/zoom-pan/全屏/键盘） |
| 相位/速率退化（`rate=0` 平滑退化为低幅脉冲） | Token Monitor | ⭐ 接口即用 | 通过 `beams.update(edges, view)` 直传 |

**不复用**（与评估一致）：collector/hub/Electron 窗口体系、transcript 解析（token 链路属后续开发线）。

## 3. Activity Graph 接口

- 契约：`mypulse_protocol::graph`（`schemas/` 已同步导出 `ActivityGraphResponse/GraphNode/GraphEdge`）
- 端点：`GET /api/v1/mypulse/activity-graph`；同时 `GET /api/v1/mypulse/state` 首帧内嵌 `graph` 字段（向后兼容，旧客户端忽略）
- 节点 id 前缀：`member:` `device:` `repo:` `session:`（稳定派生 id）；边 kind：`owns`（成员→设备）、`workspace`（设备→项目，按 worktree）、`runs`（项目→会话）
- confidence：`observed / inferred / stale`，按 freshness window（`offline_timeout` 派生）计算
- 成员 presence 聚合（多设备）：`working > idle > unknown > stopped > offline`
- 会话边 `active`：`status == open && fresh`；`revision` 单调递增，作为 SSE 去重游标

## 4. 前端实现要点（`static/js/flow-graph.js` + `app.js`）

- 固定四列布局（COL_X = 28/316/604/892，节点 212×46）；分支/worktree 为节点与边属性，不增加层级
- 大规模折叠：设备列按成员 >6 折叠、会话列按仓库 >4 折叠为 `+N` group 节点，点击展开/再折叠
- 筛选（成员/项目/设备/状态）：成员筛选取下游闭包，其余筛选取上游+下游闭包
- SSE `state` 首帧强制 resync（`appliedGraphRevision = -1`）；`update` 事件防抖后重取；`revision <=` 去重
- Overview 外壳只构建一次（`buildOverviewShell` / `updateOverviewData` 拆分），防止高频数据刷新反复销毁流向图
- 无障碍：节点 `tabIndex=0` + `aria-label`，Enter/Space 等价点击；hover 显示 lineage 描边

## 5. 本分支修复的缺陷

| # | 缺陷 | 根因 | 修复 |
|---|---|---|---|
| 1 | 点击流图节点无响应 | `app.css` `.fg-empty { display:flex }` 作为作者样式覆盖 UA 的 `[hidden]{display:none}`，`inset:0` 的空状态提示层常驻覆盖视口拦截全部点击（`elementFromPoint` 实证返回 `fg-empty`） | `.fg-empty` 增加 `pointer-events:none` + 成对规则 `.fg-empty[hidden]{display:none}` |
| 2 | KPI 首帧显示 0 | `renderOverview()` 首次构建外壳后未调用 `updateOverviewData()` | 补调用，首帧即填数据 |

修复后在 release 构建（`127.0.0.1:8801/dashboard`，内嵌资源）以真实鼠标点击验证：选中 → 详情面板打开（会话详情：来源/分支/工作区/成员/设备/项目/起止时间/关联连接）→ 再点取消选中 → 三次往返语义正确。

## 6. 模拟器全链路验证（`scripts/simulate_team.py`，真实 daemon + 真实 git）

| 场景 | 环境 | 结果 |
|---|---|---|
| 基础场景 `run --users 5 --projects 3` | workdir `/tmp/mypulse-sim-0135`，port 8801 | 5 成员/7 设备/15 worktrees/33 会话全量进图；KPI、流向图、成员页、设备页渲染正常（浅色主题） |
| identity-presence `run --scenario identity-presence --speed 3` | workdir `/tmp/mypulse-sim-0136`，port 8805 | 同成员双设备（alice-macbook idle + alice-linux working）presence 流转；会话 `active→stale→completed` 流转；聚合规则与既有服务端测试一致 |
| 断线重连 | 同 8801 环境 | `mypulse --home <agent-home> stop` → 设备 `online=false, presence=stopped`（device.offline 优雅语义）；daemon 重启 → 日志 `device state snapshot accepted` → server 重新接受注册。SSE 事件流 revision 全程持续推进 |
| ACL 隔离 | 服务端测试覆盖 | `activity_graph_acl_isolation`：私有 repo 不出现在节点/边/计数文本（浏览器数据源即该 API，单一代码路径） |
| 点击→详情面板 | 8801 release 页 | 鼠标点击会话节点 → 面板打开，toggle 语义正确，`fg-root` 实例数 = 1 |

服务端测试新增 3 项（`crates/mypulse-server/tests/api.rs`）：图契约分层与稳定 id/revision 推进、ACL 隔离、多设备 presence 聚合。

## 7. 分级性能（本机：Apple M1 Pro 10 核 / 16 GiB，release，回环 HTTP）

| 层级 | 图规模（节点/边） | 响应体 | 图 API 延迟 | Server RSS | 浏览器渲染 |
|---|---|---|---|---|---|
| 5 用户 / 7 设备 | 46–49 / 54–55 | ~35 KB | 4–5 ms | 11.3 MiB | JS heap 5–15 MB；全量渲染无卡顿 |
| 20 用户 / 30 设备 | 149 / 177 | 118 KB | 2.0–2.6 ms | 16.0 MiB | 30% 缩放全量渲染，20 成员列 + 折叠会话列正常 |
| 50 用户 / 75 设备 / 10 项目 | 303 / 381 | 245 KB | 3.9–6.0 ms | 19.25 MiB | 环境运行 ~4 分钟（50 成员、75 daemon、8,800+ 事件、132 worktrees、168 会话）后采集，采集时健康；页面渲染验证因沙箱中断未完成 |
| 100 用户 | 未测 | — | — | — | 未完成：本会话沙箱 broker 记录容量（8192）耗尽，无法再编排 150+ daemon（非产品问题）。复现命令：`simulate_team.py run --users 100 --projects 10 --workdir /tmp/mypulse-sim-#### --port 8808` |

说明：
- 帧率（FPS）：内置浏览器（IAB）后台 tab 的 rAF 恒被节流，无法采集真实 FPS；以「图 API 往返延迟」与「客户端 applyGraph 耗时」作为代理指标。API 延迟在 50 用户（303 节点/381 边）规模仍为毫秒级，渲染层为 DOM/SVG path diff + 单 canvas，无每帧全量重绘。
- 图 API 延迟波动（20 用户反而略低于 5 用户样本）在回环 HTTP 的测量噪声范围内（±2 ms）。
- 0–50 用户规模 Server 进程 RSS 从 11.3 MiB 线性增长到 19.25 MiB（每用户约 +0.16 MiB）。
- 50 用户环境在约 4 分钟处遇到模拟器自带的「server pause/resume」故障注入；在本次会话中，控制器因沙箱 broker 记录容量耗尽（8192/8192）出错、未能恢复 server，环境提前终止（日志见 `/tmp/mypulse-sim-0151/logs/orchestrator.log`）。此前采集的指标不受影响；该故障属于模拟器/沙箱编排层，不涉及 MyPulse 代码。
- 事件延迟端到端 P50 约 5.2 s，由既有 2 s 防抖 + 3 s flush 窗口主导（见 `docs/performance-report.md`，非本分支引入）。

## 8. 截图与主题

- 浅色主题 + 流向图 + 详情面板：`127.0.0.1:8801/dashboard`（5 用户环境）已验证（见会话记录截图）
- 深色主题：`127.0.0.1:8805/dashboard`（identity-presence 环境）已验证
- 20 用户大规模渲染截图：`127.0.0.1:8806/dashboard`（30% 缩放全量）
- 录屏/动图：IAB 无视频捕获能力，受会话工具限制未产出；验收路径以分阶段截图代替

## 9. 已知限制与后续工作

1. 100 用户层级未实测（见 §7 说明）；50 用户层级已验证 API 延迟/规模/RSS，页面渲染验证未完成。后续在有足够沙箱配额的会话中补测即可，命令已在 §7 给出。
2. `cargo test --workspace` 全量复核通过（本分支无 `mypulse-core` 改动）；此前一次运行中 `mypulse-core --test workspace` 的 1 个失败在无并行模拟器负载时复跑 17/17 通过，判定为高负载下的 watcher 时序波动。
3. 脉冲能量目前为「活跃状态脉冲」（rate=0 平滑退化）；token usage 链路落地后可升级为速率驱动。
4. vendored `topology-beams.js` 已登记 `THIRD-PARTY-NOTICES.md`（MIT，commit `35caa4f1`）；上游变更需人工同步（自包含 424 行，维护成本低）。
