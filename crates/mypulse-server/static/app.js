/* MyPulse 团队实时动态看板 — 原生 JS，分层结构：
 *   api 层   — fetch 封装（token、401 处理）
 *   store 层 — DashboardState / ActivityGraph 快照与 revision 去重
 *   render 层 — Overview（KPI + Live Flow + 时间线）、成员/项目/设备/
 *               会话/活动/设置视图，节点详情面板
 *
 * 实时链路：SSE `state` 首帧（快照 + 图）→ `update` 事件（cursor 推进）
 * → 防抖重取 /state。图 revision 取自服务端 stream cursor，可去重与断线
 * 恢复。所有数据来自服务端可信投影，本文件不做任何业务推断。
 */
(function () {
  "use strict";

  /* ================= api 层 ================= */
  var token = readToken();
  var oauthConfigured = false;
  var me = null;

  function readToken() {
    var params = new URLSearchParams(window.location.search);
    var fromUrl = params.get("token");
    if (fromUrl) {
      try { sessionStorage.setItem("mypulse-dashboard-token", fromUrl); } catch (e) {}
      return fromUrl;
    }
    try { return sessionStorage.getItem("mypulse-dashboard-token") || ""; } catch (e) { return ""; }
  }

  function withToken(path) {
    if (!token) return path;
    return path + (path.indexOf("?") >= 0 ? "&" : "?") + "token=" + encodeURIComponent(token);
  }

  async function api(path) {
    var resp = await fetch(withToken(path), { headers: { Accept: "application/json" }, cache: "no-store" });
    if (resp.status === 401 || resp.status === 403) {
      var err = new Error("unauthorized");
      err.auth = true;
      throw err;
    }
    if (!resp.ok) throw new Error("HTTP " + resp.status);
    return resp.json();
  }

  /* ================= store 层 ================= */
  var state = null;          // DashboardState
  var graph = null;          // ActivityGraphResponse
  var appliedGraphRevision = -1;
  var cursor = 0;
  var stream = null;
  var refreshTimer = null;
  var refreshInFlight = false;
  var refreshQueued = false;
  var perf = (window.__mypulsePerf = { updates: 0, lastAppliedMs: 0, graphApplyMs: 0, lastEventAt: 0 });

  /* ================= render 层 ================= */
  var currentView = "overview";
  var viewHash = {};
  var flow = null;
  var flowFilters = { member: "", project: "", device: "", status: "" };
  var reduceMotionPref = readPref("mypulse-reduce-motion") === "on";

  var els = {};
  ["view-overview", "view-members", "view-projects", "view-devices", "view-sessions",
   "view-activity", "view-settings", "conn", "sync-time", "banner", "auth-overlay",
   "auth-error", "auth-github", "auth-or", "auth-title", "who", "logout", "detail-panel",
   "detail-kind", "detail-title", "detail-body"].forEach(function (id) {
    els[id] = document.getElementById(id);
  });

  // Surfaced in the banner so dashboard faults are visible without devtools.
  window.addEventListener("error", function (ev) {
    if (els["banner"]) {
      els["banner"].hidden = false;
      els["banner"].textContent = "看板脚本错误：" + (ev.message || "未知") + " @" + (ev.filename || "") + ":" + (ev.lineno || "");
    }
  });

  var VIEW_TITLES = {
    overview: ["总览", "团队实时协作状态"],
    members: ["成员", "每位成员的工作树、设备与会话"],
    projects: ["项目", "仓库、工作树与 Pull Request"],
    devices: ["设备", "已注册设备与 Presence"],
    sessions: ["会话", "AI 编程与工作会话"],
    activity: ["活动", "事件时间线"],
    settings: ["设置", "外观与帐户"],
  };

  /* ---------- DOM 辅助 ---------- */
  function el(tag, attrs) {
    var node = document.createElement(tag);
    if (attrs) {
      Object.keys(attrs).forEach(function (k) {
        var v = attrs[k];
        if (v === null || v === undefined || v === false) return;
        if (k === "class") node.className = v;
        else if (k === "text") node.textContent = v;
        else node.setAttribute(k, v === true ? "" : v);
      });
    }
    for (var i = 2; i < arguments.length; i++) append(node, arguments[i]);
    return node;
  }
  function append(node, child) {
    if (child === null || child === undefined || child === false) return;
    if (Array.isArray(child)) { child.forEach(function (c) { append(node, c); }); return; }
    node.append(child instanceof Node ? child : document.createTextNode(String(child)));
  }
  function clear(node) { while (node.firstChild) node.removeChild(node.firstChild); }

  /* ---------- 格式化 ---------- */
  function parseTs(ts) {
    if (!ts) return null;
    var d = new Date(ts);
    return isNaN(d.getTime()) ? null : d;
  }

  // Relative-time formatting is shared with the desktop client (web/shared/mypulse-shared.js).
  var SharedClient = window.MyPulseShared || null;

  function ago(ts) {
    var d = parseTs(ts);
    if (!d) return "从未";
    if (SharedClient && SharedClient.format) return SharedClient.format.relativeTime(d);
    var s = Math.max(0, Math.round((Date.now() - d.getTime()) / 1000));
    if (s < 10) return "刚刚";
    if (s < 60) return s + " 秒前";
    if (s < 3600) return Math.floor(s / 60) + " 分钟前";
    if (s < 86400) return Math.floor(s / 3600) + " 小时前";
    return Math.floor(s / 86400) + " 天前";
  }
  function initials(name) {
    var parts = String(name || "?").trim().split(/\s+/).slice(0, 2);
    return parts.map(function (p) { return p.charAt(0).toUpperCase(); }).join("") || "?";
  }

  var SOURCE_LABELS = {
    "git-watcher": "git 监听", "repository-discovery": "仓库发现",
    "worktree-discovery": "工作树发现", "session-cli": "CLI 会话",
    "claude-code": "Claude Code", "codex": "Codex", "daemon": "守护进程",
    "test-reporter": "测试上报", "generic-ipc": "通用 IPC", "manual": "手动",
    "github": "GitHub", "ai-summary": "AI 摘要",
  };
  function sourceLabel(source) { return SOURCE_LABELS[source] || source || "未知"; }

  function provenance(source) {
    if (!source) return ["unknown", "未知"];
    if (source === "github") return ["github", "GitHub"];
    if (source === "manual") return ["manual", "手动"];
    if (["git-watcher", "repository-discovery", "worktree-discovery", "daemon"].indexOf(source) >= 0)
      return ["auto", "自动"];
    return ["reported", "上报"];
  }
  function provBadge(source) {
    var p = provenance(source);
    return el("span", { class: "prov " + p[0], title: "来源：" + sourceLabel(source) }, p[1]);
  }

  var STATUS_LABELS = { active: "活跃", blocked: "受阻", completed: "已完成", stale: "已过期" };
  function statusLabel(status) { return STATUS_LABELS[status] || status || "未知"; }
  function statusPill(status) {
    var cls = { active: "green", blocked: "red", completed: "blue", stale: "amber" }[status] || "outline";
    return el("span", { class: "pill " + cls }, statusLabel(status));
  }

  var PRESENCE_LABELS = {
    working: "工作中", idle: "空闲", stopped: "已退出", unknown: "未知", offline: "离线",
  };
  function presenceLabel(s) { return PRESENCE_LABELS[s] || s || "离线"; }

  var CONF_LABELS = { observed: "observed", inferred: "inferred", stale: "stale" };
  function confBadge(conf) {
    if (!conf) return null;
    return el("span", { class: "conf " + conf, title: "服务端可信度语义：" + conf }, CONF_LABELS[conf] || conf);
  }

  var TEST_OUTCOME_LABELS = { passed: "通过", failed: "失败", unknown: "未知" };
  function testPill(test) {
    if (!test) return null;
    var cls = test.outcome === "passed" ? "green" : test.outcome === "failed" ? "red" : "outline";
    var parts = [];
    if (test.passed !== null && test.passed !== undefined) parts.push(test.passed + " 通过");
    if (test.failed !== null && test.failed !== undefined) parts.push(test.failed + " 失败");
    if (test.skipped !== null && test.skipped !== undefined) parts.push(test.skipped + " 跳过");
    var label = "测试" + (TEST_OUTCOME_LABELS[test.outcome] || test.outcome || "未知")
      + (parts.length ? " · " + parts.join("，") : "");
    return el("span", { class: "pill " + cls, title: test.summary || "" }, label);
  }

  var OVERLAP_KIND_LABELS = {
    changed_files: "变更文件重叠", related_issue: "关联同一 Issue",
    same_branch: "同一分支", related_branch: "相关分支",
  };
  function overlapKind(kind) { return OVERLAP_KIND_LABELS[kind] || String(kind || "").replace(/_/g, " "); }

  function branchChip(branch, detached, head) {
    if (detached || !branch) {
      return el("span", { class: "branch detached", title: "分离头指针（detached HEAD）" },
        "分离 HEAD @" + (head ? String(head).slice(0, 7) : "未知"));
    }
    return el("span", { class: "branch", title: branch }, branch);
  }
  function dirtyPill(wt) {
    if (!wt.has_uncommitted_changes) return el("span", { class: "pill green" }, "干净");
    var label = "改" + wt.modified_files + " 暂" + wt.staged_files + " 未" + wt.untracked_files;
    if (wt.added_lines || wt.deleted_lines) label += " · +" + wt.added_lines + " −" + wt.deleted_lines;
    return el("span", { class: "pill amber", title: "存在未提交改动（已修改 / 已暂存 / 未跟踪）" }, label);
  }
  function aheadBehind(wt) {
    if (wt.ahead === null || wt.ahead === undefined) return null;
    return el("span", { class: "mono", title: "相对本地远端跟踪分支（可能已过时）" }, "↑" + wt.ahead + " ↓" + wt.behind);
  }

  function hashOf(value) {
    try { return JSON.stringify(value); } catch (e) { return String(Date.now()); }
  }

  function readPref(key) {
    try { return localStorage.getItem(key) || ""; } catch (e) { return ""; }
  }
  function writePref(key, value) {
    try { localStorage.setItem(key, value); } catch (e) {}
  }

  /* ================= 连接状态 ================= */
  function setConn(kind, text) {
    els["conn"].className = "conn " + kind;
    els["conn"].textContent = text;
  }
  function setSyncTime() {
    var now = new Date();
    els["sync-time"].textContent = "同步于 " + now.toLocaleTimeString("zh-CN", { hour12: false });
  }

  /* ================= 渲染：Overview ================= */
  // Overview shell is built once; only KPI numbers, the recent-activity list
  // and the flow graph data are updated in place. Rebuilding the whole card
  // on every event would destroy the flow graph mid-interaction.
  var overviewShell = null;
  var overviewRefs = {};

  // Two compact core-stat cards (team online / development activity) replace
  // the former five-card KPI row and free vertical space for the flow graph.
  function buildOverviewShell() {
    var view = els["view-overview"];
    clear(view);
    overviewRefs = {};

    var teamValue = el("span", { class: "stat-value-main" }, "0");
    var teamTotal = el("span", { class: "stat-value-total" }, " / 0 成员");
    var teamSub = el("span", { class: "stat-sub" }, "在线设备 0 / 0");
    overviewRefs.statMembers = teamValue;
    overviewRefs.statMembersTotal = teamTotal;
    overviewRefs.statDevices = teamSub;
    var teamCard = el("div", { class: "card stat-card" },
      el("div", { class: "stat-label" }, "团队在线"),
      el("div", { class: "stat-value" }, teamValue, teamTotal),
      el("div", { class: "stat-sub-row" }, teamSub));

    var activeValue = el("span", { class: "stat-value-main" }, "0");
    var activeTotal = el("span", { class: "stat-value-total" }, " 活跃会话");
    var activeSub = el("span", { class: "stat-sub" }, "活跃项目 0 / 0 · 潜在重叠 0");
    overviewRefs.statSessions = activeValue;
    overviewRefs.statSessionsTotal = activeTotal;
    overviewRefs.statActiveSub = activeSub;
    var activeCard = el("div", { class: "card stat-card" },
      el("div", { class: "stat-label" }, "开发活跃"),
      el("div", { class: "stat-value" }, activeValue, activeTotal),
      el("div", { class: "stat-sub-row" }, activeSub));

    view.append(el("div", { class: "overview-stats" }, teamCard, activeCard));

    // Live Flow 卡片（外壳只建一次，graph 由 applyGraph 推送）
    var flowCard = el("div", { class: "card flow-card", id: "flow-card" },
      el("div", { class: "card-head flow-toolbar" },
        el("h2", null, "Live Activity · 实时流向"),
        el("span", { class: "spacer" }),
        buildFlowFilters()));
    flowCard.append(el("div", { id: "flow-mount" }));
    view.append(flowCard);

    overviewRefs.activityList = el("ul", { class: "timeline timeline-compact" });
    var activityCard = el("div", { class: "card" },
      el("div", { class: "card-head" },
        el("h2", null, "Recent Activity · 最近动态"),
        el("span", { class: "spacer" }),
        el("button", { class: "ghost-btn", id: "see-all-activity" }, "查看全部")),
      overviewRefs.activityList);
    view.append(activityCard);
    document.getElementById("see-all-activity").addEventListener("click", function () { switchView("activity"); });

    if (flow) { flow.destroy(); flow = null; }
    if (window.MyPulseFlowGraph && graph) {
      var mount = document.getElementById("flow-mount");
      flow = window.MyPulseFlowGraph.create(mount, {
        onSelect: function (node) { showDetail(node); },
        filters: Object.assign({}, flowFilters),
        reduceMotion: function () { return reduceMotionPref; },
      });
      flow.update(graph);
    }
    overviewShell = true;
  }

  function updateOverviewData() {
    var members = (state.members || []);
    var devices = [];
    members.forEach(function (m) { (m.devices || []).forEach(function (d) { devices.push(d); }); });
    var sessions = (state.sessions || []);
    var repos = (state.repositories || []);

    var onlineMembers = members.filter(function (m) { return m.online; }).length;
    var onlineDevices = devices.filter(function (d) { return d.online; }).length;
    var activeSessions = sessions.filter(function (s) { return s.status === "active" || s.status === "blocked"; }).length;
    var activeProjects = repos.filter(function (r) { return r.open_sessions > 0 || r.active_workspaces > 0; }).length;
    var overlaps = (state.overlaps || []).length;
    if (overviewRefs.statMembers) overviewRefs.statMembers.textContent = String(onlineMembers);
    if (overviewRefs.statMembersTotal) overviewRefs.statMembersTotal.textContent = " / " + members.length + " 成员";
    if (overviewRefs.statDevices) overviewRefs.statDevices.textContent = "在线设备 " + onlineDevices + " / " + devices.length;
    if (overviewRefs.statSessions) overviewRefs.statSessions.textContent = String(activeSessions);
    if (overviewRefs.statSessionsTotal) overviewRefs.statSessionsTotal.textContent = " 活跃会话";
    if (overviewRefs.statActiveSub) overviewRefs.statActiveSub.textContent = "活跃项目 " + activeProjects + " / " + repos.length + " · 潜在重叠 " + overlaps;

    var items = (state.activity || []).slice().sort(function (a, b) { return b.cursor - a.cursor; }).slice(0, 14);
    clear(overviewRefs.activityList);
    if (items.length) {
      items.forEach(function (a) {
        overviewRefs.activityList.append(el("li", null,
          el("span", { class: "t", title: a.occurred_at || "" }, ago(a.occurred_at)),
          el("span", { class: "who" }, a.member_name || "系统"),
          el("span", { class: "what" },
            provBadge(a.source),
            el("span", { class: "summary" }, a.summary),
            a.repository_name ? el("span", { class: "where" }, "· " + a.repository_name) : null)));
      });
    } else {
      overviewRefs.activityList.append(el("div", { class: "empty-state" }, "暂无开发活动。"));
    }
  }

  function renderOverview() {
    if (!overviewShell) {
      buildOverviewShell();
      // 首帧立即填充数据，避免 KPI 在下一次数据刷新前停留在 0。
      updateOverviewData();
    } else {
      updateOverviewData();
    }
  }

  function buildFlowFilters() {
    var wrap = el("div", { class: "flow-filters" });
    function sel(id, label, options, value) {
      var s = el("select", { id: id, "aria-label": label });
      s.append(el("option", { value: "" }, label + "：全部"));
      options.forEach(function (o) {
        var opt = el("option", { value: o.value }, o.label);
        if (o.value === value) opt.selected = true;
        s.append(opt);
      });
      s.addEventListener("change", function () {
        flowFilters[id.replace("filter-", "")] = s.value;
        if (flow) flow.setFilters(Object.assign({}, flowFilters));
      });
      return s;
    }
    var nodes = (graph && graph.nodes) || [];
    wrap.append(sel("filter-member", "成员", nodes.filter(function (n) { return n.kind === "member"; })
      .map(function (n) { return { value: n.id.replace("member:", ""), label: n.label }; }), flowFilters.member));
    wrap.append(sel("filter-project", "项目", nodes.filter(function (n) { return n.kind === "repository"; })
      .map(function (n) { return { value: n.id.replace("repo:", ""), label: n.label }; }), flowFilters.project));
    wrap.append(sel("filter-device", "设备", nodes.filter(function (n) { return n.kind === "device"; })
      .map(function (n) { return { value: n.id.replace("device:", ""), label: n.label }; }), flowFilters.device));
    wrap.append(sel("filter-status", "状态",
      [{ value: "active", label: "会话活跃" }, { value: "blocked", label: "会话受阻" },
       { value: "working", label: "设备工作中" }, { value: "idle", label: "设备空闲" }],
      flowFilters.status));
    return wrap;
  }

  /* ================= 渲染：成员 ================= */
  function renderWorktree(wt, opts) {
    opts = opts || {};
    var meta = [];
    if (!opts.hideRepo) meta.push(el("span", { class: "repo-link" }, wt.repository_name || wt.repository_id));
    meta.push(dirtyPill(wt));
    var ab = aheadBehind(wt);
    if (ab) meta.push(ab);
    if (wt.is_main) meta.push(el("span", { class: "pill outline" }, "主工作树"));
    if (opts.memberName) meta.push(el("span", { class: "muted" }, opts.memberName));
    meta.push(el("span", { class: "muted", title: "最后观测到的文件/git 变更" }, "变更于 " + ago(wt.last_activity_at)));
    var line = el("div", { class: "wt-line" }, branchChip(wt.branch, wt.detached, wt.head_commit), meta);
    var children = [line];
    if (wt.changed_files && wt.changed_files.length) {
      var files = wt.changed_files.slice(0, 6).join(", ");
      if (wt.changed_files.length > 6) files += " 等共 " + wt.changed_files.length + " 个文件";
      children.push(el("div", { class: "files", title: "变更文件的相对路径" }, files));
    }
    var sessions = (wt.open_sessions || []);
    if (sessions.length) {
      children.push(el("div", { class: "wt-meta" },
        el("span", null, sessions.length + " 个活跃会话"),
        sessions.map(function (s) { return el("span", null, "· " + (s.objective || "未上报目标")); })));
    }
    return el("div", { class: "wt" }, children);
  }

  function renderSession(s) {
    var objective = s.objective
      ? el("span", { class: "session-objective" }, s.objective)
      : el("span", { class: "session-objective unknown" }, "未上报目标");
    var head = el("div", { class: "session-line" }, statusPill(s.status), objective, provBadge(s.source),
      el("span", { class: "muted" }, sourceLabel(s.source)));
    var children = [head];
    if (s.current_step) {
      children.push(el("div", { class: "session-step" }, el("span", { class: "label" }, "步骤 "), s.current_step));
    } else if (s.status === "active") {
      children.push(el("div", { class: "session-step muted" }, "未上报步骤"));
    }
    if (s.blockers && s.blockers.length) {
      children.push(el("div", { class: "blockers" }, s.blockers.map(function (b) {
        return el("span", { class: "pill red" }, "受阻：" + b);
      })));
    }
    if (s.latest_summary) {
      children.push(el("div", { class: "session-step" }, el("span", { class: "label" }, "摘要 "), s.latest_summary));
    }
    var foot = [];
    if (s.test_status) foot.push(testPill(s.test_status));
    if (s.related_issue) foot.push(el("span", { class: "pill outline" }, "关联 Issue " + s.related_issue));
    if (s.related_pr) foot.push(el("span", { class: "pill outline" }, "PR " + s.related_pr));
    foot.push(el("span", { title: "会话 " + s.session_id }, "开始于 " + ago(s.started_at)));
    foot.push(el("span", { title: "更新时间 " + (s.updated_at || "") }, "更新于 " + ago(s.updated_at)));
    children.push(el("div", { class: "session-foot" }, foot));
    return el("div", { class: "session" }, children);
  }

  function renderMembers() {
    var view = els["view-members"];
    clear(view);
    var members = state.members || [];
    if (!members.length) {
      view.append(el("div", { class: "block empty" }, "尚无成员注册。"));
      return;
    }
    members.forEach(function (m) {
      var member = m.member;
      var openSessions = (m.sessions || []).filter(function (s) { return s.status === "active" || s.status === "blocked"; });
      var closedSessions = (m.sessions || []).filter(function (s) { return s.status !== "active" && s.status !== "blocked"; }).slice(0, 3);
      var onlineDevices = (m.devices || []).filter(function (d) { return d.online; });
      var memberPresenceLabel = m.online
        ? "在线 · " + onlineDevices.length + " 台设备"
        : (m.devices || []).some(function (d) { return d.presence === "unknown"; }) ? "连接暂时未知"
        : (m.devices || []).some(function (d) { return d.presence === "stopped"; }) ? "已正常退出" : "离线";
      var presence = [];
      presence.push(el("span", { class: "pill " + (m.online ? "green" : "") },
        el("span", { class: "dot " + (m.online ? "on" : "off") }), memberPresenceLabel));
      presence.push(el("span", { class: "pill " + (openSessions.length ? "blue" : "outline") },
        openSessions.length + " 个开放会话"));
      if ((m.worktrees || []).some(function (w) { return w.has_uncommitted_changes; })) {
        presence.push(el("span", { class: "pill amber" }, "有未提交改动"));
      }
      var head = el("div", { class: "member-head" },
        el("div", { class: "avatar" }, initials(member.name)),
        el("div", { class: "who" },
          el("h2", null, member.name, el("span", { class: "handle" }, "@" + member.handle)),
          el("div", { class: "sub" },
            member.github_login ? "GitHub " + member.github_login + " · " : "",
            "最近更新于 " + ago(m.last_updated_at))),
        el("div", { class: "presence" }, presence));

      var wtCol = el("div", { class: "member-col" }, el("h3", null, "工作树 · " + (m.worktrees || []).length));
      if ((m.worktrees || []).length) m.worktrees.forEach(function (w) { wtCol.append(renderWorktree(w)); });
      else wtCol.append(el("div", { class: "muted" }, "尚未观测到工作树。"));

      var sCol = el("div", { class: "member-col" }, el("h3", null, "工作会话"));
      if (openSessions.length) openSessions.forEach(function (s) { sCol.append(renderSession(s)); });
      else sCol.append(el("div", { class: "muted" }, "没有活跃或受阻的会话。"));
      if (closedSessions.length) {
        sCol.append(el("h3", { style: "margin-top:10px" }, "最近结束"));
        closedSessions.forEach(function (s) { sCol.append(renderSession(s)); });
      }

      var deviceLine = (m.devices || []).map(function (d) {
        return el("span", null,
          el("span", { class: "dot " + (d.online ? "on" : "off") }),
          " ", el("b", null, d.name), " " + d.os + "/" + d.arch + " · " + presenceLabel(d.presence)
          + (d.online ? "" : d.last_seen_at ? " · 最近在线 " + ago(d.last_seen_at) : "") + (d.paused ? " · 已暂停" : ""));
      });

      view.append(el("div", { class: "block" }, head,
        el("div", { class: "member-body" }, wtCol, sCol),
        el("div", { class: "devices" }, deviceLine.length ? deviceLine : "尚未注册设备。")));
    });
  }

  /* ================= 渲染：项目 ================= */
  async function toggleSharing(repo, btn) {
    var next = repo.visibility === "private" ? "team" : "private";
    btn.disabled = true;
    try {
      var resp = await fetch(withToken("/api/v1/mypulse/repositories/" + encodeURIComponent(repo.repository_id)), {
        method: "PATCH",
        headers: { "Content-Type": "application/json", Accept: "application/json" },
        body: JSON.stringify({ visibility: next }),
      });
      if (resp.status === 401 || resp.status === 403) { showAuth("只有仓库所有者才能修改共享设置。"); return; }
      if (!resp.ok) throw new Error("HTTP " + resp.status);
      await refreshState();
    } catch (e) {
      els["banner"].hidden = false;
      els["banner"].textContent = "无法修改共享设置：" + e.message;
    } finally {
      btn.disabled = false;
    }
  }

  function renderProjects() {
    var view = els["view-projects"];
    clear(view);
    var repos = state.repositories || [];
    if (!repos.length) {
      view.append(el("div", { class: "block empty" }, "尚未发现任何仓库。"));
      return;
    }
    var worktrees = state.worktrees || [];
    var memberNames = {};
    (state.members || []).forEach(function (m) { memberNames[m.member.id] = m.member.name; });
    repos.forEach(function (repo) {
      var repoWts = worktrees.filter(function (w) { return w.repository_id === repo.repository_id; });
      var overlaps = (state.overlaps || []).filter(function (o) { return o.repository_id === repo.repository_id; });
      var head = [];
      head.push(el("h2", null, repo.name));
      head.push(el("span", { class: "mono muted" }, repo.canonical_remote || "仅本地仓库"));
      head.push(el("span", { class: "spacer" }));
      head.push(el("span", { class: "pill" }, repo.active_members.length + " 位活跃成员"));
      head.push(el("span", { class: "pill" }, repo.active_workspaces + " 个工作树"));
      head.push(el("span", { class: "pill " + (repo.open_sessions ? "blue" : "outline") }, repo.open_sessions + " 个开放会话"));
      if (repo.visibility) {
        var canToggle = me && (me.is_admin || (me.member && repo.owner_member_id === me.member.id));
        if (canToggle) {
          var shareBtn = el("button", { class: "share-toggle", title: "切换团队是否可以看到该仓库的进度" },
            repo.visibility === "team" ? "已共享 · 点击设为私有" : "私有 · 点击共享");
          shareBtn.addEventListener("click", function () { toggleSharing(repo, shareBtn); });
          head.push(shareBtn);
        } else {
          head.push(el("span", { class: "pill " + (repo.visibility === "team" ? "green" : "outline") },
            repo.visibility === "team" ? "团队可见" : "私有"));
        }
      }
      if (repo.ci_status) {
        var ci = repo.ci_status;
        var cls = ci.status === "completed" ? (ci.conclusion === "success" ? "green" : ci.conclusion === "failure" ? "red" : "amber") : "blue";
        head.push(el("span", { class: "pill " + cls, title: (ci.name || "CI") + " · " + ci.status + (ci.conclusion ? "/" + ci.conclusion : "") },
          "CI " + (ci.conclusion || ci.status)));
      }
      var block = el("div", { class: "block" }, el("div", { class: "block-head" }, head));

      overlaps.forEach(function (o) {
        block.append(el("div", { class: "overlap" },
          el("div", { class: "overlap-title" }, "潜在重叠",
            el("span", { class: "pill outline" }, overlapKind(o.kind)),
            el("span", { class: "muted" }, "并非合并冲突")),
          el("div", { class: "overlap-sides" },
            el("b", null, o.left.member_name), " ", branchChip(o.left.branch, false, null), " ↔ ",
            el("b", null, o.right.member_name), " ", branchChip(o.right.branch, false, null)),
          el("div", { class: "overlap-reasons" }, o.reasons.map(function (r) {
            return el("span", { class: "pill amber" }, overlapKind(r.kind) + "：" + r.detail);
          }))));
      });

      var left = el("div", { class: "project-col" }, el("h3", null, "活跃工作树与会话 · " + repoWts.length));
      if (repoWts.length) {
        repoWts.forEach(function (w) {
          var children = [renderWorktree(w, { hideRepo: true, memberName: memberNames[w.member_id] || w.member_id })];
          (state.sessions || []).filter(function (s) {
            return s.workspace_id && s.workspace_id === w.workspace_id && (s.status === "active" || s.status === "blocked");
          }).forEach(function (s) {
            children.push(el("div", { class: "session-step" },
              statusPill(s.status), " ", s.objective || el("span", { class: "muted" }, "未上报目标"),
              s.current_step ? el("span", null, " · " + s.current_step) : null, " ", provBadge(s.source)));
          });
          left.append(el("div", { class: "wt" }, children));
        });
      } else {
        left.append(el("div", { class: "muted" }, "没有活跃工作树。"));
      }

      var right = el("div", { class: "project-col" }, el("h3", null, "Pull Request · " + repo.pull_requests.length));
      if (repo.pull_requests.length) {
        right.append(el("ul", { class: "gh-list" }, repo.pull_requests.map(function (pr) {
          var pill = pr.merged ? el("span", { class: "pill violet" }, "已合并")
            : el("span", { class: "pill " + (pr.state === "open" ? "green" : "") },
              pr.state === "open" ? "开放" : pr.state === "closed" ? "已关闭" : pr.state);
          return el("li", null, el("span", { class: "gh-num" }, "#" + pr.number),
            el("span", { class: "gh-title", title: pr.title }, pr.title), pill);
        })));
      } else {
        right.append(el("div", { class: "muted" }, "暂无 Pull Request 数据（接入 GitHub 后自动填充）。"));
      }
      right.append(el("h3", { style: "margin-top:12px" }, "Issue · " + repo.issues.length));
      if (repo.issues.length) {
        right.append(el("ul", { class: "gh-list" }, repo.issues.map(function (issue) {
          return el("li", null, el("span", { class: "gh-num" }, "#" + issue.number),
            el("span", { class: "gh-title", title: issue.title }, issue.title),
            el("span", { class: "pill " + (issue.state === "open" ? "green" : "") },
              issue.state === "open" ? "开放" : issue.state === "closed" ? "已关闭" : issue.state));
        })));
      } else {
        right.append(el("div", { class: "muted" }, "暂无 Issue 数据（接入 GitHub 后自动填充）。"));
      }
      block.append(el("div", { class: "project-grid" }, left, right));

      var summaries = (state.summaries || []).filter(function (s) { return s.repository_id === repo.repository_id; }).slice(0, 5);
      if (summaries.length) {
        var sumWrap = el("div", { class: "summary-list" }, el("h3", null, "AI 进展摘要 · " + summaries.length));
        summaries.forEach(function (s) {
          sumWrap.append(el("div", { class: "summary-item" },
            el("div", { class: "summary-meta" },
              el("span", { class: "pill violet" }, "AI"),
              el("b", null, s.member_name || "成员"),
              el("span", { class: "muted" }, ago(s.occurred_at) + " · " + (s.scope || "会话") + (s.model ? " · " + s.model : "")),
              provBadge("ai-summary")),
            el("div", { class: "summary-text" }, s.text)));
        });
        block.append(sumWrap);
      }
      view.append(block);
    });
  }

  /* ================= 渲染：设备 ================= */
  function renderDevices() {
    var view = els["view-devices"];
    clear(view);
    var devices = [];
    (state.members || []).forEach(function (m) {
      (m.devices || []).forEach(function (d) { devices.push({ d: d, member: m.member }); });
    });
    if (!devices.length) {
      view.append(el("div", { class: "block empty" }, "尚未注册任何设备。"));
      return;
    }
    var table = el("table", { class: "table" },
      el("thead", null, el("tr", null,
        el("th", null, "设备"), el("th", null, "成员"), el("th", null, "平台"),
        el("th", null, "Presence"), el("th", null, "暂停"), el("th", null, "最近在线"))),
      el("tbody", null, devices.map(function (row) {
        var d = row.d;
        return el("tr", null,
          el("td", null, el("span", { class: "dot " + (d.online ? "on" : "off") }), " ", el("b", null, d.name)),
          el("td", null, row.member ? row.member.name : d.member_id),
          el("td", null, el("span", { class: "mono" }, d.os + "/" + d.arch)),
          el("td", null, presenceLabel(d.presence),
            d.presence === "unknown" ? confBadge("inferred") : null),
          el("td", null, d.paused ? "已暂停" : "—"),
          el("td", null, d.last_seen_at ? ago(d.last_seen_at) : "从未"));
      })));
    view.append(el("div", { class: "block" }, table));
  }

  /* ================= 渲染：会话 ================= */
  function renderSessions() {
    var view = els["view-sessions"];
    clear(view);
    var sessions = (state.sessions || []).slice().sort(function (a, b) {
      return String(b.updated_at || "").localeCompare(String(a.updated_at || ""));
    });
    if (!sessions.length) {
      view.append(el("div", { class: "block empty" }, "暂无工作会话。"));
      return;
    }
    var repoNames = {};
    (state.repositories || []).forEach(function (r) { repoNames[r.repository_id] = r.name; });
    var table = el("table", { class: "table" },
      el("thead", null, el("tr", null,
        el("th", null, "目标"), el("th", null, "状态"), el("th", null, "来源"),
        el("th", null, "项目"), el("th", null, "步骤"), el("th", null, "更新于"))),
      el("tbody", null, sessions.map(function (s) {
        return el("tr", null,
          el("td", { title: s.session_id }, s.objective || el("span", { class: "muted" }, "未上报目标")),
          el("td", null, statusPill(s.status)),
          el("td", null, provBadge(s.source), " " + sourceLabel(s.source)),
          el("td", null, s.repository_id ? (repoNames[s.repository_id] || s.repository_id) : "—"),
          el("td", null, s.current_step || "—"),
          el("td", null, ago(s.updated_at)));
      })));
    view.append(el("div", { class: "block" }, table));
  }

  /* ================= 渲染：活动 ================= */
  function renderActivity() {
    var view = els["view-activity"];
    clear(view);
    var items = (state.activity || []).slice().sort(function (a, b) { return b.cursor - a.cursor; });
    if (!items.length) {
      view.append(el("div", { class: "block empty" }, "暂无开发活动。文件保存、心跳与工具调用从不会显示在此处。"));
      return;
    }
    view.append(el("div", { class: "block" }, el("ul", { class: "timeline" }, items.slice(0, 200).map(function (a) {
      return el("li", null,
        el("span", { class: "t", title: a.occurred_at || "" }, ago(a.occurred_at)),
        el("span", { class: "who" }, a.member_name || "系统"),
        el("span", { class: "what" },
          provBadge(a.source),
          el("span", { class: "summary" }, a.summary),
          a.repository_name ? el("span", { class: "where" }, "· " + a.repository_name) : null));
    }))));
  }

  /* ================= 渲染：设置 ================= */
  var healthInfo = null;
  function renderSettings() {
    var view = els["view-settings"];
    clear(view);
    var themeMode = readPref("mypulse-theme-mode") || (readPref("mypulse-theme") === "light" ? "light" : readPref("mypulse-theme") === "dark" ? "dark" : "auto");
    var group = el("div", { class: "card settings-group" });

    var themeRow = el("div", { class: "settings-row" },
      el("div", null,
        el("div", { class: "label" }, "主题"),
        el("div", { class: "desc" }, "深色 / 浅色 / 跟随系统")));
    var themeSel = el("select", { "aria-label": "主题" },
      el("option", { value: "auto" }, "跟随系统"),
      el("option", { value: "dark" }, "深色"),
      el("option", { value: "light" }, "浅色"));
    themeSel.value = themeMode;
    themeSel.addEventListener("change", function () {
      writePref("mypulse-theme-mode", themeSel.value);
      writePref("mypulse-theme", themeSel.value === "auto" ? "" : themeSel.value);
      applyTheme();
      if (flow) flow.refreshTheme();
    });
    themeRow.append(themeSel);
    group.append(themeRow);

    var motionRow = el("div", { class: "settings-row" },
      el("div", null,
        el("div", { class: "label" }, "减少动态效果"),
        el("div", { class: "desc" }, "关闭流向图脉冲与过渡动画（无障碍）")));
    var cb = el("input", { type: "checkbox" });
    cb.checked = reduceMotionPref;
    cb.addEventListener("change", function () {
      reduceMotionPref = cb.checked;
      writePref("mypulse-reduce-motion", cb.checked ? "on" : "off");
      if (flow) flow.refreshTheme();
    });
    motionRow.append(cb);
    group.append(motionRow);

    var acctRow = el("div", { class: "settings-row" },
      el("div", null,
        el("div", { class: "label" }, "帐户"),
        el("div", { class: "desc" }, me && me.member
          ? me.member.name + (me.member.github_login ? " · @" + me.member.github_login : "") + (me.is_admin ? " · 管理员" : "")
          : "未登录")));
    group.append(acctRow);

    group.append(el("div", { class: "settings-row" },
      el("div", null,
        el("div", { class: "label" }, "服务端"),
        el("div", { class: "desc" }, healthInfo
          ? "version " + (healthInfo.version || "未知") + " · 看板鉴权：" + (healthInfo.dashboard_auth_required ? "启用" : "关闭")
          : "信息不可用"))));

    view.append(group);
  }

  /* ================= 详情面板 ================= */
  function propRows(pairs) {
    return el("dl", { class: "detail-props" }, pairs.map(function (p) {
      return [el("dt", null, p[0]), el("dd", null, p[1] === null || p[1] === undefined || p[1] === "" ? "—" : String(p[1]))];
    }));
  }

  function relatedEdges(nodeId) {
    if (!graph) return [];
    return (graph.edges || []).filter(function (e) { return e.from === nodeId || e.to === nodeId; });
  }

  function showDetail(node) {
    if (!node) { hideDetail(); return; }
    els["detail-kind"].textContent = { member: "成员", device: "设备", repository: "项目", session: "工作会话" }[node.kind] || node.kind;
    els["detail-title"].textContent = node.label || node.id;
    var body = els["detail-body"];
    clear(body);

    body.append(el("div", { class: "detail-head" },
      statusPill(node.status || "active"),
      node.source ? provBadge(node.source) : null,
      confBadge(node.confidence),
      el("span", { class: "spacer" })));

    var d = node.detail || {};
    var pairs = [["ID", node.id]];
    if (node.sublabel) pairs.push(["说明", node.sublabel]);
    if (node.kind === "member") {
      pairs.push(["设备数", d.devices], ["开放会话", d.open_sessions]);
    } else if (node.kind === "device") {
      pairs.push(["所属成员", d.member_id], ["平台", node.sublabel], ["已暂停", d.paused ? "是" : "否"],
        ["最近在线", d.last_seen_at ? ago(d.last_seen_at) : "从未"]);
    } else if (node.kind === "repository") {
      pairs.push(["所有者", node.sublabel], ["有远端", d.has_remote ? "是" : "否"],
        ["活跃成员", d.active_members], ["活跃工作树", d.active_workspaces], ["开放会话", d.open_sessions]);
    } else if (node.kind === "session") {
      pairs.push(["来源", sourceLabel(d.source || node.source)],
        ["分支", d.branch], ["工作区", d.workspace_id],
        ["所属成员", d.member_id], ["设备", d.device_id], ["项目", d.repository_id],
        ["开始于", d.started_at ? ago(d.started_at) : null], ["更新于", d.updated_at ? ago(d.updated_at) : null],
        ["关联 Issue", d.related_issue], ["关联 PR", d.related_pr]);
    }
    body.append(propRows(pairs));

    var edges = relatedEdges(node.id);
    if (edges.length) {
      body.append(el("div", { class: "detail-section-title" }, "关联连接 · " + edges.length));
      body.append(el("ul", { class: "timeline timeline-compact" }, edges.map(function (e) {
        var other = e.from === node.id ? e.to : e.from;
        var branch = e.detail && e.detail.branch;
        return el("li", null,
          el("span", { class: "who", title: e.id }, other),
          el("span", { class: "what" },
            el("span", { class: "pill " + (e.active ? "blue" : "outline") }, e.active ? "活跃" : "静默"),
            branch ? branchChip(branch, false, null) : null,
            e.confidence ? confBadge(e.confidence) : null,
            e.detail && e.detail.has_uncommitted_changes ? el("span", { class: "pill amber" }, "未提交改动") : null));
      })));
    }
    els["detail-panel"].classList.add("open");
    els["detail-panel"].setAttribute("aria-hidden", "false");
  }

  function hideDetail() {
    els["detail-panel"].classList.remove("open");
    els["detail-panel"].setAttribute("aria-hidden", "true");
  }
  document.getElementById("detail-close").addEventListener("click", hideDetail);

  /* ================= 视图调度 ================= */
  function renderCurrent(force) {
    if (!state) return;
    var t0 = performance.now();
    var key = currentView;
    var hash;
    if (key === "overview") {
      hash = hashOf([state.members, state.repositories, state.sessions, state.overlaps, state.activity, graph && graph.revision]);
      if (force || hash !== viewHash.overview) { renderOverview(); viewHash.overview = hash; }
    } else if (key === "members") {
      hash = hashOf([state.members, state.worktrees]);
      if (force || hash !== viewHash.members) { renderMembers(); viewHash.members = hash; }
    } else if (key === "projects") {
      hash = hashOf([state.repositories, state.worktrees, state.sessions, state.overlaps, state.summaries]);
      if (force || hash !== viewHash.projects) { renderProjects(); viewHash.projects = hash; }
    } else if (key === "devices") {
      hash = hashOf(state.members);
      if (force || hash !== viewHash.devices) { renderDevices(); viewHash.devices = hash; }
    } else if (key === "sessions") {
      hash = hashOf(state.sessions);
      if (force || hash !== viewHash.sessions) { renderSessions(); viewHash.sessions = hash; }
    } else if (key === "activity") {
      hash = hashOf(state.activity);
      if (force || hash !== viewHash.activity) { renderActivity(); viewHash.activity = hash; }
    } else if (key === "settings") {
      if (force || !viewHash.settings) { renderSettings(); viewHash.settings = true; }
    }
    perf.lastAppliedMs = performance.now() - t0;
    perf.updates++;

    document.getElementById("count-members").textContent = String((state.members || []).length);
    document.getElementById("count-projects").textContent = String((state.repositories || []).length);
    document.getElementById("count-devices").textContent = String(
      (state.members || []).reduce(function (n, m) { return n + (m.devices || []).length; }, 0));
    document.getElementById("count-sessions").textContent = String((state.sessions || []).filter(function (s) {
      return s.status === "active" || s.status === "blocked";
    }).length);
    document.getElementById("count-activity").textContent = String((state.activity || []).length);
    setSyncTime();

    var overlaps = (state.overlaps || []).length;
    if (overlaps > 0) {
      els["banner"].hidden = false;
      els["banner"].textContent = "检测到 " + overlaps + " 处潜在开发重叠——请查看“项目”页。此类情况仅归类为潜在重叠，并非已确认的冲突。";
    } else {
      els["banner"].hidden = true;
    }
  }

  function applyGraph(next) {
    if (!next) return;
    if (next.revision <= appliedGraphRevision) return; // 去重
    var t0 = performance.now();
    graph = next;
    appliedGraphRevision = next.revision;
    perf.graphApplyMs = performance.now() - t0;
    if (flow) flow.update(graph);
  }

  function switchView(view) {
    if (!VIEW_TITLES[view]) return;
    currentView = view;
    document.querySelectorAll(".nav-item").forEach(function (t) {
      var active = t.getAttribute("data-view") === view;
      t.classList.toggle("active", active);
      t.setAttribute("aria-selected", active ? "true" : "false");
    });
    var title = VIEW_TITLES[view];
    document.getElementById("page-title").textContent = title[0];
    document.getElementById("page-sub").textContent = title[1];
    Object.keys(VIEW_TITLES).forEach(function (v) {
      var section = els["view-" + v];
      if (section) section.hidden = v !== view;
    });
    renderCurrent(false);
  }

  document.getElementById("nav").addEventListener("click", function (ev) {
    var btn = ev.target.closest(".nav-item");
    if (btn) switchView(btn.getAttribute("data-view"));
  });

  /* ================= 数据流 ================= */
  function scheduleRefresh() {
    if (refreshTimer) return;
    refreshTimer = setTimeout(function () {
      refreshTimer = null;
      refreshState();
    }, 250);
  }

  async function refreshState() {
    if (refreshInFlight) { refreshQueued = true; return; }
    refreshInFlight = true;
    try {
      var data = await api("/api/v1/mypulse/state");
      state = data;
      cursor = Math.max(cursor, data.cursor || 0);
      applyGraph(data.graph || null);
      renderCurrent(false);
    } catch (e) {
      if (e.auth) checkHealth().then(function () { showAuth("请登录后查看看板。"); });
    } finally {
      refreshInFlight = false;
      if (refreshQueued) { refreshQueued = false; refreshState(); }
    }
  }

  function mergeActivity(item) {
    if (!item || !state) return;
    var list = state.activity || [];
    if (list.some(function (a) { return a.cursor === item.cursor; })) return;
    list.push(item);
    list.sort(function (a, b) { return a.cursor - b.cursor; });
    while (list.length > 100) list.shift();
    state.activity = list;
  }

  function connect() {
    if (stream) { try { stream.close(); } catch (e) {} stream = null; }
    var url = "/api/v1/mypulse/stream";
    var params = [];
    if (token) params.push("token=" + encodeURIComponent(token));
    if (cursor > 0) params.push("since=" + encodeURIComponent(cursor));
    if (params.length) url += "?" + params.join("&");
    setConn("connecting", "连接中…");
    stream = new EventSource(url);
    perf.lastEventAt = Date.now();

    stream.onopen = function () { setConn("live", "实时"); };

    stream.addEventListener("state", function (ev) {
      try {
        var data = JSON.parse(ev.data);
        state = data;
        cursor = Math.max(cursor, data.cursor || 0);
        appliedGraphRevision = -1; // 快照重新同步：强制应用最新图
        applyGraph(data.graph || null);
        viewHash = {};
        setConn("live", "实时");
        renderCurrent(false);
        els["auth-overlay"].hidden = true;
        perf.lastEventAt = Date.now();
      } catch (e) { /* 忽略格式错误的帧 */ }
    });

    stream.addEventListener("update", function (ev) {
      try {
        var u = JSON.parse(ev.data);
        if (u.cursor) cursor = Math.max(cursor, u.cursor);
        if (u.activity && state) mergeActivity(u.activity);
        perf.lastEventAt = Date.now();
        scheduleRefresh();
      } catch (e) { /* 忽略 */ }
    });

    stream.onerror = function () {
      // EventSource 自动使用 Last-Event-ID（游标）重连；重连成功后 state
      // 帧会重放快照完成状态重新同步。
      setConn("down", "重新连接中…");
    };
  }

  /* ================= 主题 ================= */
  function currentTheme() {
    var mode = readPref("mypulse-theme-mode");
    if (mode === "light" || mode === "dark") return mode;
    return window.matchMedia && window.matchMedia("(prefers-color-scheme: light)").matches ? "light" : "dark";
  }
  function applyTheme() {
    if (currentTheme() === "light") document.documentElement.setAttribute("data-theme", "light");
    else document.documentElement.removeAttribute("data-theme");
  }
  applyTheme();
  document.getElementById("theme").addEventListener("click", function () {
    var next = currentTheme() === "dark" ? "light" : "dark";
    writePref("mypulse-theme-mode", next);
    writePref("mypulse-theme", next);
    applyTheme();
    if (flow) flow.refreshTheme();
  });
  if (window.matchMedia) {
    window.matchMedia("(prefers-color-scheme: light)").addEventListener("change", function () {
      if (readPref("mypulse-theme-mode") === "auto" || !readPref("mypulse-theme-mode")) applyTheme();
    });
  }

  /* ================= 帐户 ================= */
  async function checkHealth() {
    try {
      var resp = await fetch("/healthz", { cache: "no-store" });
      if (resp.ok) {
        healthInfo = await resp.json();
        oauthConfigured = !!healthInfo.github_oauth_configured;
      }
    } catch (e) { /* 忽略 */ }
  }

  async function loadMe() {
    try {
      me = await api("/api/v1/mypulse/me");
      if (me && me.member) {
        els["who"].hidden = false;
        els["who"].textContent = me.member.name + (me.member.github_login ? " · @" + me.member.github_login : "");
        els["logout"].hidden = false;
      }
    } catch (e) {
      if (e && e.auth) showAuth("请登录后查看看板。");
    }
  }

  function showAuth(message) {
    els["auth-overlay"].hidden = false;
    if (message) {
      els["auth-error"].hidden = false;
      els["auth-error"].textContent = message;
    }
    if (oauthConfigured) {
      els["auth-github"].hidden = false;
      els["auth-or"].hidden = false;
      els["auth-title"].textContent = "登录 MyPulse";
    }
    var input = document.getElementById("auth-token");
    if (input) input.focus();
  }

  els["logout"].addEventListener("click", async function () {
    try { await fetch("/auth/logout", { method: "POST" }); } catch (e) {}
    try { sessionStorage.removeItem("mypulse-dashboard-token"); } catch (e) {}
    window.location.reload();
  });

  document.getElementById("auth-form").addEventListener("submit", function (ev) {
    ev.preventDefault();
    var value = document.getElementById("auth-token").value.trim();
    if (!value) return;
    token = value;
    try { sessionStorage.setItem("mypulse-dashboard-token", value); } catch (e) {}
    els["auth-overlay"].hidden = true;
    els["auth-error"].hidden = true;
    cursor = 0;
    state = null;
    appliedGraphRevision = -1;
    connect();
    refreshState();
  });

  /* ================= 启动 ================= */
  switchView("overview");
  checkHealth().then(loadMe);
  refreshState();
  connect();
})();
