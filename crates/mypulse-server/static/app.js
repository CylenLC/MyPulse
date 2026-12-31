/* MyPulse 团队动态看板 — 原生 JS 实现，通过 SSE 推送驱动。 */
(function () {
  "use strict";

  var state = null;
  var cursor = 0;
  var currentView = "members";
  var stream = null;
  var refreshTimer = null;
  var dirty = { members: true, projects: true, activity: true };
  var rendered = { members: null, projects: null, activity: null };
  var refreshInFlight = false;
  var refreshQueued = false;

  var token = readToken();
  var membersEl = document.getElementById("view-members");
  var projectsEl = document.getElementById("view-projects");
  var activityEl = document.getElementById("view-activity");
  var connEl = document.getElementById("conn");
  var clockEl = document.getElementById("clock");
  var bannerEl = document.getElementById("banner");
  var overlayEl = document.getElementById("auth-overlay");
  var authErrorEl = document.getElementById("auth-error");
  var authGithubEl = document.getElementById("auth-github");
  var authOrEl = document.getElementById("auth-or");
  var authTitleEl = document.getElementById("auth-title");
  var whoEl = document.getElementById("who");
  var logoutEl = document.getElementById("logout");
  var me = null;
  var oauthConfigured = false;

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

  function setConn(kind, text) {
    connEl.className = "conn " + kind;
    connEl.textContent = text;
  }

  function showAuth(message) {
    overlayEl.hidden = false;
    if (message) {
      authErrorEl.hidden = false;
      authErrorEl.textContent = message;
    }
    if (oauthConfigured) {
      authGithubEl.hidden = false;
      authOrEl.hidden = false;
      authTitleEl.textContent = "登录 MyPulse";
    }
    var input = document.getElementById("auth-token");
    if (input) input.focus();
  }

  async function checkHealth() {
    try {
      var resp = await fetch("/healthz", { cache: "no-store" });
      if (resp.ok) {
        var h = await resp.json();
        oauthConfigured = !!h.github_oauth_configured;
      }
    } catch (e) { /* 忽略 */ }
  }

  async function loadMe() {
    try {
      me = await api("/api/v1/mypulse/me");
      if (me && me.member) {
        whoEl.hidden = false;
        whoEl.textContent = me.member.name + (me.member.github_login ? " · @" + me.member.github_login : "");
        logoutEl.hidden = false;
      }
    } catch (e) {
      if (e && e.auth) showAuth("请登录后查看看板。");
    }
  }

  logoutEl.addEventListener("click", async function () {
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
    overlayEl.hidden = true;
    authErrorEl.hidden = true;
    cursor = 0;
    state = null;
    connect();
    refreshState();
  });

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

  /* ---------- DOM 辅助函数 ---------- */
  function el(tag, attrs) {
    var node = document.createElement(tag);
    if (attrs) {
      Object.keys(attrs).forEach(function (k) {
        var v = attrs[k];
        if (v === null || v === undefined || v === false) return;
        if (k === "class") node.className = v;
        else if (k === "text") node.textContent = v;
        else if (k === "html") node.textContent = v;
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

  function ago(ts) {
    var d = parseTs(ts);
    if (!d) return "从未";
    var s = Math.max(0, Math.round((Date.now() - d.getTime()) / 1000));
    if (s < 10) return "刚刚";
    if (s < 60) return s + " 秒前";
    if (s < 3600) return Math.floor(s / 60) + " 分钟前";
    if (s < 86400) return Math.floor(s / 3600) + " 小时前";
    return Math.floor(s / 86400) + " 天前";
  }

  function shortId(id, n) {
    if (!id) return "—";
    var s = String(id);
    return s.length > n ? s.slice(0, n) + "…" : s;
  }

  function initials(name) {
    var parts = String(name || "?").trim().split(/\s+/).slice(0, 2);
    return parts.map(function (p) { return p.charAt(0).toUpperCase(); }).join("") || "?";
  }

  var SOURCE_LABELS = {
    "git-watcher": "git 监听",
    "repository-discovery": "仓库发现",
    "worktree-discovery": "工作树发现",
    "session-cli": "CLI 会话",
    "claude-code": "Claude Code",
    "codex": "Codex",
    "daemon": "守护进程",
    "test-reporter": "测试上报",
    "generic-ipc": "通用 IPC",
    "manual": "手动",
    "github": "GitHub",
    "ai-summary": "AI 摘要",
  };

  function sourceLabel(source) { return SOURCE_LABELS[source] || source || "未知"; }

  function provenance(source) {
    if (!source) return ["unknown", "未知"];
    if (source === "github") return ["github", "GitHub"];
    if (source === "manual") return ["manual", "手动"];
    if (["git-watcher", "repository-discovery", "worktree-discovery", "daemon"].indexOf(source) >= 0) {
      return ["auto", "自动"];
    }
    return ["reported", "上报"];
  }

  function provBadge(source) {
    var p = provenance(source);
    return el("span", { class: "prov " + p[0], title: "来源：" + sourceLabel(source) }, p[1]);
  }

  var STATUS_LABELS = {
    active: "活跃",
    blocked: "受阻",
    completed: "已完成",
    stale: "已过期",
  };

  function statusLabel(status) { return STATUS_LABELS[status] || status || "未知"; }
  var PRESENCE_LABELS = {
    working: "在线 · 工作中",
    idle: "在线 · 空闲",
    stopped: "已正常退出",
    unknown: "连接暂时未知",
    offline: "离线",
  };
  function presenceLabel(d) {
    if (!d) return "离线";
    if (d.revoked_at) return "已吊销";
    return PRESENCE_LABELS[d.presence] || (d.online ? "在线" : "离线");
  }

  function statusPill(status) {
    var cls = { active: "green", blocked: "red", completed: "blue", stale: "amber" }[status] || "outline";
    return el("span", { class: "pill " + cls }, statusLabel(status));
  }

  var CODING_STATE_LABELS = {
    active: "活跃",
    idle: "空闲",
    completed: "已结束",
    unknown: "未知",
  };
  var CODING_EVIDENCE_LABELS = { observed: "观测", inferred: "推断" };
  var CODING_CONFIDENCE_LABELS = { high: "高", medium: "中", low: "低" };
  var CODING_REASON_LABELS = {
    hook_session_start: "工具会话开始事件",
    hook_session_resumed: "工具会话恢复事件",
    hook_session_compacted: "工具会话压缩后继续",
    hook_prompt_submitted: "工具报告已提交新一轮输入",
    hook_turn_stopped: "工具报告本轮已结束",
    hook_turn_interrupted: "工具报告本轮被中断",
    hook_session_end: "工具报告会话结束",
    hook_waiting_for_approval: "工具报告等待权限确认",
    hook_tool_use: "工具调用事件",
    notify_turn_complete: "Codex 回合完成通知",
    notify_turn_failed: "Codex 回合失败通知",
    process_exited: "进程已退出（未捕获结束事件）",
    registry_entry_gone: "本地会话注册信息已移除",
    registry_status_idle: "本地会话注册信息：空闲",
    registry_status_busy: "本地会话注册信息：忙碌",
    registry_waiting: "本地会话注册信息：等待中",
    registry_recent_metadata: "本地会话元数据近期更新",
    registry_status_unknown_inactive: "本地会话元数据无近期更新",
    rollout_recent_activity: "会话记录文件近期更新",
    rollout_inactive: "会话记录文件近期无更新",
    rollout_inactivity_timeout: "长时间无活动",
    rollout_removed: "会话记录文件已移除",
    inactivity_timeout: "超过无活动时间窗口",
    provider_disabled: "AI 工具采集已被关闭",
    manual_finish: "手动结束",
  };
  var CODING_SOURCE_LABELS = {
    "claude-code.hooks": "Claude Code hooks",
    "claude-code.session-registry": "Claude Code 本地会话注册表",
    "codex.hooks": "Codex hooks",
    "codex.notify": "Codex notify",
    "codex.rollout-metadata": "Codex 会话元数据文件",
  };

  function codingToolLabel(tool) {
    if (tool === "claude-code") return "Claude Code";
    if (tool === "codex") return "Codex";
    return tool || "AI 工具";
  }

  function codingStateLabel(state) { return CODING_STATE_LABELS[state] || "未知"; }

  function codingStatePill(c) {
    var st = (c && c.activity_state) || "unknown";
    var cls = { active: "green", idle: "amber", completed: "blue", unknown: "outline" }[st] || "outline";
    return el("span", { class: "pill " + cls, title: "AI 工具会话状态（与成员在线状态、工作会话生命周期区分）" }, "AI " + codingStateLabel(st));
  }

  function evidenceBadge(c) {
    var ev = c && c.state_evidence;
    if (!ev) return null;
    var label = CODING_EVIDENCE_LABELS[ev] || ev;
    var conf = c.confidence ? " · 置信度 " + (CODING_CONFIDENCE_LABELS[c.confidence] || c.confidence) : "";
    var reason = CODING_REASON_LABELS[c.state_reason] || c.state_reason || "";
    var src = CODING_SOURCE_LABELS[c.activity_source] || c.activity_source || "";
    var title = (ev === "observed" ? "直接观测结果" : "推断结果") + (reason ? "：" + reason : "") +
      (src ? " · 来源：" + src : "") + conf;
    return el("span", { class: "ev ev-" + ev, title: title }, label);
  }

  function workspaceForSession(s) {
    if (!s || !s.workspace_id) return null;
    var list = (state && state.worktrees) || [];
    for (var i = 0; i < list.length; i++) if (list[i].workspace_id === s.workspace_id) return list[i];
    return null;
  }

  function sessionMiniLabel(s) {
    if (s.coding) {
      var c = s.coding;
      return codingToolLabel(c.tool) + " · " + codingStateLabel(c.activity_state) +
        (c.activity_summary ? " · " + c.activity_summary : (s.objective ? " · " + s.objective : ""));
    }
    return s.objective || "未上报目标";
  }

  var TEST_OUTCOME_LABELS = {
    passed: "通过",
    failed: "失败",
    unknown: "未知",
  };

  function testPill(test) {
    if (!test) return null;
    var cls = test.outcome === "passed" ? "green" : test.outcome === "failed" ? "red" : "outline";
    var parts = [];
    if (test.passed !== null && test.passed !== undefined) parts.push(test.passed + " 通过");
    if (test.failed !== null && test.failed !== undefined) parts.push(test.failed + " 失败");
    if (test.skipped !== null && test.skipped !== undefined) parts.push(test.skipped + " 跳过");
    var label = "测试" + (TEST_OUTCOME_LABELS[test.outcome] || test.outcome || "未知") + (parts.length ? " · " + parts.join("，") : "");
    return el("span", { class: "pill " + cls, title: test.summary || "" }, label);
  }

  var OVERLAP_KIND_LABELS = {
    changed_files: "变更文件重叠",
    related_issue: "关联同一 Issue",
    same_branch: "同一分支",
    related_branch: "相关分支",
  };

  function overlapKind(kind) {
    return OVERLAP_KIND_LABELS[kind] || String(kind || "").replace(/_/g, " ");
  }

  function branchChip(branch, detached, head) {
    if (detached || !branch) {
      return el("span", { class: "branch detached", title: "分离头指针（detached HEAD）" }, "分离 HEAD @" + (head ? String(head).slice(0, 7) : "未知"));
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

  /* ---------- 渲染 ---------- */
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
        sessions.map(function (s) {
          return el("span", null, "· " + sessionMiniLabel(s));
        })
      ));
    }
    return el("div", { class: "wt" }, children);
  }

  function renderSession(s) {
    if (s.coding) return renderCodingSession(s);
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

  function renderCodingSession(s) {
    var c = s.coding || {};
    var ws = workspaceForSession(s);
    var head = el("div", { class: "session-line" },
      codingStatePill(c),
      el("span", { class: "tool-badge" }, codingToolLabel(c.tool)),
      evidenceBadge(c),
      s.objective ? el("span", { class: "session-objective" }, s.objective) :
        el("span", { class: "muted" }, c.state_evidence === "observed" ? "工具直接观测" : "本地元数据推断"));
    var children = [head];
    if (c.activity_summary) {
      children.push(el("div", { class: "coding-summary" }, c.activity_summary));
    }
    var loc = [];
    if (ws) {
      loc.push(el("span", { class: "repo-link" }, ws.repository_name || ws.repository_id));
      loc.push(branchChip(ws.branch, ws.detached, ws.head_commit));
      loc.push(el("span", { class: "pill outline" }, ws.is_main ? "主工作树" : "独立 worktree"));
    } else if (s.workspace_id) {
      loc.push(el("span", { class: "muted" }, "工作树 " + shortId(s.workspace_id, 14)));
    } else {
      loc.push(el("span", { class: "muted" }, "未关联 Git 工作树"));
    }
    children.push(el("div", { class: "wt-meta" }, loc));
    var detail = [];
    if (c.tool_version) detail.push(codingToolLabel(c.tool) + " " + c.tool_version);
    var reason = CODING_REASON_LABELS[c.state_reason] || c.state_reason;
    if (reason) detail.push("依据：" + reason);
    if (c.activity_source) detail.push("来源：" + (CODING_SOURCE_LABELS[c.activity_source] || c.activity_source));
    if (c.confidence) detail.push("置信度 " + (CODING_CONFIDENCE_LABELS[c.confidence] || c.confidence));
    if (c.recent_files_changed) detail.push("变更文件 " + c.recent_files_changed);
    if (detail.length) {
      children.push(el("div", { class: "session-foot coding-meta" }, detail.map(function (d) { return el("span", null, d); })));
    }
    var foot = [];
    foot.push(el("span", { title: "会话 " + s.session_id }, "开始于 " + ago(s.started_at)));
    foot.push(el("span", { title: (c.last_activity_at || s.updated_at || "") }, "最近活动 " + ago(c.last_activity_at || s.updated_at)));
    foot.push(el("span", { title: "状态最后更新 " + (s.updated_at || "") }, "状态更新于 " + ago(s.updated_at)));
    if (s.ended_at) foot.push(el("span", { title: s.ended_at }, "结束于 " + ago(s.ended_at)));
    children.push(el("div", { class: "session-foot" }, foot));
    return el("div", { class: "session coding-session" }, children);
  }

  function renderMembers() {
    clear(membersEl);
    var members = state.members || [];
    if (!members.length) {
      membersEl.append(el("div", { class: "block empty" }, "尚无成员注册。"));
      return;
    }
    members.forEach(function (m) {
      var member = m.member;
      var allSessions = m.sessions || [];
      var codingSessions = allSessions.filter(function (s) { return !!s.coding; });
      var otherSessions = allSessions.filter(function (s) { return !s.coding; });
      var openCoding = codingSessions.filter(function (s) {
        var st = s.coding && s.coding.activity_state;
        return st === "active" || st === "idle";
      });
      var closedCoding = codingSessions.filter(function (s) {
        var st = s.coding && s.coding.activity_state;
        return !(st === "active" || st === "idle");
      });
      var codingActiveCount = openCoding.filter(function (s) { return s.coding.activity_state === "active"; }).length;
      var codingIdleCount = openCoding.filter(function (s) { return s.coding.activity_state === "idle"; }).length;
      var codingTools = [];
      openCoding.forEach(function (s) {
        var t = codingToolLabel(s.coding.tool);
        if (codingTools.indexOf(t) < 0) codingTools.push(t);
      });
      var openSessions = otherSessions.filter(function (s) { return s.status === "active" || s.status === "blocked"; });
      var closedSessions = otherSessions.filter(function (s) { return s.status !== "active" && s.status !== "blocked"; }).slice(0, 3);
      var onlineDevices = (m.devices || []).filter(function (d) { return d.online; });
      var devicesForPresence = m.devices || [];
      var memberPresenceLabel = m.online
        ? "在线 · " + onlineDevices.length + " 台设备"
        : devicesForPresence.some(function (d) { return d.presence === "unknown"; })
          ? "连接暂时未知"
          : devicesForPresence.some(function (d) { return d.presence === "stopped"; })
            ? "已正常退出"
            : "离线";
      var presence = [];
      presence.push(el("span", { class: "pill " + (m.online ? "green" : "") },
        el("span", { class: "dot " + (m.online ? "on" : "off") }),
        memberPresenceLabel));
      presence.push(el("span", { class: "pill " + (openSessions.length ? "blue" : "outline") },
        openSessions.length + " 个开放会话"));
      if (codingSessions.length) {
        presence.push(el("span", { class: "pill " + (codingActiveCount ? "blue" : "outline"), title: "AI 编程工具会话（与设备在线、工作会话生命周期分开统计）" },
          "AI 编码 · " + codingActiveCount + " 活跃" + (codingIdleCount ? " / " + codingIdleCount + " 空闲" : "")));
        if (codingTools.length) {
          presence.push(el("span", { class: "pill outline", title: "当前使用的编程工具" }, codingTools.join(" + ")));
        }
      }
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

      var wtCol = el("div", { class: "member-col" },
        el("h3", null, "工作树 · " + (m.worktrees || []).length));
      if ((m.worktrees || []).length) {
        m.worktrees.forEach(function (w) { wtCol.append(renderWorktree(w)); });
      } else {
        wtCol.append(el("div", { class: "muted" }, "尚未观测到工作树。"));
      }

      var sCol = el("div", { class: "member-col" }, el("h3", null, "工作会话"));
      if (codingSessions.length) {
        var agg = el("div", { class: "coding-aggregate" },
          el("span", { class: "label" }, "AI 编程"),
          codingTools.map(function (t) { return el("span", { class: "tool-badge" }, t); }),
          el("span", { class: "pill " + (codingActiveCount ? "green" : "outline") }, codingActiveCount + " 个活跃"),
          el("span", { class: "pill " + (codingIdleCount ? "amber" : "outline") }, codingIdleCount + " 个空闲"));
        sCol.append(agg);
        if (openCoding.length) {
          openCoding.forEach(function (s) { sCol.append(renderSession(s)); });
        }
        if (closedCoding.length) {
          var more = el("details", { class: "coding-more" },
            el("summary", null, "最近结束或状态未知的 AI 会话 · " + closedCoding.length));
          closedCoding.slice(0, 8).forEach(function (s) { more.append(renderSession(s)); });
          sCol.append(more);
        }
      }
      if (openSessions.length) {
        openSessions.forEach(function (s) { sCol.append(renderSession(s)); });
      } else if (!codingSessions.length) {
        sCol.append(el("div", { class: "muted" }, "没有活跃或受阻的会话。"));
      }
      if (closedSessions.length) {
        sCol.append(el("h3", { style: "margin-top:10px" }, "最近结束"));
        closedSessions.forEach(function (s) { sCol.append(renderSession(s)); });
      }

      var deviceLine = (m.devices || []).map(function (d) {
        return el("span", null,
          el("span", { class: "dot " + (d.online ? "on" : "off") }),
          " ", el("b", null, d.name), " " + d.os + "/" + d.arch + " · " + presenceLabel(d) + (d.online ? "" : d.last_seen_at ? " · 最近在线 " + ago(d.last_seen_at) : "") + (d.paused ? " · 已暂停" : ""));
      });

      var block = el("div", { class: "block" },
        head,
        el("div", { class: "member-body" }, wtCol, sCol),
        el("div", { class: "devices" }, deviceLine.length ? deviceLine : "尚未注册设备。"));
      membersEl.append(block);
    });
  }

  function renderProject(pt, repoId, memberName) {
    var sessions = (state.sessions || []).filter(function (s) {
      return (s.workspace_id && s.workspace_id === pt.workspace_id && (s.status === "active" || s.status === "blocked"));
    });
    var children = [renderWorktree(pt, { hideRepo: true, memberName: memberName })];
    sessions.forEach(function (s) {
      if (s.coding) {
        var c = s.coding;
        children.push(el("div", { class: "session-step coding-step" },
          codingStatePill(c), " ", el("span", { class: "tool-badge" }, codingToolLabel(c.tool)), " ",
          evidenceBadge(c), " ",
          el("span", { class: "summary" }, c.activity_summary || sessionMiniLabel(s)),
          c.last_activity_at ? el("span", { class: "muted" }, " · 最近活动 " + ago(c.last_activity_at)) : null));
      } else {
        children.push(el("div", { class: "session-step" },
          statusPill(s.status), " ", s.objective || el("span", { class: "muted" }, "未上报目标"),
          s.current_step ? el("span", null, " · " + s.current_step) : null,
          " ", provBadge(s.source)));
      }
    });
    return el("div", { class: "wt" }, children);
  }

  async function toggleSharing(repo, btn) {
    var next = repo.visibility === "private" ? "team" : "private";
    btn.disabled = true;
    try {
      var resp = await fetch(withToken("/api/v1/mypulse/repositories/" + encodeURIComponent(repo.repository_id)), {
        method: "PATCH",
        headers: { "Content-Type": "application/json", Accept: "application/json" },
        body: JSON.stringify({ visibility: next }),
      });
      if (resp.status === 401 || resp.status === 403) {
        showAuth("只有仓库所有者才能修改共享设置。");
        return;
      }
      if (!resp.ok) throw new Error("HTTP " + resp.status);
      await refreshState();
    } catch (e) {
      bannerEl.hidden = false;
      bannerEl.textContent = "无法修改共享设置：" + e.message;
    } finally {
      btn.disabled = false;
    }
  }

  function visibilityLabel(v) {
    return v === "team" ? "团队可见" : v === "private" ? "私有" : v;
  }

  function renderProjects() {
    clear(projectsEl);
    var repos = state.repositories || [];
    if (!repos.length) {
      projectsEl.append(el("div", { class: "block empty" }, "尚未发现任何仓库。"));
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
          var shareBtn = el("button", {
            class: "share-toggle",
            title: "切换团队是否可以看到该仓库的进度",
          }, repo.visibility === "team" ? "已共享 · 点击设为私有" : "私有 · 点击共享");
          shareBtn.addEventListener("click", function () { toggleSharing(repo, shareBtn); });
          head.push(shareBtn);
        } else {
          head.push(el("span", { class: "pill " + (repo.visibility === "team" ? "green" : "outline") }, visibilityLabel(repo.visibility)));
        }
      }
      if (repo.ci_status) {
        var ci = repo.ci_status;
        var cls = ci.status === "completed" ? (ci.conclusion === "success" ? "green" : ci.conclusion === "failure" ? "red" : "amber") : "blue";
        head.push(el("span", { class: "pill " + cls, title: (ci.name || "CI") + " · " + ci.status + (ci.conclusion ? "/" + ci.conclusion : "") }, "CI " + (ci.conclusion || ci.status)));
      }
      var block = el("div", { class: "block" }, el("div", { class: "block-head" }, head));

      // 重叠（仅为潜在重叠，并非冲突）。
      overlaps.forEach(function (o) {
        var reasons = o.reasons.map(function (r) {
          return el("span", { class: "pill amber" }, overlapKind(r.kind) + "：" + r.detail);
        });
        block.append(el("div", { class: "overlap" },
          el("div", { class: "overlap-title" }, "潜在重叠", el("span", { class: "pill outline" }, overlapKind(o.kind)), el("span", { class: "muted" }, "并非合并冲突")),
          el("div", { class: "overlap-sides" },
            el("b", null, o.left.member_name), " ", branchChip(o.left.branch, false, null), " ↔ ",
            el("b", null, o.right.member_name), " ", branchChip(o.right.branch, false, null)),
          el("div", { class: "overlap-reasons" }, reasons)));
      });

      var left = el("div", { class: "project-col" }, el("h3", null, "活跃工作树与会话 · " + repoWts.length));
      if (repoWts.length) {
        repoWts.forEach(function (w) { left.append(renderProject(w, repo.repository_id, memberNames[w.member_id] || w.member_id)); });
      } else {
        left.append(el("div", { class: "muted" }, "没有活跃工作树。"));
      }

      var right = el("div", { class: "project-col" },
        el("h3", null, "Pull Request · " + repo.pull_requests.length));
      if (repo.pull_requests.length) {
        right.append(el("ul", { class: "gh-list" }, repo.pull_requests.map(function (pr) {
          var pill = pr.merged ? el("span", { class: "pill violet" }, "已合并") : el("span", { class: "pill " + (pr.state === "open" ? "green" : "") }, pr.state === "open" ? "开放" : pr.state === "closed" ? "已关闭" : pr.state);
          return el("li", null, el("span", { class: "gh-num" }, "#" + pr.number), el("span", { class: "gh-title", title: pr.title }, pr.title), pill);
        })));
      } else {
        right.append(el("div", { class: "muted" }, "暂无 Pull Request 数据（接入 GitHub 后自动填充）。"));
      }
      right.append(el("h3", { style: "margin-top:12px" }, "Issue · " + repo.issues.length));
      if (repo.issues.length) {
        right.append(el("ul", { class: "gh-list" }, repo.issues.map(function (issue) {
          return el("li", null, el("span", { class: "gh-num" }, "#" + issue.number), el("span", { class: "gh-title", title: issue.title }, issue.title),
            el("span", { class: "pill " + (issue.state === "open" ? "green" : "") }, issue.state === "open" ? "开放" : issue.state === "closed" ? "已关闭" : issue.state));
        })));
      } else {
        right.append(el("div", { class: "muted" }, "暂无 Issue 数据（接入 GitHub 后自动填充）。"));
      }

      block.append(el("div", { class: "project-grid" }, left, right));

      // 附加到本仓库的 AI 进展摘要（最新的在前）。
      var summaries = (state.summaries || []).filter(function (s) {
        return s.repository_id === repo.repository_id;
      }).slice(0, 5);
      if (summaries.length) {
        var sumWrap = el("div", { class: "summary-list" },
          el("h3", null, "AI 进展摘要 · " + summaries.length));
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
      projectsEl.append(block);
    });
  }

  function renderActivity() {
    clear(activityEl);
    var items = (state.activity || []).slice().sort(function (a, b) { return a.cursor - b.cursor; }).reverse();
    if (!items.length) {
      activityEl.append(el("div", { class: "block empty" }, "暂无开发活动。文件保存、心跳与工具调用从不会显示在此处。"));
      return;
    }
    var list = el("ul", { class: "timeline" }, items.slice(0, 120).map(function (a) {
      var occurred = parseTs(a.occurred_at);
      return el("li", null,
        el("span", { class: "t", title: a.occurred_at || "" }, occurred ? ago(a.occurred_at) : "未知"),
        el("span", { class: "who" }, a.member_name || "系统"),
        el("span", { class: "what" },
          provBadge(a.source),
          el("span", { class: "summary" }, a.summary),
          a.repository_name ? el("span", { class: "where" }, "· " + a.repository_name) : null));
    }));
    activityEl.append(el("div", { class: "block" }, list));
  }

  function hashOf(value) {
    try { return JSON.stringify(value); } catch (e) { return String(Date.now()); }
  }

  function renderCurrent(force) {
    if (!state) return;
    if (currentView === "members") {
      var h = hashOf([state.members, state.worktrees, state.sessions]);
      if (force || h !== rendered.members) { renderMembers(); rendered.members = h; }
      membersEl.hidden = false; projectsEl.hidden = true; activityEl.hidden = true;
    } else if (currentView === "projects") {
      var hp = hashOf([state.repositories, state.worktrees, state.sessions, state.overlaps, state.summaries]);
      if (force || hp !== rendered.projects) { renderProjects(); rendered.projects = hp; }
      projectsEl.hidden = false; membersEl.hidden = true; activityEl.hidden = true;
    } else {
      var ha = hashOf(state.activity);
      if (force || ha !== rendered.activity) { renderActivity(); rendered.activity = ha; }
      activityEl.hidden = false; membersEl.hidden = true; projectsEl.hidden = true;
    }
    document.getElementById("count-members").textContent = String((state.members || []).length);
    document.getElementById("count-projects").textContent = String((state.repositories || []).length);
    document.getElementById("count-activity").textContent = String((state.activity || []).length);
    var now = new Date();
    clockEl.textContent = "更新于 " + now.toLocaleTimeString("zh-CN", { hour12: false });
    var overlaps = (state.overlaps || []).length;
    if (overlaps > 0) {
      bannerEl.hidden = false;
      bannerEl.textContent = "检测到 " + overlaps + " 处潜在开发重叠——请查看“项目”视图。此类情况仅归类为潜在重叠，并非已确认的冲突。";
    } else {
      bannerEl.hidden = true;
    }
  }

  /* ---------- 数据流 ---------- */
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

    stream.onopen = function () { setConn("live", "实时"); };

    stream.addEventListener("state", function (ev) {
      try {
        var data = JSON.parse(ev.data);
        state = data;
        cursor = Math.max(cursor, data.cursor || 0);
        rendered.members = rendered.projects = rendered.activity = null;
        setConn("live", "实时");
        renderCurrent(false);
        overlayEl.hidden = true;
      } catch (e) { /* 忽略格式错误的帧 */ }
    });

    stream.addEventListener("update", function (ev) {
      try {
        var u = JSON.parse(ev.data);
        if (u.cursor) cursor = Math.max(cursor, u.cursor);
        if (u.activity && state) mergeActivity(u.activity);
        scheduleRefresh();
      } catch (e) { /* 忽略 */ }
    });

    stream.onerror = function () {
      // EventSource 会自动使用 Last-Event-ID（游标）重连。
      setConn("down", "重新连接中…");
    };
  }

  /* ---------- 标签页与主题 ---------- */
  document.getElementById("tabs").addEventListener("click", function (ev) {
    var btn = ev.target.closest ? ev.target.closest(".tab") : null;
    if (!btn) return;
    var view = btn.getAttribute("data-view");
    if (!view || view === currentView) return;
    currentView = view;
    Array.prototype.forEach.call(document.querySelectorAll(".tab"), function (t) {
      var active = t === btn;
      t.classList.toggle("active", active);
      t.setAttribute("aria-selected", active ? "true" : "false");
    });
    renderCurrent(false);
  });

  function currentTheme() {
    var stored = null;
    try { stored = localStorage.getItem("mypulse-theme"); } catch (e) {}
    if (stored === "dark" || stored === "light") return stored;
    return window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
  }

  function applyTheme(theme) {
    if (theme === "dark") document.documentElement.setAttribute("data-theme", "dark");
    else document.documentElement.removeAttribute("data-theme");
  }

  applyTheme(currentTheme());

  document.getElementById("theme").addEventListener("click", function () {
    var next = currentTheme() === "dark" ? "light" : "dark";
    try { localStorage.setItem("mypulse-theme", next); } catch (e) {}
    applyTheme(next);
  });

  setInterval(function () { renderCurrent(true); }, 15000);

  /* ---------- 启动 ---------- */
  checkHealth().then(loadMe);
  refreshState();
  connect();
})();
