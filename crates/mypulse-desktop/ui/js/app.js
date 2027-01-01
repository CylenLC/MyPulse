/* MyPulse Desktop — application shell, views and interactions.
 * Uses the shared model/store/API facade from shared/mypulse-shared.js and the
 * Tauri IPC bridge in Rust (no server credentials ever reach this file). */
(function () {
  "use strict";

  var S = window.MyPulseShared;
  var Fmt = S.format;
  var Meta = S.meta;
  var D = S.derive;
  var Charts = window.MyPulseCharts;

  var TAURI = window.__TAURI__ || null;
  var invoke = TAURI && TAURI.core ? TAURI.core.invoke : function () {
    return Promise.reject(new Error("当前环境不支持 Tauri IPC"));
  };
  var listen = TAURI && TAURI.event ? TAURI.event.listen.bind(TAURI.event) : null;

  var store = S.createStore();
  var api = S.createApi({
    getState: function () { return invoke("server_state"); },
    getActivity: function (after, limit) { return invoke("server_activity", { after: after, limit: limit }); },
    getHealth: function () { return invoke("server_health"); },
    getMe: function () { return invoke("server_me"); },
  });

  var boot = null;
  var settings = { server_url: "", theme: "system", glass_opacity: 0.38, material: "native", notifications: true, onboarding_complete: false };
  var agent = null;
  var conn = { status: "connecting", error: null };
  var view = "overview";
  var desktopAutostart = false;
  var started = false;
  var agentTimer = null;
  var lastConnNotified = null;
  var lastAgentRunning = null;
  var suppressAgentNotify = false;
  var lastTrayKey = "";

  /* Live activity flow graph (ported from web dashboard).
   * The instance and its DOM root are kept across overview re-renders:
   * renderOverview wipes the section via innerHTML, so mountFlow()
   * re-attaches the preserved root instead of rebuilding it. */
  var flow = null;
  var flowRootEl = null;

  var ui = {
    memberId: null,
    projectId: null,
    skylineMode: "24h",
    filters: { memberId: "", projectId: "", typePrefix: "", range: "all", query: "" },
    activityHistoryLoaded: false,
    activityLoading: false,
    pendingNew: 0,
    renderedCursor: 0,
    seenCursors: null,
    settingsDraft: null,
    doctor: null,
    logs: null,
    logsLoading: false,
    reportedReady: false,
    auth: { message: "", busy: false },
    onboarding: null,
  };
  var scrollPositions = {};

  var content = document.getElementById("content");
  var appEl = document.getElementById("app");

  /* ------------------------------------------------------------------ */
  /* Utilities                                                           */
  /* ------------------------------------------------------------------ */

  function esc(value) {
    return String(value === null || value === undefined ? "" : value).replace(/[&<>"']/g, function (c) {
      return { "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c];
    });
  }

  function icon(name, cls) {
    return '<svg class="' + (cls || "ico") + '"><use href="#i-' + name + '"></use></svg>';
  }

  var AVATAR_HUES = [160, 204, 258, 24, 340, 44, 186, 286];
  function avatar(name, size) {
    var text = String(name || "");
    var hash = 0;
    for (var i = 0; i < text.length; i++) hash = (hash * 131 + text.charCodeAt(i)) >>> 0;
    var hue = AVATAR_HUES[hash % AVATAR_HUES.length];
    return '<span class="avatar ' + (size || "") + '" style="--av-h:' + hue + '">' + esc(Fmt.initials(name)) + "</span>";
  }

  function eventCategory(e) {
    var prefix = String((e && e.event_type) || "").split(".")[0];
    if (prefix === "session") return "session";
    if (prefix === "git") return "git";
    if (prefix === "worktree") return "worktree";
    if (prefix === "repository") return "repo";
    if (prefix === "device") return "device";
    if (e && e.source === "github") return "github";
    return "other";
  }

  var CATEGORY_LABELS = { git: "代码变更", session: "会话", worktree: "工作树", repo: "仓库", device: "设备", github: "GitHub", other: "其他" };

  function toneClass(e) {
    return "tone-" + eventCategory(e);
  }

  function dotClassForPresence(presence) {
    return presence === "working" ? "is-working"
      : presence === "idle" ? "is-idle"
      : presence === "unknown" ? "is-unknown"
      : presence === "stopped" ? "is-stopped"
      : "is-offline";
  }

  function dotClassForStatus(v) {
    return dotClassForPresence(v.status);
  }

  function statusText(v) {
    return Meta.presenceLabel(v.status);
  }

  function presencePillClass(presence) {
    return presence === "working" ? "mint" : presence === "idle" ? "amber" : presence === "unknown" ? "red" : "outline";
  }

  function localMemberView(state) {
    if (!state || !agent || !agent.credentials || !agent.credentials.member) return null;
    var localId = agent.credentials.member.id;
    var match = (state.members || []).filter(function (m) { return (m.member || {}).id === localId; })[0];
    return match ? D.memberView(match) : null;
  }

  function dirtyLabel(wt) {
    if (!wt.has_uncommitted_changes) return { text: "干净", cls: "mint" };
    var label = "改 " + (wt.modified_files || 0) + " · 暂 " + (wt.staged_files || 0) + " · 未 " + (wt.untracked_files || 0);
    if (wt.added_lines || wt.deleted_lines) label += " · +" + (wt.added_lines || 0) + " −" + (wt.deleted_lines || 0);
    return { text: label, cls: "amber" };
  }

  function branchChip(branch, detached, head) {
    if (detached || !branch) {
      return '<span class="branch-chip" title="分离头指针 (detached HEAD)">' + icon("branch", "ico ico-sm") + esc("detached @" + Fmt.shortSha(head || "")) + "</span>";
    }
    return '<span class="branch-chip" title="' + esc(branch) + '">' + icon("branch", "ico ico-sm") + esc(branch) + "</span>";
  }

  function ago(value) {
    return Fmt.relativeTime(value);
  }

  function hostOf(url) {
    try { return new URL(url).host; } catch (e) { return url || "未配置"; }
  }

  function toast(title, detail, isError) {
    var host = document.getElementById("toasts");
    var node = document.createElement("div");
    node.className = "toast" + (isError ? " err" : "");
    node.innerHTML = icon(isError ? "alert" : "check") + "<div><b>" + esc(title) + "</b>" + (detail ? "<span>" + esc(detail) + "</span>" : "") + "</div>";
    host.appendChild(node);
    setTimeout(function () {
      node.style.opacity = "0";
      node.style.transform = "translateY(6px)";
      node.style.transition = "opacity 180ms ease, transform 180ms ease";
      setTimeout(function () { node.remove(); }, 220);
    }, isError ? 5200 : 3400);
  }

  function ensureNotificationPermission() {
    try {
      var n = window.__TAURI__ && window.__TAURI__.notification;
      if (n && n.isPermissionGranted) {
        return n.isPermissionGranted().then(function (granted) {
          return granted ? "granted" : n.requestPermission();
        }).catch(function () { return "granted"; });
      }
    } catch (e) { /* plugin unavailable */ }
    return Promise.resolve("granted");
  }

  function notify(title, body) {
    if (!settings.notifications) return;
    ensureNotificationPermission().then(function (state) {
      if (state === "granted") return invoke("notify", { title: title, body: body });
      return null;
    }).catch(function () {});
  }

  function stripAnsi(text) {
    return String(text || "").replace(/\u001b\[[0-9;?]*[ -/]*[@-~]/g, "");
  }

  function withFocus(fn) {
    var active = document.activeElement;
    var id = active && active.id ? active.id : null;
    var start = active && typeof active.selectionStart === "number" ? active.selectionStart : null;
    var end = active && typeof active.selectionEnd === "number" ? active.selectionEnd : null;
    var scrollTop = active && active.closest ? (active.closest(".content") || {}).scrollTop : null;
    fn();
    if (scrollTop !== null && scrollTop !== undefined) content.scrollTop = scrollTop;
    if (id) {
      var next = document.getElementById(id);
      if (next) {
        next.focus();
        if (start !== null && end !== null && typeof next.setSelectionRange === "function") {
          try { next.setSelectionRange(start, end); } catch (e) { /* non-text input */ }
        }
      }
    }
  }

  /* ------------------------------------------------------------------ */
  /* Data flow                                                           */
  /* ------------------------------------------------------------------ */

  function setConn(status, error) {
    conn.status = status;
    conn.error = error || null;
    var pill = document.getElementById("connPill");
    var label = document.getElementById("connLabel");
    var dot = document.getElementById("brandLive");
    if (!pill || !label) return;
    var map = { live: ["is-live", "实时"], connecting: ["is-connecting", "连接中"], reconnecting: ["is-connecting", "重连中"], down: ["is-down", "连接中断"] };
    var item = map[status] || map.connecting;
    pill.className = "conn-pill " + item[0];
    label.textContent = item[1];
    if (dot) dot.className = "live-dot " + (status === "live" ? "is-live" : status === "down" ? "is-down" : "is-connecting");
    if (status === "down" && error) pill.title = error;
    else pill.removeAttribute("title");

    if (lastConnNotified && lastConnNotified !== status) {
      if (lastConnNotified === "live" && (status === "down" || status === "reconnecting")) {
        notify("MyPulse 连接中断", "与服务器的实时连接已断开，正在自动重连。");
      } else if (lastConnNotified !== "live" && status === "live") {
        notify("MyPulse 已重新连接", "团队实时数据流已恢复。");
      }
    }
    if (status === "live" || status === "down") lastConnNotified = status;
  }

  function scheduleRefresh() {
    if (scheduleRefresh._timer) return;
    scheduleRefresh._timer = setTimeout(function () {
      scheduleRefresh._timer = null;
      refreshState();
    }, 320);
  }

  var refreshInFlight = false;
  var refreshQueued = false;

  function refreshState() {
    if (!started) return;
    if (refreshInFlight) { refreshQueued = true; return Promise.resolve(); }
    refreshInFlight = true;
    return api.getState().then(function (state) {
      onState(state);
    }).catch(function (err) {
      handleServerError(err);
    }).then(function () {
      refreshInFlight = false;
      if (refreshQueued) { refreshQueued = false; refreshState(); }
    });
  }

  function handleServerError(err) {
    var msg = String((err && err.message) || err || "未知错误");
    if (msg.indexOf("401") >= 0 || msg.indexOf("unauthorized") >= 0) {
      setConn("down", "需要登录");
      showAuthGate();
      return;
    }
    setConn("down", msg);
  }

  function onState(state) {
    if (!state) return;
    store.applyState(state);
    if (!ui.reportedReady && started) {
      ui.reportedReady = true;
      invoke("report_client", {
        message: "ui ready: view=" + view + " members=" + (state.members || []).length + " projects=" + (state.repositories || []).length + " activity=" + (state.activity || []).length + " cursor=" + (state.cursor || 0),
      }).catch(function () {});
    }
    hideAuthGate();
    if (conn.status !== "live") setConn("live");
    updateChrome();
    if (view === "activity") {
      var items = state.activity || [];
      var newest = items.length ? items[items.length - 1].cursor : 0;
      if (started && content.scrollTop > 110 && newest > ui.renderedCursor) {
        var added = items.filter(function (a) { return a.cursor > ui.renderedCursor; }).length;
        ui.pendingNew += added;
        updateNewPill();
        return;
      }
    }
    if (view === "overview") scheduleOverviewRender();
    else if (view !== "settings") render();
  }

  /* Coalesce stream-driven overview updates so innerHTML refreshes of
   * non-flow cards cannot starve scrolling inside the flow graph. */
  function scheduleOverviewRender() {
    var now = Date.now();
    var last = scheduleOverviewRender._last || 0;
    if (!last || now - last >= 600) {
      scheduleOverviewRender._last = now;
      if (view === "overview") render();
      return;
    }
    if (scheduleOverviewRender._t) return;
    scheduleOverviewRender._t = setTimeout(function () {
      scheduleOverviewRender._t = null;
      scheduleOverviewRender._last = Date.now();
      if (view === "overview") render();
    }, Math.max(60, 600 - (now - last)));
  }

  function onStreamEvent(payload) {
    if (!payload || !payload.kind) return;
    if (payload.kind === "state") {
      onState(payload.data);
    } else if (payload.kind === "update") {
      var needsRefresh = store.applyUpdate(payload.data);
      if (needsRefresh) scheduleRefresh();
      if (view === "overview" && payload.data && payload.data.activity) updateChrome();
    } else if (payload.kind === "connection") {
      var data = payload.data || {};
      if (data.status === "live") {
        var wasDown = conn.status === "down";
        setConn("live");
        if (wasDown) refreshState();
      } else if (data.status === "connecting") {
        if (conn.status !== "down") setConn("connecting");
      } else if (data.status === "reconnecting") {
        if (conn.status !== "down") setConn("reconnecting", data.error);
      } else if (data.status === "down") {
        setConn("down", data.error || "无法连接服务器");
      }
    }
  }

  /* ------------------------------------------------------------------ */
  /* Agent status                                                        */
  /* ------------------------------------------------------------------ */

  function applyAgentSnapshot(snapshot) {
    if (!snapshot) return;
    agent = snapshot;
    var running = !!agent.running;
    if (lastAgentRunning === true && running === false && !suppressAgentNotify) {
      notify("本地 Agent 已停止", "工作活动采集已中断，可在托盘菜单或设置中重新启动。");
    }
    lastAgentRunning = running;
  }

  function refreshAgent() {
    return invoke("agent_status").then(function (snapshot) {
      applyAgentSnapshot(snapshot);
      updateChrome();
      if (view === "settings" && !(ui.settingsDraft && ui.settingsDraft.dirty)) {
        // Keep the settings view live unless the user is editing scan roots.
        var active = document.activeElement;
        var editing = active && active.closest && active.closest("#view-settings") && /INPUT|TEXTAREA|SELECT/.test(active.tagName);
        if (!editing) renderSettingsView(document.getElementById("view-settings"));
      }
      return snapshot;
    }).catch(function () { return null; });
  }

  function agentAction(name, args) {
    return invoke(name, args || {}).then(function (result) {
      if (result && result.running !== undefined) applyAgentSnapshot(result);
      return result;
    });
  }

  /* ------------------------------------------------------------------ */
  /* Chrome                                                              */
  /* ------------------------------------------------------------------ */

  function updateChrome() {
    var state = store.getState();
    var ov = state ? D.overview(state) : null;
    document.getElementById("badgeMembers").textContent = ov ? ov.totalMembers : "0";
    document.getElementById("badgeProjects").textContent = ov ? ov.totalProjects : "0";
    document.getElementById("badgeActivity").textContent = ov ? ov.totalEvents : "0";

    var pending = agent && agent.status ? agent.status.pending_events : null;
    var running = !!(agent && agent.running);
    var paused = !!(agent && agent.paused);
    var configured = !!(agent && agent.configured);

    var local = localMemberView(state);
    var presence = local ? local.status : null;
    var agentTitle;
    var dotClass;
    if (running) {
      if (paused) { agentTitle = "Agent 已暂停"; dotClass = "is-paused"; }
      else if (presence === "working") { agentTitle = "Agent 正在工作"; dotClass = "is-working"; }
      else if (presence === "idle") { agentTitle = "Agent 空闲"; dotClass = "is-idle"; }
      else if (presence === "unknown") { agentTitle = "Agent 连接异常"; dotClass = "is-unknown"; }
      else if (presence === "stopped") { agentTitle = "Agent 已停止"; dotClass = "is-stopped"; }
      else if (presence === "offline") { agentTitle = "Agent 离线"; dotClass = "is-offline"; }
      else { agentTitle = "Agent 运行中"; dotClass = "is-online"; }
    } else {
      agentTitle = configured ? "Agent 已停止" : "Agent 未配置";
      dotClass = configured ? "is-stopped" : "is-offline";
    }
    var dot = document.getElementById("agentDot");
    dot.className = "status-dot " + dotClass;
    document.getElementById("agentCardTitle").textContent = agentTitle;
    var badge = document.getElementById("agentCardBadge");
    badge.hidden = !(running && paused);

    var sub = "请先初始化 MyPulse CLI";
    if (running || configured) {
      var syncState = agent.status && agent.status.sync ? agent.status.sync.state : null;
      var syncLabels = { ok: "已同步", synced: "已同步", idle: "空闲", syncing: "同步中", offline: "离线", paused: "已暂停", unauthenticated: "未认证", error: "同步异常" };
      var memberName = agent.credentials && agent.credentials.member ? agent.credentials.member.name : null;
      sub = (memberName ? memberName + " · " : "") + (running ? (syncLabels[syncState] || "运行中") : "已停止");
    } else if (agent && agent.home) {
      sub = hostOf(settings.server_url);
    }
    document.getElementById("agentCardSub").textContent = sub;
    document.getElementById("agentPending").textContent = pending === null || pending === undefined ? "—" : String(pending);

    var projectLabel = "—";
    if (state && agent && agent.credentials && agent.credentials.member) {
      var localId = agent.credentials.member.id;
      var localMember = state.members.filter(function (m) { return (m.member || {}).id === localId; })[0];
      if (localMember) {
        var localView = D.memberView(localMember);
        projectLabel = localView.current ? localView.projectName : "空闲";
      }
    }
    document.getElementById("agentProject").textContent = projectLabel;

    var runLabel = agentTitle + (running && !paused && presence ? " · " + Meta.presenceLabel(presence) : "");
    var connLabel = conn.status === "live" ? "服务器实时连接" : conn.status === "down" ? "服务器连接异常" : "服务器连接中";
    refreshTray(runLabel, connLabel, "工作项目 " + projectLabel, running, paused);

    // Toolbar subtitle follows the active view.
    var title = document.getElementById("pageTitle");
    var subEl = document.getElementById("pageSub");
    title.textContent = views[view].title;
    subEl.textContent = views[view].subtitle(state, ov);
  }

  function refreshTray(agentLabel, connLabel, projectLabel, running, paused) {
    var payload = { agentLabel: agentLabel, connLabel: connLabel, projectLabel: projectLabel, running: running, paused: paused };
    var key = JSON.stringify(payload);
    if (key === lastTrayKey) return;
    lastTrayKey = key;
    invoke("tray_refresh", { status: payload }).catch(function () {});
  }

  function updateClock() {
    var el = document.getElementById("toolbarClock");
    if (!el) return;
    el.textContent = new Date().toLocaleTimeString("zh-CN", { hour: "2-digit", minute: "2-digit", hour12: false });
  }

  /* ------------------------------------------------------------------ */
  /* View fragments                                                      */
  /* ------------------------------------------------------------------ */

  function worktreeRow(wt, opts) {
    opts = opts || {};
    var dirty = dirtyLabel(wt);
    var line = [];
    if (opts.lead) line.push('<span class="wt-repo">' + esc(opts.lead) + "</span>");
    else if (!opts.hideRepo) line.push('<span class="wt-repo">' + esc(wt.repository_name || wt.repository_id) + "</span>");
    line.push(branchChip(wt.branch, wt.detached, wt.head_commit));
    line.push('<span class="pill sm ' + dirty.cls + '">' + esc(dirty.text) + "</span>");
    if (wt.ahead !== null && wt.ahead !== undefined) line.push('<span class="mono muted">↑' + wt.ahead + " ↓" + wt.behind + "</span>");
    if (wt.is_main) line.push('<span class="pill sm outline">主工作树</span>');
    line.push('<span class="muted" style="font-size:10.5px">变更于 ' + esc(ago(wt.last_activity_at)) + "</span>");
    var html = '<div class="wt-row"><div class="wt-line">' + line.join("") + "</div>";
    if (wt.changed_files && wt.changed_files.length) {
      var files = wt.changed_files.slice(0, 6).join(", ");
      if (wt.changed_files.length > 6) files += " 等共 " + wt.changed_files.length + " 个文件";
      html += '<div class="wt-files" title="变更的相对路径">' + esc(files) + "</div>";
    }
    var sessions = wt.open_sessions || [];
    if (sessions.length) {
      html += '<div class="muted" style="font-size:10.5px">' + sessions.length + " 个活跃会话 · " + sessions.map(function (s) { return esc(s.objective || "未上报目标"); }).join(" · ") + "</div>";
    }
    html += "</div>";
    return html;
  }

  function sessionBlock(s) {
    var parts = [];
    parts.push('<div class="session-line">');
    parts.push('<span class="pill sm ' + (s.status === "active" ? "mint" : s.status === "blocked" ? "red" : "outline") + '">' + esc(Meta.statusLabel(s.status)) + "</span>");
    parts.push('<span class="session-objective' + (s.objective ? "" : " unknown") + '">' + esc(s.objective || "未上报目标") + "</span>");
    parts.push('<span class="pill sm outline">' + esc(Meta.sourceLabel(s.source)) + "</span>");
    parts.push("</div>");
    if (s.current_step) parts.push('<div class="session-step"><span class="label">步骤 </span>' + esc(s.current_step) + "</div>");
    if (s.blockers && s.blockers.length) {
      parts.push('<div class="tl-meta" style="margin-top:2px">' + s.blockers.map(function (b) { return '<span class="pill sm red">受阻 · ' + esc(b) + "</span>"; }).join("") + "</div>");
    }
    if (s.latest_summary) parts.push('<div class="session-step"><span class="label">摘要 </span>' + esc(s.latest_summary) + "</div>");
    var foot = [];
    if (s.test_status && s.test_status.outcome) {
      var outcome = s.test_status.outcome;
      var cls = outcome === "passed" ? "mint" : outcome === "failed" ? "red" : "outline";
      foot.push('<span class="pill sm ' + cls + '">测试 ' + esc(Meta.statusLabel(outcome) || outcome) + "</span>");
    }
    if (s.related_issue) foot.push('<span class="pill sm outline">Issue ' + esc(s.related_issue) + "</span>");
    if (s.related_pr) foot.push('<span class="pill sm outline">PR ' + esc(s.related_pr) + "</span>");
    foot.push("<span>开始于 " + esc(ago(s.started_at)) + "</span>");
    foot.push("<span>更新于 " + esc(ago(s.updated_at)) + "</span>");
    parts.push('<div class="session-foot">' + foot.join("") + "</div>");
    return '<div class="session-row">' + parts.join("") + "</div>";
  }

  function tlRow(a, opts) {
    opts = opts || {};
    var meta = [];
    if (opts.showMember !== false) meta.push('<span class="who">' + esc(a.member_name || "系统") + "</span>");
    meta.push('<span class="tl-tag">' + esc(Meta.eventTypeLabel(a.event_type)) + "</span>");
    if (a.repository_name) meta.push("<span>" + esc(a.repository_name) + "</span>");
    meta.push("<span>" + esc(Meta.sourceLabel(a.source)) + "</span>");
    return (
      '<div class="tl-row">' +
      '<span class="tl-time" title="' + esc(Fmt.dateTime(a.occurred_at)) + '">' + esc(Fmt.clockTime(a.occurred_at)) + "</span>" +
      '<span class="tl-dot ' + toneClass(a) + '"></span>' +
      '<div class="tl-body"><div class="tl-summary">' + esc(a.summary || Meta.eventTypeLabel(a.event_type)) + "</div>" +
      '<div class="tl-meta">' + meta.join("") + "</div></div>" +
      "</div>"
    );
  }

  /* ------------------------------------------------------------------ */
  /* Overview                                                            */
  /* ------------------------------------------------------------------ */

  function renderOverview(root) {
    var state = store.getState();
    if (!state) { root.innerHTML = ""; return; }
    var now = new Date();
    var ov = D.overview(state, now);
    var activity = state.activity || [];
    var today = activity.filter(function (a) { return D.isToday(a.occurred_at, now); });
    var counts = {};
    today.forEach(function (a) { var c = eventCategory(a); counts[c] = (counts[c] || 0) + 1; });
    var categories = ["git", "session", "worktree", "repo", "device", "github", "other"];
    var totalToday = today.length;
    var segs = totalToday
      ? categories.filter(function (c) { return counts[c]; }).map(function (c) {
          return '<span class="hero-track-seg tone-' + c + '" style="width:' + ((counts[c] / totalToday) * 100).toFixed(2) + '%"></span>';
        }).join("")
      : "";
    var legend = totalToday
      ? categories.filter(function (c) { return counts[c]; }).map(function (c) {
          return '<span class="legend-item"><span class="legend-dot tone-' + c + '" style="background:var(--' + (c === "git" ? "blue" : c === "session" ? "accent" : c === "worktree" || c === "repo" ? "violet" : c === "github" ? "orange" : "muted") + ')"></span>' + CATEGORY_LABELS[c] + " <b>" + counts[c] + "</b></span>";
        }).join("")
      : '<span class="legend-item">今日暂无新事件' + (ov.totalEvents ? " · 近期共 " + ov.totalEvents + " 件" : "") + "</span>";

    var commitsToday = today.filter(function (a) { return a.event_type === "git.commit_created"; }).length;
    var hourModel = D.activityByHour(activity, 24, now);
    var lastHour = hourModel.buckets.length ? hourModel.buckets[hourModel.buckets.length - 1].count : 0;
    var activeNow = ov.members.filter(function (m) { return m.working; }).length;
    var syncState = agent && agent.status && agent.status.sync ? agent.status.sync.state : null;
    var agentLine = agent && agent.running ? (agent.paused ? "已暂停" : syncState === "synced" ? "同步正常" : "运行中") : "未运行";
    var skyModel = ui.skylineMode === "24h" ? hourModel : D.activityByDay(activity, 14, now);
    var skySub = (ui.skylineMode === "24h" ? "过去 24 小时" : "过去 14 天") + " · 共 " + skyModel.total + " 件 · 峰值 " + skyModel.peak;

    var projects = D.activityByProject(state);
    var maxProject = projects.reduce(function (m, p) { return Math.max(m, p.count); }, 0);
    var projectRows = projects.length
      ? projects.slice(0, 6).map(function (p) {
          return (
            '<div class="bk-row"><div class="bk-top"><span class="bk-name">' + esc(p.name) + '</span><span class="bk-members">' + esc(p.members.join(" · ")) + "</span>" +
            '<span class="bk-count">' + p.count + "<small>件</small></span></div>" +
            '<div class="bk-track"><div class="bk-fill" style="width:' + (maxProject ? Math.max(4, (p.count / maxProject) * 100) : 0).toFixed(1) + '%"></div></div></div>'
          );
        }).join("")
      : '<div class="empty"><strong>暂无项目活动</strong>已上报的活动会按所属项目汇总在这里。</div>';

    var memberRows = ov.members.slice().sort(function (a, b) {
      var order = { working: 0, idle: 1, unknown: 2, stopped: 3, offline: 4 };
      return order[a.status] - order[b.status];
    }).slice(0, 6).map(function (m) {
      return memberRow(m);
    }).join("") || '<div class="empty"><strong>还没有成员</strong>成员通过 MyPulse CLI 登录并注册设备后会出现在这里。</div>';

    var recent = activity.slice().sort(function (a, b) { return (b.cursor || 0) - (a.cursor || 0); }).slice(0, 7).map(function (a) { return tlRow(a); }).join("");
    if (!recent) recent = '<div class="empty"><strong>暂无工作事件</strong>提交、分支切换或会话开始后会实时显示。</div>';

    ensureOverviewShell(root);
    var ovTop = root.querySelector("#ovTop");
    var ovBottom = root.querySelector("#ovBottom");
    ovTop.innerHTML =
      '<section class="hero-band">' +
        '<div class="card hero-card">' +
          '<div class="hero-eyebrow"><span class="eyebrow">团队今日活跃度</span><span class="live-inline"><span class="status-dot ' + (conn.status === "live" ? "is-online" : "is-offline") + '"></span>' + (conn.status === "live" ? "实时" : "未连接") + " · 同步于 " + esc(Fmt.clockTime(state.server_time)) + "</span></div>" +
          '<div class="hero-reading">' +
            '<div><div class="hero-figure-row"><span class="hero-number" id="heroNumber">' + Fmt.fullNumber(ov.todayEvents) + '</span><span class="hero-unit">今日事件</span></div>' +
            '<div class="hero-sub"><b>' + ov.activeMembers + "</b> 位成员正在工作 · 最近一小时 <b>" + lastHour + "</b> 件 · 今日提交 <b>" + commitsToday + "</b> 次</div></div>" +
            '<div class="hero-side-stats">' +
              '<div class="hero-stat"><dd>' + ov.onlineMembers + "<span style=\"color:var(--faint);font-weight:500;font-size:12px\"> / " + ov.totalMembers + "</span></dd><dt>成员在线</dt></div>" +
              '<div class="hero-stat"><dd>' + ov.openSessions + "</dd><dt>开放会话</dt></div>" +
              '<div class="hero-stat"><dd>' + ov.activeProjects + "</dd><dt>活跃项目</dt></div>" +
            "</div>" +
          "</div>" +
          '<div class="hero-track">' + segs + "</div>" +
          '<div class="hero-legend">' + legend + "</div>" +
        "</div>" +
        '<div class="card velocity-card">' +
          '<div class="velocity-head"><span class="eyebrow">实时状态 · LIVE</span><span class="velocity-delta"><span class="status-dot ' + (conn.status === "live" ? "is-online" : "is-offline") + '"></span>' + activeNow + " 人正在工作</span></div>" +
          '<div class="velocity-reading"><strong>' + ov.onlineMembers + '<span style="color:var(--faint);font-weight:500;font-size:15px"> / ' + ov.totalMembers + '</span></strong><span>成员在线</span></div>' +
          '<div class="spark-wrap" id="sparkWrap"></div>' +
          '<div class="velocity-foot"><span>本地 Agent <b>' + esc(agentLine) + "</b></span><span>待上传 <b>" + (agent && agent.status && agent.status.pending_events !== undefined ? agent.status.pending_events : "—") + "</b></span><span>过去 24 小时 <b>" + hourModel.total + "</b></span></div>" +
        "</div>" +
      "</section>" +

      '<section class="card kpi-strip">' +
        kpi("在线成员", ov.onlineMembers, "/ " + ov.totalMembers) +
        kpi("活跃项目", ov.activeProjects, "/ " + ov.totalProjects) +
        kpi("活跃工作空间", ov.activeWorkspaces, "") +
        kpi("开放会话", ov.openSessions, ov.blockedSessions ? ov.blockedSessions + " 受阻" : "") +
        kpi("待处理重叠", ov.overlaps, "", ov.overlaps > 0 ? "warn" : "") +
        kpi("今日事件", ov.todayEvents, "", "accent") +
      "</section>";

    ovBottom.innerHTML =
      '<section class="grid-main">' +
        '<div class="card skyline-card">' +
          '<div class="card-head"><div class="card-title">' + icon("pulse") + '活动天际线<span class="card-sub" style="font-weight:400;margin-left:2px">' + esc(skySub) + '</span></div>' +
          '<div class="seg" role="group" aria-label="时间范围"><button class="seg-btn' + (ui.skylineMode === "24h" ? " active" : "") + '" data-action="skyline-mode" data-value="24h">24 小时</button><button class="seg-btn' + (ui.skylineMode === "14d" ? " active" : "") + '" data-action="skyline-mode" data-value="14d">14 天</button></div></div>' +
          '<div class="skyline-wrap" id="skylineWrap"></div>' +
        "</div>" +
        '<div class="card breakdown-card">' +
          '<div class="card-head"><div class="card-title">' + icon("repo") + '项目活动分布</div><span class="card-sub">' + projects.length + " 个项目</span></div>" +
          '<div class="breakdown">' + projectRows + "</div>" +
          compositionHtml(state) +
        "</div>" +
      "</section>" +

      '<section class="grid-two">' +
        '<div class="card">' +
          '<div class="card-head"><div class="card-title">' + icon("members") + '成员实时状态</div><button class="s-btn ghost sm" data-nav="members">全部成员 ' + icon("chevron") + "</button></div>" +
          '<div class="member-rows">' + memberRows + "</div>" +
        "</div>" +
        '<div class="card">' +
          '<div class="card-head"><div class="card-title">' + icon("activity") + '最近工作事件</div><button class="s-btn ghost sm" data-nav="activity">全部活动 ' + icon("chevron") + "</button></div>" +
          '<div class="tl-list">' + recent + "</div>" +
        "</div>" +
      "</section>";

    mountOverviewCharts(state, now);
    mountFlow(state);
    animateHeroNumber(ov.todayEvents);
  }

  /* Overview shell: hero/KPI blocks and bottom cards update in place while
   * the Live Flow card stays permanently mounted (never detached by
   * innerHTML, never re-created on data refresh -> smooth scrolling). */
  function ensureOverviewShell(root) {
    if (root.querySelector("#ovTop") && root.querySelector("#flowMount")) return;
    destroyFlow();
    root.innerHTML =
      '<div id="ovTop"></div>' +
      '<section class="card flow-card">' +
        '<div class="card-head"><div class="card-title">' + icon("pulse") + 'Live Activity · 实时流向<span class="card-sub">成员 → 设备 → 项目 → 会话 · 上下滚动查看更多 · 点击卡片跳转详情</span></div></div>' +
        '<div id="flowMount"></div>' +
      "</section>" +
      '<div id="ovBottom"></div>';
  }

  function mountFlow(state) {
    var mount = document.getElementById("flowMount");
    if (!mount) return;
    var graph = state.graph;
    if (!window.MyPulseFlowGraph || !graph) return;
    if (flow && flowRootEl) {
      if (graph.revision !== undefined && graph.revision === mountFlow._rev) return;
      mountFlow._rev = graph.revision;
      flow.update(graph);
      return;
    }
    mountFlow._rev = graph.revision !== undefined ? graph.revision : -1;
    flowRootEl = document.createElement("div");
    mount.appendChild(flowRootEl);
    flow = window.MyPulseFlowGraph.create(flowRootEl, {
      onSelect: onFlowNodeSelect,
      reduceMotion: function () {
        return !!(window.matchMedia && window.matchMedia("(prefers-reduced-motion: reduce)").matches);
      },
    });
    flow.update(graph);
  }

  /* Desktop-idiomatic node interaction: jump to the matching view and
   * select the item, mirroring open-member / project selection. */
  function onFlowNodeSelect(node) {
    if (!node) return;
    var id = node.id || "";
    var d = node.detail || {};
    if (node.kind === "member" && id.indexOf("member:") === 0) {
      ui.memberId = id.slice("member:".length);
      navigate("members");
    } else if (node.kind === "repository" && id.indexOf("repo:") === 0) {
      ui.projectId = id.slice("repo:".length);
      navigate("projects");
    } else if ((node.kind === "device" || node.kind === "session") && d.member_id) {
      ui.memberId = d.member_id;
      navigate("members");
    }
  }

  function destroyFlow() {
    if (flow) { flow.destroy(); flow = null; }
    flowRootEl = null;
    mountFlow._rev = -1;
  }

  function compositionHtml(state) {
    var items = (state.activity || []).slice(-100);
    if (!items.length) return "";
    var counts = {};
    items.forEach(function (a) { var c = eventCategory(a); counts[c] = (counts[c] || 0) + 1; });
    var order = ["git", "session", "worktree", "repo", "device", "github", "other"].filter(function (c) { return counts[c]; });
    var total = items.length;
    var toneVar = { git: "var(--blue)", session: "var(--accent)", worktree: "var(--violet)", repo: "var(--violet)", device: "var(--muted)", github: "var(--orange)", other: "var(--muted)" };
    return (
      '<div class="bk-compose">' +
        '<div class="bk-compose-head"><span class="eyebrow" style="font-size:10px">事件构成</span><span class="card-sub">最近 ' + total + ' 条</span></div>' +
        '<div class="bk-compose-track">' + order.map(function (c) {
          return '<span style="width:' + ((counts[c] / total) * 100).toFixed(2) + '%;background:' + toneVar[c] + '"></span>';
        }).join("") + "</div>" +
        '<div class="bk-compose-legend">' + order.map(function (c) {
          return '<span class="legend-item"><span class="legend-dot" style="background:' + toneVar[c] + '"></span>' + CATEGORY_LABELS[c] + " <b>" + counts[c] + "</b></span>";
        }).join("") + "</div>" +
      "</div>"
    );
  }

  function kpi(label, value, unit, cls) {
    return '<dl class="kpi ' + (cls || "") + '"><dd>' + Fmt.fullNumber(value) + (unit ? "<small>" + esc(unit) + "</small>" : "") + "</dd><dt>" + label + "</dt></dl>";
  }

  function memberRow(m) {
    var sub = m.current
      ? '<span>' + esc(m.projectName) + "</span>" + (m.branch ? '<span class="sep">·</span><span>' + esc(m.branch) + "</span>" : "") + (m.dirty ? '<span class="sep">·</span><span title="有未提交改动">有改动</span>' : "")
      : '<span>暂无活跃工作区</span>';
    return (
      '<button class="mrow" type="button" data-action="open-member" data-id="' + esc(m.id) + '">' +
      avatar(m.name) +
      '<span class="mrow-main"><span class="mrow-name">' + esc(m.name) + '<span class="at">@' + esc(m.handle) + "</span></span>" +
      '<span class="mrow-sub">' + sub + "</span></span>" +
      '<span class="mrow-right"><span class="state-badge"><span class="status-dot ' + dotClassForStatus(m) + '"></span>' + statusText(m) + "</span>" +
      '<span class="mrow-time">' + esc(m.ago) + "</span></span></button>"
    );
  }

  function mountOverviewCharts(state, now) {
    var activity = state.activity || [];
    var hourModel = D.activityByHour(activity, 24, now);
    var wrap = document.getElementById("sparkWrap");
    if (wrap) {
      var spark = Charts.renderSpark(hourModel);
      if (spark) wrap.appendChild(spark);
      if (hourModel.peak === 0) {
        var empty = document.createElement("div");
        empty.className = "spark-empty";
        empty.textContent = "过去 24 小时暂无活动";
        wrap.appendChild(empty);
      }
    }
    var sky = document.getElementById("skylineWrap");
    if (sky) {
      var model = ui.skylineMode === "24h" ? hourModel : D.activityByDay(activity, 14, now);
      Charts.renderSkyline(sky, model, { mode: ui.skylineMode });
    }
  }

  function animateHeroNumber(target) {
    var el = document.getElementById("heroNumber");
    if (!el) return;
    var reduce = window.matchMedia && window.matchMedia("(prefers-reduced-motion: reduce)").matches;
    var from = animateHeroNumber._last;
    animateHeroNumber._last = target;
    if (reduce || from === null || from === undefined || from === target) {
      el.textContent = Fmt.fullNumber(target);
      return;
    }
    var start = performance.now();
    var dur = 320;
    function tick(ts) {
      var t = Math.min(1, (ts - start) / dur);
      var eased = 1 - Math.pow(1 - t, 3);
      el.textContent = Fmt.fullNumber(Math.round(from + (target - from) * eased));
      if (t < 1) requestAnimationFrame(tick);
    }
    el.textContent = Fmt.fullNumber(from);
    requestAnimationFrame(tick);
  }

  /* ------------------------------------------------------------------ */
  /* Members                                                             */
  /* ------------------------------------------------------------------ */

  function renderMembers(root) {
    var state = store.getState();
    if (!state) { root.innerHTML = ""; return; }
    var now = new Date();
    var views = (state.members || []).map(function (m) { return D.memberView(m, now); });
    var order = { working: 0, idle: 1, unknown: 2, stopped: 3, offline: 4 };
    views.sort(function (a, b) { return order[a.status] - order[b.status] || a.name.localeCompare(b.name); });
    if (!views.length) {
      root.innerHTML = '<div class="card"><div class="empty"><strong>还没有团队成员</strong>成员通过 MyPulse CLI 完成登录并启动 Agent 后，会出现在这里。</div></div>';
      return;
    }
    var selected = views.filter(function (v) { return v.id === ui.memberId; })[0] || views[0];
    ui.memberId = selected.id;
    var raw = (state.members || []).filter(function (m) { return (m.member || {}).id === selected.id; })[0] || {};

    var list = views.map(function (v) {
      var sub = v.current ? v.projectName + (v.branch ? " · " + v.branch : "") : "暂无活跃工作区";
      return (
        '<button class="member-item' + (v.id === selected.id ? " selected" : "") + '" type="button" data-action="select-member" data-id="' + esc(v.id) + '">' +
        avatar(v.name) +
        '<span class="member-item-main"><span class="member-item-name">' + esc(v.name) + "</span>" +
        '<span class="member-item-sub">' + esc(sub) + "</span></span>" +
        '<span class="member-item-side"><span class="state-label"><span class="status-dot ' + dotClassForStatus(v) + '"></span>' + esc(statusText(v)) + '</span><span class="mrow-time">' + esc(v.ago) + "</span></span>" +
        "</button>"
      );
    }).join("");

    var openSessions = raw.sessions ? raw.sessions.filter(function (s) { return s.status === "active" || s.status === "blocked"; }) : [];
    var closedSessions = raw.sessions ? raw.sessions.filter(function (s) { return s.status !== "active" && s.status !== "blocked"; }).slice(0, 4) : [];
    var worktrees = raw.worktrees || [];
    var devices = raw.devices || [];
    var recentActivity = D.memberActivity(selected.id, state.activity || [], 8);

    var pills = [];
    pills.push('<span class="pill ' + presencePillClass(selected.status) + '"><span class="status-dot ' + dotClassForStatus(selected) + '"></span>' + statusText(selected) + "</span>");
    pills.push('<span class="pill outline">' + selected.onlineDevices + " / " + devices.length + " 台设备在线</span>");
    if (selected.dirty) pills.push('<span class="pill amber">有未提交改动</span>');
    if (selected.github_login) pills.push('<span class="pill outline">GitHub ' + esc(selected.github_login) + "</span>");

    var wtHtml = worktrees.length
      ? worktrees.map(function (w) { return worktreeRow(w); }).join("")
      : '<div class="empty" style="padding:12px 0;text-align:left">该成员当前没有已发现的工作树。</div>';

    var openHtml = (openSessions.length ? openSessions.map(sessionBlock).join("") : "") +
      (closedSessions.length ? '<div class="detail-section-title" style="margin-top:12px;margin-bottom:4px;font-size:10px">最近结束</div>' + closedSessions.map(sessionBlock).join("") : "");
    if (!openHtml) openHtml = '<div class="empty" style="padding:12px 0;text-align:left">暂无会话记录。智能体通过 hook 上报后会显示在这里。</div>';

    var deviceHtml = devices.length
      ? devices.map(function (d) {
          // Presence comes from the server (working/idle/stopped/unknown/offline);
          // online alone never means "working".
          var presence = D.devicePresence(d, openSessions.length > 0);
          return (
            '<div class="device-row"><span class="status-dot ' + dotClassForPresence(presence) + '"></span>' +
            '<span class="device-main"><span class="device-name">' + esc(d.name) + (d.paused ? ' <span class="pill sm amber">已暂停</span>' : "") + "</span>" +
            '<span class="device-sub">' + esc(d.os + " / " + d.arch + " · Agent " + d.agent_version + " · " + Fmt.shortId(d.device_id, 8)) + "</span></span>" +
            '<span class="device-side"><span class="pill sm ' + presencePillClass(presence) + '">' + esc(Meta.presenceLabel(presence)) + "</span>" +
            (presence === "stopped" || presence === "offline" ? '<span>' + esc(ago(d.last_seen_at)) + "</span>" : "") + "</span></div>"
          );
        }).join("")
      : '<div class="empty" style="padding:12px 0;text-align:left">未上报设备。</div>';

    var activityHtml = recentActivity.length
      ? '<div class="tl-list">' + recentActivity.map(function (a) { return tlRow(a, { showMember: false }); }).join("") + "</div>"
      : '<div class="empty" style="padding:12px 0;text-align:left">该成员近期没有工作事件。</div>';

    root.innerHTML =
      '<div class="split">' +
        '<div class="card list-panel"><div class="list-panel-head"><span class="list-panel-title">团队成员</span><span class="list-panel-count">' + views.length + " 人 · " + views.filter(function (v) { return v.online; }).length + " 在线</span></div>" + list + "</div>" +
        '<div class="card detail">' +
          '<div class="detail-head">' + avatar(selected.name, "lg") +
            '<div class="detail-head-main"><div class="detail-name">' + esc(selected.name) + '<span class="detail-handle">@' + esc(selected.handle) + "</span></div>" +
            '<div class="detail-sub">' + pills.join("") + "</div></div>" +
            '<div class="detail-head-actions"><button class="s-btn sm" type="button" data-action="member-activity" data-id="' + esc(selected.id) + '">' + icon("activity") + "活动记录</button></div>" +
          "</div>" +
          '<dl class="detail-meta-grid">' +
            '<div class="detail-meta"><dt>当前项目</dt><dd>' + esc(selected.projectName || "—") + "</dd></div>" +
            '<div class="detail-meta"><dt>当前分支</dt><dd>' + esc(selected.branch || "—") + "</dd></div>" +
            '<div class="detail-meta"><dt>活跃工作树</dt><dd>' + worktrees.length + "<small>" + worktrees.filter(function (w) { return w.has_uncommitted_changes; }).length + " 个有改动</small></dd></div>" +
            '<div class="detail-meta"><dt>开放会话</dt><dd>' + openSessions.length + "<small>共 " + (raw.sessions || []).length + " 个</small></dd></div>" +
          "</dl>" +
          '<div class="detail-section"><div class="detail-section-head"><span class="detail-section-title">' + icon("branch", "ico ico-sm") + '当前工作 · 工作树</span><span class="detail-section-count">' + worktrees.length + " 个</span></div>" + wtHtml + "</div>" +
          '<div class="detail-section"><div class="detail-section-head"><span class="detail-section-title">' + icon("session", "ico ico-sm") + '工作会话</span><span class="detail-section-count">' + openSessions.length + " 个进行中</span></div>" + openHtml + "</div>" +
          '<div class="detail-section"><div class="detail-section-head"><span class="detail-section-title">' + icon("terminal", "ico ico-sm") + '设备与智能体</span><span class="detail-section-count">' + devices.length + " 台</span></div>" + deviceHtml + "</div>" +
          '<div class="detail-section"><div class="detail-section-head"><span class="detail-section-title">' + icon("activity", "ico ico-sm") + '最近活动</span><span class="detail-section-count">最近 ' + recentActivity.length + " 条</span></div>" + activityHtml + "</div>" +
        "</div>" +
      "</div>";
  }

  /* ------------------------------------------------------------------ */
  /* Projects                                                            */
  /* ------------------------------------------------------------------ */

  function renderProjects(root) {
    var state = store.getState();
    if (!state) { root.innerHTML = ""; return; }
    var now = new Date();
    var projects = (state.repositories || []).map(function (r) { return D.projectView(r, state, now); });
    projects.sort(function (a, b) { return b.activity.length - a.activity.length || a.name.localeCompare(b.name); });
    if (!projects.length) {
      root.innerHTML = '<div class="card"><div class="empty"><strong>还没有共享的项目</strong>Agent 在授权目录中发现 Git 仓库后，项目会显示在这里。</div></div>';
      return;
    }
    var selected = projects.filter(function (p) { return p.id === ui.projectId; })[0] || projects[0];
    ui.projectId = selected.id;

    var list = projects.map(function (p) {
      var max = p.series.peak || 1;
      var bars = p.series.buckets.map(function (b, i) {
        var h = b.count > 0 ? Math.max(3, Math.round((b.count / max) * 18)) : 2;
        return '<span class="prow-bar' + (b.count > 0 ? " has" : "") + (i === p.series.buckets.length - 1 ? " today" : "") + '" style="height:' + h + 'px"></span>';
      }).join("");
      return (
        '<button class="project-item' + (p.id === selected.id ? " selected" : "") + '" type="button" data-action="select-project" data-id="' + esc(p.id) + '">' +
        '<div class="project-item-top">' + icon("repo", "ico ico-sm") + '<span class="project-item-name">' + esc(p.name) + '</span><span class="pill sm ' + (p.lifecycle !== "active" ? "outline" : p.visibility === "private" ? "outline" : "mint") + '">' + (p.lifecycle === "historical" ? "历史" : p.lifecycle === "orphan" ? "孤立" : p.visibility === "private" ? "私有" : "团队") + "</span></div>" +
        '<div class="project-item-meta"><span><b>' + p.members.length + "</b> 位成员</span><span><b>" + p.worktrees.length + "</b> 个工作树</span><span><b>" + p.sessions.length + "</b> 个开放会话</span></div>" +
        '<div class="project-item-bottom"><span class="prow-bars">' + bars + '</span><span class="project-item-count">' + p.activity.length + " 件活动</span></div></button>"
      );
    }).join("");

    var memberChips = selected.members.length
      ? selected.members.map(function (m) {
          return '<button class="member-chip" type="button" data-action="open-member" data-id="' + esc(m.id) + '">' + avatar(m.name, "sm") + esc(m.name) +
            (m.branches.length ? ' <span class="branch-chip" style="background:transparent;padding:0 0 0 2px">' + esc(m.branches.join(", ")) + "</span>" : "") + "</button>";
        }).join("")
      : '<span class="muted" style="font-size:11px">暂无活跃成员</span>';

    var wtHtml = selected.worktrees.length
      ? selected.worktrees.map(function (w) { return worktreeRow(w, { lead: w.member_name || w.member_id }); }).join("")
      : '<div class="empty" style="padding:12px 0;text-align:left">当前没有活跃工作树。</div>';
    var sessHtml = selected.sessions.length
      ? selected.sessions.map(sessionBlock).join("")
      : '<div class="empty" style="padding:12px 0;text-align:left">该项目暂无开放会话。</div>';
    var actHtml = selected.activity.length
      ? '<div class="tl-list">' + selected.activity.slice().sort(function (a, b) { return (b.cursor || 0) - (a.cursor || 0); }).slice(0, 8).map(function (a) { return tlRow(a); }).join("") + "</div>"
      : '<div class="empty" style="padding:12px 0;text-align:left">该项目近期没有工作事件。</div>';

    var overlapsHtml = selected.overlaps.length
      ? '<div class="overlap-banner">' + icon("alert") + "<div><b>检测到 " + selected.overlaps.length + " 处潜在重叠</b> · " +
        selected.overlaps.map(function (o) { return esc((o.reasons || []).map(function (r) { return r.label || r.kind || String(r); }).join("、")); }).join("；") +
        "。潜在重叠不等于合并冲突，请沟通确认。</div></div>"
      : "";
    var githubHtml = "";
    if (selected.repo.pull_requests && selected.repo.pull_requests.length) {
      githubHtml += '<div class="detail-section"><div class="detail-section-head"><span class="detail-section-title">' + icon("external", "ico ico-sm") + 'Pull Requests</span><span class="detail-section-count">' + selected.repo.pull_requests.length + "</span></div>" +
        selected.repo.pull_requests.map(function (pr) {
          return '<div class="wt-line" style="padding:6px 0"><span class="pill sm ' + (pr.state === "open" ? "mint" : "outline") + '">' + esc(pr.state || "PR") + "</span><span style=\"font-size:11.5px\">" + esc(pr.title || "") + '</span><span class="muted mono">#' + esc(pr.number || "") + (pr.author ? " · " + esc(pr.author) : "") + "</span></div>";
        }).join("") + "</div>";
    }
    if (selected.repo.issues && selected.repo.issues.length) {
      githubHtml += '<div class="detail-section"><div class="detail-section-head"><span class="detail-section-title">' + icon("external", "ico ico-sm") + 'Issues</span><span class="detail-section-count">' + selected.repo.issues.length + "</span></div>" +
        selected.repo.issues.map(function (issue) {
          return '<div class="wt-line" style="padding:6px 0"><span class="pill sm ' + (issue.state === "open" ? "blue" : "outline") + '">' + esc(issue.state || "issue") + "</span><span style=\"font-size:11.5px\">" + esc(issue.title || "") + '</span><span class="muted mono">#' + esc(issue.number || "") + "</span></div>";
        }).join("") + "</div>";
    }

    root.innerHTML =
      '<div class="split">' +
        '<div class="card list-panel"><div class="list-panel-head"><span class="list-panel-title">项目</span><span class="list-panel-count">' + projects.length + " 个</span></div>" + list + "</div>" +
        '<div class="card detail">' +
          '<div class="detail-head">' +
            '<div class="detail-head-main"><div class="eyebrow" style="margin-bottom:3px">项目</div><div class="detail-name">' + esc(selected.name) +
            '<span class="pill sm ' + (selected.visibility === "private" ? "outline" : "mint") + '">' + (selected.visibility === "private" ? "私有" : "团队共享") + "</span>" +
            (selected.lifecycle !== "active" ? '<span class="pill sm outline">' + (selected.lifecycle === "historical" ? "历史项目" : "孤立项目") + "</span>" : "") +
            (selected.mergedInto ? '<span class="pill sm violet" title="身份迁移去向">已迁移至 ' + esc(Fmt.shortId(selected.mergedInto, 12)) + "</span>" : "") + "</div>" +
            '<div class="detail-sub">' + (selected.repo.canonical_remote ? '<span class="mono" style="font-size:10.5px">' + esc(selected.repo.canonical_remote) + "</span>" : "<span>本地仓库 · 未关联远端</span>") + "</div></div>" +
            '<div class="detail-head-actions"><button class="s-btn sm" type="button" data-action="project-activity" data-id="' + esc(selected.id) + '">' + icon("activity") + "项目活动</button></div>" +
          "</div>" +
          (overlapsHtml ? '<div style="padding:0 18px 12px">' + overlapsHtml + "</div>" : "") +
          '<dl class="detail-meta-grid">' +
            '<div class="detail-meta"><dt>活跃成员</dt><dd>' + selected.members.length + "</dd></div>" +
            '<div class="detail-meta"><dt>工作树</dt><dd>' + selected.worktrees.length + "<small>" + selected.dirty.length + " 个有改动</small></dd></div>" +
            '<div class="detail-meta"><dt>开放会话</dt><dd>' + selected.sessions.length + "</dd></div>" +
            '<div class="detail-meta"><dt>工作事件</dt><dd>' + selected.activity.length + "<small>最近更新 " + esc(ago(selected.lastActivityAt)) + "</small></dd></div>" +
          "</dl>" +
          '<div class="detail-section"><div class="detail-section-head"><span class="detail-section-title">' + icon("members", "ico ico-sm") + '协作成员</span><span class="detail-section-count">' + selected.members.length + " 人</span></div>" +
            '<div class="member-chips">' + memberChips + "</div>" +
            '<div class="project-section-gap"></div>' +
            '<div class="detail-section-title" style="font-size:10px;margin:12px 0 4px">' + icon("branch", "ico ico-sm") + ' 工作空间与成员关系</div>' + wtHtml +
          "</div>" +
          '<div class="detail-section"><div class="detail-section-head"><span class="detail-section-title">' + icon("session", "ico ico-sm") + '开放会话</span><span class="detail-section-count">' + selected.sessions.length + " 个</span></div>" + sessHtml + "</div>" +
          '<div class="detail-section"><div class="detail-section-head"><span class="detail-section-title">' + icon("activity", "ico ico-sm") + '最近代码变化与事件</span><span class="detail-section-count">最近 ' + Math.min(8, selected.activity.length) + " 条</span></div>" + actHtml + "</div>" +
          githubHtml +
        "</div>" +
      "</div>";
  }

  /* ------------------------------------------------------------------ */
  /* Activity                                                            */
  /* ------------------------------------------------------------------ */

  var TYPE_OPTIONS = [
    ["", "全部类型"],
    ["git.", "代码 / Git"],
    ["session.", "会话"],
    ["worktree.", "工作树"],
    ["repository.", "仓库"],
    ["device.", "设备"],
  ];
  var RANGE_OPTIONS = [
    ["all", "全部时间"],
    ["1h", "1 小时内"],
    ["24h", "24 小时内"],
    ["7d", "7 天内"],
  ];

  function filterSinceMs(range) {
    if (range === "1h") return Date.now() - 3600 * 1000;
    if (range === "24h") return Date.now() - 24 * 3600 * 1000;
    if (range === "7d") return Date.now() - 7 * 24 * 3600 * 1000;
    return 0;
  }

  function dayLabel(value) {
    var d = Fmt.parseTs(value);
    if (!d) return "未知日期";
    var now = new Date();
    var today = new Date(now.getFullYear(), now.getMonth(), now.getDate()).getTime();
    var day = new Date(d.getFullYear(), d.getMonth(), d.getDate()).getTime();
    var diff = Math.round((today - day) / 86400000);
    if (diff === 0) return "今天";
    if (diff === 1) return "昨天";
    return d.toLocaleDateString("zh-CN", { month: "long", day: "numeric", weekday: "short" });
  }

  function renderActivity(root, force) {
    var state = store.getState();
    if (!state) { root.innerHTML = ""; return; }
    var f = ui.filters;
    var members = (state.members || []).map(function (m) { return m.member || {}; });
    var repos = state.repositories || [];
    var filtered = D.filterActivity(state.activity || [], {
      memberId: f.memberId,
      projectId: f.projectId,
      typePrefix: f.typePrefix,
      sinceMs: filterSinceMs(f.range),
      query: f.query,
    });
    var hasFilter = !!(f.memberId || f.projectId || f.typePrefix || f.range !== "all" || f.query);

    var memberOptions = '<option value="">全部成员</option>' + members.map(function (m) {
      return '<option value="' + esc(m.id) + '"' + (f.memberId === m.id ? " selected" : "") + ">" + esc(m.name) + "</option>";
    }).join("");
    var projectOptions = '<option value="">全部项目</option>' + repos.map(function (r) {
      return '<option value="' + esc(r.repository_id) + '"' + (f.projectId === r.repository_id ? " selected" : "") + ">" + esc(r.name) + "</option>";
    }).join("");
    var typeOptions = TYPE_OPTIONS.map(function (o) {
      return '<option value="' + esc(o[0]) + '"' + (f.typePrefix === o[0] ? " selected" : "") + ">" + esc(o[1]) + "</option>";
    }).join("");

    var groups = [];
    var current = null;
    filtered.forEach(function (a) {
      var label = dayLabel(a.occurred_at);
      if (!current || current.label !== label) { current = { label: label, items: [] }; groups.push(current); }
      current.items.push(a);
    });

    if (!ui.seenCursors) ui.seenCursors = (state.activity || []).map(function (a) { return a.cursor; });
    var seen = {};
    ui.seenCursors.forEach(function (c) { seen[c] = true; });

    var groupsHtml = groups.map(function (g) {
      var rows = g.items.map(function (a) {
        var isNew = !seen[a.cursor];
        if (isNew) ui.seenCursors.push(a.cursor);
        var meta = [a.repository_name ? '<span class="proj">' + icon("repo", "ico ico-sm") + " " + esc(a.repository_name) + "</span>" : "", '<span>' + esc(a.summary && a.summary.length > 90 ? "" : "") + "</span>"].join("");
        return (
          '<div class="act-row' + (isNew ? " is-new" : "") + '">' +
          '<span class="act-time" title="' + esc(Fmt.dateTime(a.occurred_at)) + '">' + esc(Fmt.clockTime(a.occurred_at)) + "</span>" +
          '<span class="act-rail"><span class="act-dot ' + toneClass(a) + '"></span></span>' +
          '<div class="act-body"><div class="act-top"><span class="act-member">' + esc(a.member_name || "系统") + '</span><span class="act-summary">' + esc(a.summary || Meta.eventTypeLabel(a.event_type)) + "</span></div>" +
          '<div class="act-meta"><span class="act-type">' + esc(Meta.eventTypeLabel(a.event_type)) + "</span>" + (a.repository_name ? '<span class="proj">' + esc(a.repository_name) + "</span>" : "") +
          "<span>" + esc(Meta.sourceLabel(a.source)) + "</span>" + (a.workspace_id ? "<span>工作树 " + esc(Fmt.shortId(a.workspace_id, 10)) + "</span>" : "") + "</div></div>" +
          '<span class="act-right">' + esc(ago(a.occurred_at)) + "</span></div>"
        );
      }).join("");
      return '<div class="day-group"><div class="day-head">' + esc(g.label) + '<span class="count">' + g.items.length + " 件</span></div>" + rows + "</div>";
    }).join("");

    if (!groupsHtml) {
      groupsHtml = '<div class="empty"><strong>没有符合条件的活动</strong>' + (hasFilter ? "尝试放宽筛选条件，或清除筛选查看全部事件。" : "当团队成员提交代码、切换分支或开始会话时，事件会实时显示在这里。") + "</div>";
    }

    var rangeSeg = RANGE_OPTIONS.map(function (o) {
      return '<button class="seg-btn' + (f.range === o[0] ? " active" : "") + '" type="button" data-action="activity-range" data-value="' + o[0] + '">' + esc(o[1]) + "</button>";
    }).join("");

    var newestCursor = filtered.length ? Math.max.apply(null, filtered.map(function (a) { return a.cursor || 0; })) : 0;

    root.innerHTML =
      '<div class="card filters">' +
        '<label class="field">' + icon("search") + '<input id="actSearch" type="search" placeholder="搜索成员、项目或摘要…" value="' + esc(f.query) + '" autocomplete="off" spellcheck="false" /></label>' +
        '<label class="field select"><select id="actMember" aria-label="按成员筛选">' + memberOptions + "</select></label>" +
        '<label class="field select"><select id="actProject" aria-label="按项目筛选">' + projectOptions + "</select></label>" +
        '<label class="field select"><select id="actType" aria-label="按事件类型筛选">' + typeOptions + "</select></label>" +
        '<span class="seg" role="group" aria-label="时间范围">' + rangeSeg + "</span>" +
        '<span class="filters-spacer"></span>' +
        (hasFilter ? '<button class="filter-clear" type="button" data-action="activity-clear">' + icon("x") + "清除筛选</button>" : "") +
        '<span class="filter-count">' + (hasFilter ? filtered.length + " / " + (state.activity || []).length : (state.activity || []).length) + " 条</span>" +
      "</div>" +
      '<div class="card activity-card">' +
        (ui.pendingNew > 0 ? '<button class="new-pill" type="button" data-action="activity-jump">' + icon("chevron", "ico ico-sm") + '<span id="newPillText">' + ui.pendingNew + " 条新活动</span></button>" : "") +
        groupsHtml +
        '<div style="display:flex;justify-content:center;padding:10px 0 4px">' +
          (ui.activityHistoryLoaded
            ? '<span class="card-sub">已加载最近 ' + Math.max((state.activity || []).length, filtered.length) + " 条历史记录</span>"
            : '<button class="load-more" type="button" data-action="activity-history"' + (ui.activityLoading ? " disabled" : "") + ">" + icon("refresh", "ico ico-sm") + (ui.activityLoading ? "正在加载…" : "加载更早的历史记录") + "</button>") +
        "</div>" +
      "</div>";

    ui.renderedCursor = Math.max(ui.renderedCursor, newestCursor);
  }

  function updateNewPill() {
    var pill = document.querySelector(".new-pill");
    var root = document.getElementById("view-activity");
    if (!pill) {
      if (ui.pendingNew > 0 && root) {
        var card = root.querySelector(".activity-card");
        if (card) {
          var btn = document.createElement("button");
          btn.className = "new-pill";
          btn.type = "button";
          btn.setAttribute("data-action", "activity-jump");
          btn.innerHTML = icon("chevron", "ico ico-sm") + '<span id="newPillText">' + ui.pendingNew + " 条新活动</span>";
          card.insertBefore(btn, card.firstChild);
        }
      }
      return;
    }
    var span = document.getElementById("newPillText");
    if (span) span.textContent = ui.pendingNew + " 条新活动";
  }

  function loadActivityHistory() {
    if (ui.activityLoading || ui.activityHistoryLoaded) return;
    ui.activityLoading = true;
    render();
    api.getActivity(0, 500).then(function (res) {
      var items = (res && res.items) || [];
      store.appendHistory(items);
      ui.activityHistoryLoaded = true;
    }).catch(function (err) {
      toast("历史记录加载失败", String((err && err.message) || err), true);
    }).then(function () {
      ui.activityLoading = false;
      if (view === "activity") render();
      updateChrome();
    });
  }

  /* ------------------------------------------------------------------ */
  /* Settings                                                            */
  /* ------------------------------------------------------------------ */

  function ensureDraft(force) {
    var cfg = agent && agent.config;
    if (force || !ui.settingsDraft) {
      ui.settingsDraft = {
        roots: cfg && cfg.roots ? cfg.roots.slice() : [],
        excludes: cfg && cfg.exclude ? cfg.exclude.slice() : [],
        dirty: false,
      };
    }
    return ui.settingsDraft;
  }

  function settingsSection(title, iconName, desc, body) {
    return (
      '<section class="card settings-section">' +
      '<div class="settings-section-head"><span class="settings-section-title">' + icon(iconName) + esc(title) + "</span>" + (desc ? '<span class="settings-section-desc">' + esc(desc) + "</span>" : "") + "</div>" +
      body +
      "</section>"
    );
  }

  function toggle(on, action, extra) {
    return '<button class="s-toggle' + (on ? " is-on" : "") + '" type="button" role="switch" aria-checked="' + (on ? "true" : "false") + '" data-action="' + action + '" ' + (extra || "") + "></button>";
  }

  function renderSettingsView(root) {
    if (!root) return;
    var ov = store.getState() ? D.overview(store.getState()) : null;
    var draft = ensureDraft(false);
    var cfg = (agent && agent.config) || null;
    var creds = (agent && agent.credentials) || { present: false };
    var status = agent && agent.status ? agent.status : null;
    var running = !!(agent && agent.running);
    var paused = !!(agent && agent.paused);
    var health = renderSettingsView._health;
    var tokenStored = boot && boot.server ? boot.server.has_dashboard_token : false;

    var serverResult = "";
    if (renderSettingsView._serverMsg) {
      serverResult = '<div class="s-row stack"><div class="ob-result ' + renderSettingsView._serverMsg.cls + '">' + icon(renderSettingsView._serverMsg.cls === "ok" ? "check" : "alert") + "<div>" + esc(renderSettingsView._serverMsg.text) + "</div></div></div>";
    }

    var healthText = health
      ? "服务 " + (health.service || "mypulse-server") + " v" + (health.version || "?") + " · 数据库 " + (health.database || "?") + " · " + (health.dashboard_auth_required ? "需要看板令牌" : "无需令牌") + " · 服务器时间 " + Fmt.clockTime(health.server_time)
      : "尚未检测";

    var rootsHtml = draft.roots.length
      ? draft.roots.map(function (r, i) {
          return '<div class="root-item">' + icon("folder") + "<span title=\"" + esc(r) + "\">" + esc(r) + '</span><button class="icon-btn" type="button" title="移除" data-action="remove-root" data-index="' + i + '">' + icon("x") + "</button></div>";
        }).join("")
      : '<span class="muted" style="font-size:11px">尚未添加扫描目录。</span>';
    var chipsHtml = draft.excludes.length
      ? draft.excludes.map(function (x, i) {
          return '<span class="chip">' + esc(x) + '<button type="button" title="移除" data-action="remove-exclude" data-index="' + i + '">' + icon("x") + "</button></span>";
        }).join("")
      : "";
    var privacyRows = cfg
      ? '<div class="s-row"><div class="s-label"><b>分享改动文件的相对路径</b><span>仅相对路径，绝不上传绝对路径、源码或文件内容</span></div><div class="s-control"><span class="pill ' + (cfg.share_file_paths ? "mint" : "outline") + '">' + (cfg.share_file_paths ? "开启" : "关闭") + "</span></div></div>" +
        '<div class="s-row"><div class="s-label"><b>分享会话目标</b><span>经隐私过滤清洗后的任务目标摘要</span></div><div class="s-control"><span class="pill ' + (cfg.share_objectives ? "mint" : "outline") + '">' + (cfg.share_objectives ? "开启" : "关闭") + "</span></div></div>" +
        '<div class="s-row"><div class="s-label"><b>分享会话摘要</b><span>不含提示词原文、AI 回复与终端输出</span></div><div class="s-control"><span class="pill ' + (cfg.share_summaries ? "mint" : "outline") + '">' + (cfg.share_summaries ? "开启" : "关闭") + "</span></div></div>"
      : '<div class="s-row"><div class="s-label"><b>隐私过滤</b><span>尚未读取到 MyPulse 配置</span></div></div>';

    var doctorHtml = "";
    if (ui.doctor) {
      var checks = ui.doctor.checks || [];
      if (checks.length) {
        doctorHtml = '<div class="diag-grid" style="padding:0 16px 14px">' + checks.map(function (c) {
          return '<div class="diag-item"><span class="status-dot ' + (c.ok ? "is-online" : "is-error") + '"></span><div style="min-width:0"><b>' + esc(c.name) + "</b><span title=\"" + esc(c.detail || "") + "\">" + esc(c.detail || "") + "</span></div></div>";
        }).join("") + "</div>";
      } else {
        doctorHtml = '<div style="padding:0 16px 14px"><pre class="code-block">' + esc(JSON.stringify(ui.doctor, null, 2)) + "</pre></div>";
      }
    }

    var logText = stripAnsi(ui.logs !== null ? ui.logs : (agent && agent.log_tail ? agent.log_tail : ""));
    var logLines = logText ? logText.split("\n").slice(-60).join("\n") : "暂无日志输出。";

    var runningPill = running ? (paused ? '<span class="pill amber">已暂停</span>' : '<span class="pill mint">运行中</span>') : (agent && agent.configured ? '<span class="pill red">已停止</span>' : '<span class="pill outline">未配置</span>');
    var sync = status && status.sync ? status.sync : null;
    var uptime = status && status.uptime_seconds !== undefined ? Fmt.duration(status.uptime_seconds) : "—";
    var rss = status && status.rss_kb ? (status.rss_kb / 1024).toFixed(1) + " MiB" : "—";
    var pending = status && status.pending_events !== undefined ? status.pending_events : "—";

    root.innerHTML =
      '<div class="settings-intro"><div><p style="margin-top:0">MyPulse Desktop ' + esc((boot && boot.desktop && boot.desktop.version) || "0.1.0") + " · 变更会保存到本机，令牌保存在 macOS 钥匙串</p></div>" +
        '<span class="pill ' + (conn.status === "live" ? "mint" : "outline") + '">' + (conn.status === "live" ? "服务器实时连接中" : "服务器未连接") + "</span></div>" +

      settingsSection("服务器", "globe", healthText,
        '<div class="s-row"><div class="s-label"><b>Server 地址</b><span>MyPulse Server 的 HTTP(S) 地址</span></div><div class="s-control"><input class="s-input wide mono" id="setServerUrl" type="url" value="' + esc(settings.server_url) + '" spellcheck="false" autocomplete="off" placeholder="http://127.0.0.1:8787" /></div></div>' +
        '<div class="s-row"><div class="s-label"><b>看板令牌</b><span>' + (tokenStored ? "已安全存储在钥匙串中；留空表示不修改" : "服务器未启用看板认证时可留空") + "</span></div>" +
          '<div class="s-control"><input class="s-input wide" id="setToken" type="password" value="" autocomplete="off" placeholder="' + (tokenStored ? "••••••••（不修改）" : "看板令牌（可选）") + '" /><button class="s-btn" type="button" data-action="test-server">测试连接</button><button class="s-btn primary" type="button" data-action="save-server">保存</button>' +
          (tokenStored ? '<button class="s-btn ghost" type="button" data-action="clear-token">清除令牌</button>' : "") + "</div></div>" +
        serverResult) +

      settingsSection("身份与设备", "lock", creds.present ? "复用 MyPulse CLI 的身份与设备注册" : "尚未在 CLI 中完成登录",
        creds.present
          ? '<div class="s-row"><div class="s-label"><b>成员</b><span>' + esc(creds.member ? creds.member.name + " · @" + creds.member.handle : "—") + "</span></div><div class=\"s-control\"><span class=\"pill mint\">" + "已认证</span></div></div>" +
            '<div class="s-row"><div class="s-label"><b>设备名称</b><span>桌面端重启与登录复用同一 device_id，不会创建重复设备</span></div><div class="s-control"><span class="s-value">' + esc((cfg && cfg.device_name) || "—") + "</span></div></div>" +
            '<div class="s-row"><div class="s-label"><b>设备 ID</b><span>本机在服务端的唯一标识</span></div><div class="s-control"><span class="s-value mono" title="' + esc(creds.device_id) + '">' + esc(creds.device_id || "—") + "</span></div></div>" +
            '<div class="s-row"><div class="s-label"><b>本地数据目录</b><span>配置、SQLite 发件箱与日志</span></div><div class="s-control"><span class="s-value mono" title="' + esc(agent && agent.home) + '">' + esc(agent && agent.home) + "</span></div></div>"
          : '<div class="s-row"><div class="s-label"><b>需要初始化 MyPulse CLI</b><span>在终端运行 <span class="mono">mypulse init</span> 与 <span class="mono">mypulse login --server ' + esc(settings.server_url) + "</span>，完成后点击刷新。</span></div><div class=\"s-control\"><button class=\"s-btn\" type=\"button\" data-action=\"refresh-agent\">" + icon("refresh") + "重新检测</button></div></div>") +

      settingsSection("项目扫描", "folder", "仅扫描明确授权的目录，默认不扫描整个 HOME",
        '<div class="s-row stack"><div class="s-label"><b>允许扫描的目录</b><span>MyPulse 只在这些目录下发现 Git 仓库与工作树</span></div>' +
          '<div class="root-list">' + rootsHtml + "</div>" +
          '<div class="s-row-inline"><button class="s-btn sm" type="button" data-action="add-root">' + icon("plus") + '添加目录…</button><span class="muted" style="font-size:10.5px">支持 `~/` 开头的路径</span></div></div>' +
        '<div class="s-row stack"><div class="s-label"><b>忽略的目录</b><span>发现仓库与监听文件变化时跳过的目录名或相对路径</span></div>' +
          '<div class="chip-input" id="excludeBox">' + chipsHtml + '<input id="excludeInput" type="text" placeholder="输入后回车，例如 dist" autocomplete="off" spellcheck="false" /></div></div>' +
        '<div class="settings-savebar"><span class="status-text">' + (draft.dirty ? "有未保存的修改" : cfg ? "与本地配置一致" : "等待 MyPulse 配置") + '</span><button class="s-btn" type="button" data-action="reset-discovery">还原</button><button class="s-btn primary" type="button" data-action="save-discovery"' + (!cfg || !draft.dirty ? " disabled" : "") + ">保存并应用</button></div>") +

      settingsSection("工作活动采集", "pulse", agent && agent.configured ? "由独立后台 Agent 进程执行" : "Agent 未配置",
        '<div class="s-row"><div class="s-label"><b>采集状态</b><span>' + (running ? (paused ? "采集与同步已暂停，恢复后会自动补发快照" : "正在监听已授权目录并同步工作事件") : "Agent 未运行，暂不采集新的工作事件") + "</span></div>" +
          '<div class="s-control">' + runningPill + '<button class="s-btn sm" type="button" data-action="' + (running && !paused ? "agent-pause" : "agent-resume") + '"' + (!running ? " disabled" : "") + ">" + (paused ? "恢复采集" : "暂停采集") + "</button></div></div>" +
        privacyRows +
        '<div class="settings-note">' + icon("lock") + "<div>隐私过滤在本地 Agent 中统一执行：上传前会移除绝对路径、令牌与敏感文本；不采集按键、终端输出或 AI 对话内容。</div></div>") +

      settingsSection("启动与后台运行", "terminal", "关闭窗口不会停止采集",
        '<div class="s-row"><div class="s-label"><b>Agent 开机自启</b><span>通过 launchd 登录项启动 mypulse-daemon（dev.mypulse.daemon）</span></div><div class="s-control"><span class="pill ' + (agent && agent.service_installed ? "mint" : "outline") + '" style="margin-right:4px">' + (agent && agent.service_installed ? "已安装" : "未安装") + "</span>" + toggle(!!(agent && agent.service_installed), "toggle-agent-autostart") + "</div></div>" +
        '<div class="s-row"><div class="s-label"><b>桌面客户端开机自启</b><span>登录时打开 MyPulse 菜单栏应用（dev.mypulse.desktop）</span></div><div class="s-control">' + toggle(desktopAutostart, "toggle-desktop-autostart") + "</div></div>" +
        '<div class="s-row"><div class="s-label"><b>关闭窗口时</b><span>隐藏到菜单栏继续运行；退出应用不会影响独立的 Agent 进程</span></div><div class="s-control"><span class="pill outline">保留在菜单栏</span></div></div>' +
        (agent && agent.daemon_binary ? '<div class="s-row"><div class="s-label"><b>Agent 可执行文件</b><span>由独立进程运行，不在 Tauri 中重复实现</span></div><div class="s-control"><span class="s-value mono" title="' + esc(agent.daemon_binary) + '">' + esc(agent.daemon_binary) + "</span></div></div>" : "")) +

      settingsSection("通知", "bell", "仅用于异常与必要的协作提醒",
        '<div class="s-row"><div class="s-label"><b>允许系统通知</b><span>连接中断、Agent 异常以及状态恢复提醒；不会为每次文件改动发送通知</span></div><div class="s-control">' + toggle(!!settings.notifications, "toggle-notifications") + "</div></div>" +
        '<div class="s-row"><div class="s-label"><b>测试通知</b><span>验证 macOS 通知权限与显示效果</span></div><div class="s-control"><button class="s-btn sm" type="button" data-action="test-notification">' + icon("bell") + "发送测试通知</button></div></div>") +

      settingsSection("外观与辅助功能", "settings", "原生窗口材质 + 统一设计变量",
        '<div class="s-row"><div class="s-label"><b>主题</b><span>跟随系统时会实时响应 macOS 浅色 / 深色模式切换</span></div><div class="s-control"><span class="seg">' +
          [["system", "跟随系统"], ["light", "浅色"], ["dark", "深色"]].map(function (o) {
            return '<button class="seg-btn' + (settings.theme === o[0] ? " active" : "") + '" type="button" data-action="set-theme" data-value="' + o[0] + '">' + o[1] + "</button>";
          }).join("") + "</span></div></div>" +
        '<div class="s-row"><div class="s-label"><b>窗口材质</b><span>原生模式使用 NSVisualEffectView（HUD）透出桌面壁纸；不透明模式用于排查兼容性或手动降级</span></div><div class="s-control"><span class="seg">' +
          [["native", "原生玻璃"], ["solid", "不透明"]].map(function (o) {
            return '<button class="seg-btn' + (settings.material === o[0] ? " active" : "") + '" type="button" data-action="set-material" data-value="' + o[0] + '">' + o[1] + "</button>";
          }).join("") + "</span></div></div>" +
        '<div class="s-row"><div class="s-label"><b>玻璃不透明度</b><span>叠加在原生材质上的色调强度；降低后壁纸透出更多，文字对比度随之变化</span></div><div class="s-control"><input class="s-range" id="opacityRange" type="range" min="15" max="75" step="1" value="' + Math.round((settings.glass_opacity || 0.38) * 100) + '" aria-label="玻璃不透明度" /><span class="s-value mono" id="opacityValue" style="width:34px;text-align:right">' + Math.round((settings.glass_opacity || 0.38) * 100) + "%</span></div></div>" +
        '<div class="s-row"><div class="s-label"><b>系统辅助功能</b><span>自动遵循“降低透明度”和“减少动态效果”；降低透明度开启时会回退为不透明材质</span></div><div class="s-control"><span class="pill outline">自动检测</span></div></div>') +

      settingsSection("Agent 状态", "terminal", "via Unix socket IPC",
        '<div class="s-row"><div class="s-label"><b>运行状态</b><span>' + (running ? "PID " + (status.pid || "—") + " · 版本 " + esc(status.version || "—") + " · 运行 " + esc(uptime) : "Agent 当前未运行") + "</span></div><div class=\"s-control\">" + runningPill +
          (running ? '<button class="s-btn sm" type="button" data-action="agent-restart">重启</button><button class="s-btn sm danger" type="button" data-action="agent-stop">停止</button>' : '<button class="s-btn sm primary" type="button" data-action="agent-start">启动 Agent</button>') + "</div></div>" +
        '<div class="s-row"><div class="s-label"><b>资源与同步</b><span>内存 ' + esc(rss) + " · 已发现仓库 " + (status && status.repositories !== undefined ? status.repositories : "—") + " · 工作树 " + (status && status.worktrees !== undefined ? status.worktrees : "—") + " · 开放会话 " + (status && status.open_sessions !== undefined ? status.open_sessions : "—") + "</span></div><div class=\"s-control\"><span class=\"pill " + (pending > 0 ? "amber" : "outline") + '">待上传 ' + esc(String(pending)) + "</span>" + (sync ? '<span class="pill outline">' + esc(sync.state || "—") + "</span>" : "") + "</div></div>" +
        (agent && agent.configured && !running && agent.daemon_binary ? '<div class="settings-note">' + icon("alert") + "<div>Agent 尚未运行。点击“启动 Agent”后将由独立进程在后台采集，桌面端只通过 Unix Socket 读取状态。</div></div>" : "") +
        doctorHtml +
        '<div class="s-row stack"><div class="s-label"><b>日志与诊断</b><span>' + esc((agent && agent.log_path) || "—") + '</span></div><div class="s-row-inline"><button class="s-btn sm" type="button" data-action="run-doctor">运行诊断</button><button class="s-btn sm" type="button" data-action="refresh-logs">刷新日志</button></div><pre class="code-block" id="agentLogs">' + esc(logLines) + "</pre></div>");

    if (renderSettingsView._serverMsg && renderSettingsView._serverMsg.cls === "ok") {
      // Message is rendered inline; no timed cleanup needed beyond next render.
    }
  }

  /* ------------------------------------------------------------------ */
  /* Onboarding & auth gate                                             */
  /* ------------------------------------------------------------------ */

  function openOnboarding() {
    var cfg = (agent && agent.config) || null;
    ui.onboarding = {
      step: 1,
      url: settings.server_url || "http://127.0.0.1:8787",
      token: "",
      busy: false,
      error: null,
      probe: null,
      roots: cfg && cfg.roots ? cfg.roots.slice() : [],
      excludes: cfg && cfg.exclude ? cfg.exclude.slice() : [],
      agentError: null,
    };
    document.getElementById("onboarding").hidden = false;
    renderOnboarding();
  }

  function renderOnboarding() {
    var o = ui.onboarding;
    var host = document.getElementById("onboarding");
    if (!o || host.hidden) return;
    var steps = [1, 2, 3, 4];
    var dots = steps.map(function (s) {
      return '<span class="ob-dot' + (s === o.step ? " is-active" : s < o.step ? " is-done" : "") + '"></span>';
    }).join("");
    var body = "";
    var actions = "";
    var configured = !!(agent && agent.configured);

    if (o.step === 1) {
      var h = settings.theme; // no-op to keep closure use explicit
      body =
        '<div class="ob-body">' +
          '<div class="ob-field"><label for="obUrl">服务器地址</label><input class="s-input mono" id="obUrl" type="url" value="' + esc(o.url) + '" placeholder="http://127.0.0.1:8787" spellcheck="false" autocomplete="off" /></div>' +
          '<div class="ob-field"><label for="obToken">看板令牌（可选）</label><input class="s-input" id="obToken" type="password" value="' + esc(o.token) + '" placeholder="服务器未启用看板认证时可留空" autocomplete="off" /></div>' +
          '<p class="ob-hint">地址与令牌只保存在本机；令牌写入 macOS 钥匙串，之后所有请求由桌面端的 Rust 层代理。</p>' +
          (o.error ? '<div class="ob-result err">' + icon("alert") + "<div>" + esc(o.error) + "</div></div>" : "") +
          (o.probe && o.probe.ok ? '<div class="ob-result ok">' + icon("check") + "<div>已连接 " + esc(o.probe.url) + " · " + esc((o.probe.health && o.probe.health.service) || "mypulse-server") + " v" + esc((o.probe.health && o.probe.health.version) || "?") + " · 发现 " + o.probe.members + " 位成员、" + o.probe.repositories + " 个项目</div></div>" : "") +
        "</div>";
      actions = '<span class="spacer"></span><button class="s-btn primary" type="button" data-action="ob-test"' + (o.busy ? " disabled" : "") + ">" + (o.busy ? "正在连接…" : "测试并继续") + icon("chevron") + "</button>";
    } else if (o.step === 2) {
      var rootsHtml = o.roots.length
        ? o.roots.map(function (r, i) {
            return '<div class="root-item">' + icon("folder") + "<span>" + esc(r) + '</span><button class="icon-btn" type="button" data-action="ob-remove-root" data-index="' + i + '">' + icon("x") + "</button></div>";
          }).join("")
        : '<div class="ob-result err">' + icon("alert") + "<div>尚未添加任何扫描目录。请选择至少一个项目目录。</div></div>";
      body =
        '<div class="ob-body">' +
          (configured
            ? '<p class="ob-hint" style="font-size:11.5px">已复用现有 MyPulse 配置中的授权目录。MyPulse 只会扫描这些目录下的 Git 仓库，不会默认扫描整个用户目录。</p>'
            : '<div class="ob-result err">' + icon("alert") + "<div>尚未找到 MyPulse CLI 配置。请先在终端运行 <span class=\"mono\">mypulse init</span> 并完成登录，再回到这里继续。</div></div>") +
          '<div class="ob-field"><label>允许扫描的项目目录</label><div class="ob-root-list">' + rootsHtml + "</div></div>" +
          '<div><button class="s-btn" type="button" data-action="ob-pick-root">' + icon("plus") + "添加项目目录…</button></div>" +
          (o.error ? '<div class="ob-result err">' + icon("alert") + "<div>" + esc(o.error) + "</div></div>" : "") +
        "</div>";
      actions = '<button class="s-btn ghost" type="button" data-action="ob-back">' + "上一步" + '</button><span class="spacer"></span><button class="s-btn primary" type="button" data-action="ob-roots-next"' + (o.busy || !configured || !o.roots.length ? " disabled" : "") + ">" + (o.busy ? "保存中…" : "保存并继续") + icon("chevron") + "</button>";
    } else if (o.step === 3) {
      var running = !!(agent && agent.running);
      var paused = !!(agent && agent.paused);
      body =
        '<div class="ob-body">' +
          (configured
            ? '<div class="ob-check-list">' +
                '<div class="ob-check">' + icon(running ? "check" : "alert") + '<div class="ob-check-main"><b>' + (running ? (paused ? "Agent 已暂停" : "Agent 运行中") : "Agent 尚未运行") + "</b><span>" + (agent && agent.daemon_binary ? esc(agent.daemon_binary) : "将使用独立后台进程 mypulse-daemon") + "</span></div></div>" +
                '<div class="ob-check">' + icon("check") + '<div class="ob-check-main"><b>独立于桌面客户端</b><span>关闭窗口或退出桌面应用都不会停止工作活动采集</span></div></div>' +
              "</div>"
            : '<div class="ob-result err">' + icon("alert") + "<div>未找到 MyPulse CLI 配置，无法启动 Agent。请先在终端运行 <span class=\"mono\">mypulse init</span> 与 <span class=\"mono\">mypulse login</span>。</div></div>") +
          (o.agentError ? '<div class="ob-result err">' + icon("alert") + "<div>" + esc(o.agentError) + "</div></div>" : "") +
          '<p class="ob-hint">Agent 通过 Unix Socket 与桌面端通信；桌面端只读取状态与触发暂停 / 恢复 / 启停，不会重复实现采集逻辑。</p>' +
        "</div>";
      actions = '<button class="s-btn ghost" type="button" data-action="ob-back">上一步</button><span class="spacer"></span>' +
        (configured && !running ? '<button class="s-btn" type="button" data-action="ob-start-agent"' + (o.busy ? " disabled" : "") + ">" + (o.busy ? "启动中…" : "启动 Agent") + "</button>" : "") +
        '<button class="s-btn primary" type="button" data-action="ob-agent-next"' + (!configured || o.busy ? " disabled" : "") + ">" + (running ? "继续" : "稍后启动，继续") + icon("chevron") + "</button>";
    } else {
      var probe = o.probe || {};
      var member = probe.me && probe.me.member ? probe.me.member : null;
      body =
        '<div class="ob-body">' +
          '<div class="ob-check-list">' +
            '<div class="ob-check">' + icon("globe") + '<div class="ob-check-main"><b>服务器</b><span>' + esc(o.url) + (probe.health ? " · v" + esc(probe.health.version || "?") : "") + "</span></div></div>" +
            '<div class="ob-check">' + icon("members") + '<div class="ob-check-main"><b>团队</b><span>' + probe.members + " 位成员 · " + probe.repositories + " 个项目" + (member ? " · 当前身份 " + esc(member.name) : "") + "</span></div></div>" +
            '<div class="ob-check">' + icon("folder") + '<div class="ob-check-main"><b>扫描目录</b><span>' + esc(o.roots.join(" · ") || "—") + "</span></div></div>" +
            '<div class="ob-check">' + icon("terminal") + '<div class="ob-check-main"><b>本地 Agent</b><span>' + (agent && agent.running ? "运行中 · 后台采集" : "尚未运行，可稍后在设置中启动") + "</span></div></div>" +
          "</div>" +
          (o.error ? '<div class="ob-result err">' + icon("alert") + "<div>" + esc(o.error) + "</div></div>" : "") +
        "</div>";
      actions = '<button class="s-btn ghost" type="button" data-action="ob-back">上一步</button><span class="spacer"></span><button class="s-btn primary" type="button" data-action="ob-finish"' + (o.busy ? " disabled" : "") + ">" + (o.busy ? "正在进入…" : "进入 MyPulse") + icon("chevron") + "</button>";
    }

    host.innerHTML =
      '<div class="ob-panel" role="dialog" aria-modal="true" aria-label="MyPulse 初始设置">' +
        '<div class="ob-top"><span class="ob-brand"><span class="brand-mark"><svg viewBox="0 0 24 24"><path d="M2 13h4.2l2.6-6.6 5.4 13 2.6-6.4H22" style="fill:none;stroke:currentColor;stroke-width:2.1;stroke-linecap:round;stroke-linejoin:round"/></svg></span>MyPulse 初始设置</span><span class="ob-dots">' + dots + "</span></div>" +
        '<div class="ob-content"><h2 class="ob-title">' + ["连接 MyPulse Server", "选择要扫描的项目目录", "启动本地 Agent", "准备就绪"][o.step - 1] + '</h2><p class="ob-sub">' + [
          "填写你的团队服务器地址。若服务器启用了看板认证，请同时提供看板令牌。",
          "MyPulse 通过本地 Agent 观测 Git 仓库与工作树，只有你授权的目录会被扫描。",
          "Agent 作为独立后台进程运行。桌面端关闭或崩溃时，它仍会继续采集并上报。",
          "确认以下配置无误后即可进入团队实时工作台，之后可随时在设置中修改。",
        ][o.step - 1] + "</p>" + body + "</div>" +
        '<div class="ob-actions">' + actions + "</div>" +
      "</div>";
  }

  function showAuthGate() {
    var gate = document.getElementById("authGate");
    if (!gate.hidden) return;
    gate.hidden = false;
    gate.innerHTML =
      '<div class="ob-panel" role="dialog" aria-modal="true" aria-label="需要看板令牌">' +
        '<div class="ob-top"><span class="ob-brand">查看团队数据需要认证</span></div>' +
        '<div class="ob-content"><h2 class="ob-title">输入看板令牌</h2><p class="ob-sub">此 MyPulse Server 启用了看板认证。令牌只保存在本机钥匙串中，由桌面端 Rust 层附加到请求。</p>' +
          '<div class="ob-body"><div class="ob-field"><label for="authToken">看板令牌</label><input class="s-input" id="authToken" type="password" autocomplete="off" placeholder="MYPULSE_DASHBOARD_TOKEN" /></div>' +
          (ui.auth.message ? '<div class="ob-result err">' + icon("alert") + "<div>" + esc(ui.auth.message) + "</div></div>" : "") +
          "</div></div>" +
        '<div class="ob-actions"><span class="spacer"></span><button class="s-btn" type="button" data-action="auth-retry">重试连接</button><button class="s-btn primary" type="button" data-action="auth-save"' + (ui.auth.busy ? " disabled" : "") + ">解锁并继续</button></div>" +
      "</div>";
    var input = document.getElementById("authToken");
    if (input) input.focus();
  }

  function hideAuthGate() {
    var gate = document.getElementById("authGate");
    if (gate && !gate.hidden) { gate.hidden = true; gate.innerHTML = ""; }
    ui.auth.message = "";
  }

  /* ------------------------------------------------------------------ */
  /* View registry                                                       */
  /* ------------------------------------------------------------------ */

  var views = {
    overview: {
      title: "总览",
      subtitle: function (state, ov) { return ov ? "团队实时工作状态 · " + ov.totalMembers + " 位成员 · " + ov.totalProjects + " 个项目" : "团队实时工作状态"; },
      render: renderOverview,
    },
    members: {
      title: "成员",
      subtitle: function (state, ov) { return ov ? ov.totalMembers + " 位成员 · " + ov.onlineMembers + " 位在线 · " + ov.activeMembers + " 位正在工作" : ""; },
      render: renderMembers,
    },
    projects: {
      title: "项目",
      subtitle: function (state, ov) { return ov ? ov.totalProjects + " 个项目 · " + ov.activeProjects + " 个活跃 · " + ov.activeWorkspaces + " 个工作空间" : ""; },
      render: renderProjects,
    },
    activity: {
      title: "活动",
      subtitle: function (state) { return state ? (state.activity || []).length + " 条工作事件 · 实时追加" : ""; },
      render: renderActivity,
    },
    settings: {
      title: "设置",
      subtitle: function () { return "服务器、扫描目录、外观与本地 Agent"; },
      render: renderSettingsView,
    },
  };

  function navigate(next, opts) {
    if (!views[next]) return;
    if (view !== next) scrollPositions[view] = content.scrollTop;
    view = next;
    appEl.setAttribute("data-view", view);
    Array.prototype.forEach.call(document.querySelectorAll(".nav-item"), function (btn) {
      btn.classList.toggle("active", btn.getAttribute("data-nav") === view);
    });
    Array.prototype.forEach.call(document.querySelectorAll(".view"), function (section) {
      section.hidden = section.getAttribute("data-view") !== view;
    });
    if (view === "settings") ensureDraft(false);
    if (view === "activity") { ui.pendingNew = 0; }
    // Stop beams rAF + release DOM when the flow graph is off-screen;
    // mountFlow() re-creates it cheaply on return to overview.
    if (view !== "overview" && flow) destroyFlow();
    updateChrome();
    render();
    content.scrollTop = (opts && opts.keepScroll) ? content.scrollTop : (scrollPositions[view] || 0);
    if (view === "activity" && !ui.activityHistoryLoaded && !ui.activityLoading && !(opts && opts.noHistory)) {
      // The dashboard snapshot already carries recent activity; history is opt-in
      // from the "load older" button to avoid a redundant request on every visit.
    }
  }

  function render(force) {
    var root = document.getElementById("view-" + view);
    if (!root) return;
    if (view === "settings" && !force && render._skipSettings) { render._skipSettings = false; return; }
    try {
      views[view].render(root, force);
    } catch (err) {
      var msg = String((err && err.message) || err);
      root.innerHTML = '<div class="card"><div class="empty"><strong>渲染此视图时出错</strong>' + esc(msg) + "</div></div>";
      if (!render._reportedError || render._reportedError !== msg) {
        render._reportedError = msg;
        invoke("report_client", { message: "render error (" + view + "): " + msg }).catch(function () {});
      }
    }
  }

  function scheduleRender() {
    if (scheduleRender._queued) return;
    scheduleRender._queued = true;
    requestAnimationFrame(function () {
      scheduleRender._queued = false;
      render();
    });
  }

  /* ------------------------------------------------------------------ */
  /* Theme & material                                                    */
  /* ------------------------------------------------------------------ */

  function resolveTheme() {
    if (settings.theme === "light" || settings.theme === "dark") return settings.theme;
    return window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light";
  }

  function applyTheme() {
    document.documentElement.setAttribute("data-theme", resolveTheme());
  }

  function applyMaterial() {
    var root = document.documentElement.style;
    root.setProperty("--glass-alpha", String(settings.glass_opacity));
    var native = settings.material !== "solid";
    document.documentElement.setAttribute("data-material", native ? "native" : "solid");
  }

  function applyMaterials() {
    applyTheme();
    applyMaterial();
    var native = settings.material !== "solid";
    invoke("apply_material", { native: native }).catch(function () {});
  }

  function savePreference(patch) {
    return invoke("save_preferences", patch).then(function (next) {
      if (next) settings = next;
      applyMaterials();
      updateChrome();
      if (view === "settings") renderSettingsView(document.getElementById("view-settings"));
    }).catch(function (err) {
      toast("保存设置失败", String((err && err.message) || err), true);
    });
  }

  /* ------------------------------------------------------------------ */
  /* Event handlers                                                      */
  /* ------------------------------------------------------------------ */

  function onDocumentClick(ev) {
    var navBtn = ev.target.closest ? ev.target.closest("[data-nav]") : null;
    if (navBtn) {
      navigate(navBtn.getAttribute("data-nav"));
      return;
    }
    var target = ev.target.closest ? ev.target.closest("[data-action]") : null;
    if (!target) return;
    var action = target.getAttribute("data-action");
    var value = target.getAttribute("data-value");
    var id = target.getAttribute("data-id");

    switch (action) {
      case "open-member":
        ui.memberId = id;
        navigate("members");
        break;
      case "member-activity":
        ui.filters = { memberId: id, projectId: "", typePrefix: "", range: "all", query: "" };
        navigate("activity");
        break;
      case "project-activity":
        ui.filters = { memberId: "", projectId: id, typePrefix: "", range: "all", query: "" };
        navigate("activity");
        break;
      case "select-member":
        ui.memberId = id;
        withFocus(function () { render(); });
        break;
      case "select-project":
        ui.projectId = id;
        withFocus(function () { render(); });
        break;
      case "skyline-mode":
        ui.skylineMode = value;
        render();
        break;
      case "activity-range":
        ui.filters.range = value;
        ui.pendingNew = 0;
        withFocus(function () { render(); });
        break;
      case "activity-clear":
        ui.filters = { memberId: "", projectId: "", typePrefix: "", range: "all", query: "" };
        ui.pendingNew = 0;
        render();
        break;
      case "activity-jump":
        content.scrollTop = 0;
        ui.pendingNew = 0;
        render();
        break;
      case "activity-history":
        loadActivityHistory();
        break;
      case "auth-save":
        saveAuthToken();
        break;
      case "auth-retry":
        hideAuthGate();
        refreshState();
        invoke("stream_start").catch(function () {});
        break;
      case "ob-test":
        onboardingTest();
        break;
      case "ob-back":
        if (ui.onboarding) { ui.onboarding.step = Math.max(1, ui.onboarding.step - 1); ui.onboarding.error = null; renderOnboarding(); }
        break;
      case "ob-pick-root":
        invoke("agent_pick_directory").then(function (path) {
          if (path && ui.onboarding && ui.onboarding.roots.indexOf(path) < 0) {
            ui.onboarding.roots.push(path);
            renderOnboarding();
          }
        }).catch(function (err) { toast("无法打开目录选择器", String((err && err.message) || err), true); });
        break;
      case "ob-remove-root":
        if (ui.onboarding) {
          ui.onboarding.roots.splice(Number(target.getAttribute("data-index")), 1);
          renderOnboarding();
        }
        break;
      case "ob-roots-next":
        onboardingSaveRoots();
        break;
      case "ob-start-agent":
        onboardingStartAgent();
        break;
      case "ob-agent-next":
        if (ui.onboarding) { ui.onboarding.step = 4; ui.onboarding.error = null; renderOnboarding(); }
        break;
      case "ob-finish":
        onboardingFinish();
        break;

      // Settings
      case "test-server":
        testServerSettings();
        break;
      case "save-server":
        saveServerSettings(target);
        break;
      case "clear-token":
        invoke("save_server", { url: settings.server_url, token: null, clearToken: true }).then(function () {
          return invoke("bootstrap");
        }).then(function (next) {
          if (next) { boot = next; settings = next.settings; }
          renderSettingsView._serverMsg = { cls: "ok", text: "已清除本机保存的看板令牌。" };
          renderSettingsView(document.getElementById("view-settings"));
          toast("看板令牌已清除");
        }).catch(function (err) { toast("清除令牌失败", String((err && err.message) || err), true); });
        break;
      case "add-root":
        invoke("agent_pick_directory").then(function (path) {
          if (path) {
            var draft = ensureDraft(false);
            if (draft.roots.indexOf(path) < 0) { draft.roots.push(path); draft.dirty = true; renderSettingsView(document.getElementById("view-settings")); }
          }
        }).catch(function (err) { toast("无法打开目录选择器", String((err && err.message) || err), true); });
        break;
      case "remove-root":
        ensureDraft(false).roots.splice(Number(target.getAttribute("data-index")), 1);
        ensureDraft(false).dirty = true;
        renderSettingsView(document.getElementById("view-settings"));
        break;
      case "remove-exclude":
        ensureDraft(false).excludes.splice(Number(target.getAttribute("data-index")), 1);
        ensureDraft(false).dirty = true;
        renderSettingsView(document.getElementById("view-settings"));
        break;
      case "reset-discovery":
        ensureDraft(true);
        renderSettingsView(document.getElementById("view-settings"));
        break;
      case "save-discovery":
        saveDiscoverySettings(target);
        break;
      case "agent-start":
      case "agent-stop":
      case "agent-restart":
      case "agent-pause":
      case "agent-resume": {
        var map = { "agent-start": "agent_start", "agent-stop": "agent_stop", "agent-restart": "agent_restart", "agent-pause": "agent_pause", "agent-resume": "agent_resume" };
        if (action === "agent-stop" || action === "agent-restart") suppressAgentNotify = true;
        target.disabled = true;
        agentAction(map[action]).then(function () {
          suppressAgentNotify = false;
          toast(action === "agent-start" ? "Agent 已启动" : action === "agent-stop" ? "Agent 已停止" : action === "agent-restart" ? "Agent 已重启" : action === "agent-pause" ? "采集已暂停" : "采集已恢复");
          if (view === "settings") renderSettingsView(document.getElementById("view-settings"));
          updateChrome();
        }).catch(function (err) {
          suppressAgentNotify = false;
          target.disabled = false;
          toast("Agent 操作失败", String((err && err.message) || err), true);
        });
        break;
      }
      case "run-doctor":
        target.disabled = true;
        agentAction("agent_doctor").then(function (result) {
          ui.doctor = result;
          renderSettingsView(document.getElementById("view-settings"));
        }).catch(function (err) {
          target.disabled = false;
          toast("诊断失败", String((err && err.message) || err), true);
        });
        break;
      case "refresh-logs":
        ui.logsLoading = true;
        invoke("agent_logs", { lines: 120 }).then(function (text) {
          ui.logs = text || "暂无日志输出。";
          ui.logsLoading = false;
          renderSettingsView(document.getElementById("view-settings"));
        }).catch(function (err) {
          ui.logsLoading = false;
          toast("读取日志失败", String((err && err.message) || err), true);
        });
        break;
      case "refresh-agent":
        refreshAgent().then(function () { if (view === "settings") renderSettingsView(document.getElementById("view-settings")); });
        break;
      case "toggle-agent-autostart": {
        var enableAgent = !(agent && agent.service_installed);
        target.disabled = true;
        invoke("agent_set_autostart", { enabled: enableAgent }).then(function () {
          toast(enableAgent ? "Agent 开机自启已开启" : "Agent 开机自启已关闭");
          return refreshAgent();
        }).then(function () {
          if (view === "settings") renderSettingsView(document.getElementById("view-settings"));
        }).catch(function (err) {
          target.disabled = false;
          toast("设置开机自启失败", String((err && err.message) || err), true);
        });
        break;
      }
      case "toggle-desktop-autostart":
        invoke("desktop_set_autostart", { enabled: !desktopAutostart }).then(function (res) {
          desktopAutostart = !!(res && res.enabled);
          toast(desktopAutostart ? "桌面客户端开机自启已开启" : "桌面客户端开机自启已关闭");
          if (view === "settings") renderSettingsView(document.getElementById("view-settings"));
        }).catch(function (err) { toast("设置开机自启失败", String((err && err.message) || err), true); });
        break;
      case "toggle-notifications":
        savePreference({ notifications: !settings.notifications }).then(function () {
          if (settings.notifications) invoke("notify", { title: "MyPulse 通知已开启", body: "连接异常、Agent 异常与恢复提醒会显示在这里。" }).catch(function () {});
        });
        break;
      case "test-notification":
        ensureNotificationPermission().then(function (state) {
          if (state !== "granted") throw new Error("系统通知权限未授予，请在系统设置 → 通知中允许 MyPulse");
          return invoke("notify", { title: "MyPulse 测试通知", body: "这是来自 MyPulse Desktop 的测试通知。" });
        }).then(function () {
          toast("已请求发送测试通知", "若未显示，请在系统设置 → 通知中允许 MyPulse。");
        }).catch(function (err) { toast("通知发送失败", String((err && err.message) || err), true); });
        break;
      case "set-theme":
        savePreference({ theme: value });
        break;
      case "set-material":
        savePreference({ material: value });
        break;
      case "refresh":
        refreshState();
        break;
      default:
        break;
    }
  }

  function saveAuthToken() {
    var input = document.getElementById("authToken");
    var token = input ? input.value.trim() : "";
    if (!token) return;
    ui.auth.busy = true;
    invoke("save_server", { url: settings.server_url, token: token, clearToken: false }).then(function () {
      ui.auth.busy = false;
      hideAuthGate();
      toast("看板令牌已保存", "正在重新连接服务器…");
      refreshState();
    }).catch(function (err) {
      ui.auth.busy = false;
      ui.auth.message = String((err && err.message) || err);
      showAuthGate();
    });
  }

  /* Onboarding actions */
  function onboardingTest() {
    var o = ui.onboarding;
    if (!o || o.busy) return;
    var urlEl = document.getElementById("obUrl");
    var tokenEl = document.getElementById("obToken");
    o.url = urlEl ? urlEl.value.trim() : o.url;
    o.token = tokenEl ? tokenEl.value.trim() : o.token;
    o.busy = true;
    o.error = null;
    renderOnboarding();
    invoke("server_probe", { url: o.url, token: o.token || null }).then(function (res) {
      o.busy = false;
      if (res && res.ok) {
        o.probe = res;
        o.url = res.url;
        o.step = 2;
        renderOnboarding();
      } else if (res && res.auth_required) {
        o.error = res.has_token ? "看板令牌无效或已过期，请检查后重试。" : "该服务器要求看板令牌，请填写 MYPULSE_DASHBOARD_TOKEN 后重试。";
        renderOnboarding();
      } else {
        o.error = (res && res.error) || "服务器返回了无法识别的响应。";
        renderOnboarding();
      }
    }).catch(function (err) {
      o.busy = false;
      o.error = String((err && err.message) || err);
      renderOnboarding();
    });
  }

  function onboardingSaveRoots() {
    var o = ui.onboarding;
    if (!o || o.busy) return;
    o.busy = true;
    o.error = null;
    renderOnboarding();
    var cfgExcludes = (agent && agent.config && agent.config.exclude) || o.excludes;
    invoke("agent_save_discovery", { roots: o.roots, exclude: cfgExcludes }).then(function () {
      return refreshAgent();
    }).then(function () {
      o.busy = false;
      o.step = 3;
      renderOnboarding();
    }).catch(function (err) {
      o.busy = false;
      o.error = String((err && err.message) || err);
      renderOnboarding();
    });
  }

  function onboardingStartAgent() {
    var o = ui.onboarding;
    if (!o || o.busy) return;
    o.busy = true;
    o.agentError = null;
    renderOnboarding();
    invoke("agent_start").then(function (snapshot) {
      o.busy = false;
      applyAgentSnapshot(snapshot);
      updateChrome();
      renderOnboarding();
    }).catch(function (err) {
      o.busy = false;
      o.agentError = String((err && err.message) || err);
      renderOnboarding();
    });
  }

  function onboardingFinish() {
    var o = ui.onboarding;
    if (!o || o.busy) return;
    o.busy = true;
    o.error = null;
    renderOnboarding();
    var token = o.token || null;
    invoke("save_server", { url: o.url, token: token, clearToken: false }).then(function () {
      return invoke("save_preferences", { onboardingComplete: true, notifications: true });
    }).then(function () {
      return invoke("bootstrap");
    }).then(function (next) {
      if (next) {
        boot = next;
        settings = next.settings;
        applyAgentSnapshot(next.agent);
        desktopAutostart = !!(next.desktop && next.desktop.autostart);
      }
      applyMaterials();
      document.getElementById("onboarding").hidden = true;
      ui.onboarding = null;
      updateChrome();
      if (!started) revealWindow();
      if (!started) startDashboard();
      else refreshState();
      toast("欢迎使用 MyPulse", "已连接 " + hostOf(settings.server_url));
    }).catch(function (err) {
      o.busy = false;
      o.error = String((err && err.message) || err);
      renderOnboarding();
    });
  }

  /* Settings actions */
  function testServerSettings() {
    var url = document.getElementById("setServerUrl");
    var token = document.getElementById("setToken");
    var msg = { cls: "", text: "正在测试连接…" };
    renderSettingsView._serverMsg = msg;
    renderSettingsView(document.getElementById("view-settings"));
    invoke("server_probe", { url: url ? url.value.trim() : settings.server_url, token: token && token.value.trim() ? token.value.trim() : null }).then(function (res) {
      if (res && res.ok) {
        renderSettingsView._serverMsg = { cls: "ok", text: "连接成功 · " + res.url + " · " + (res.health && res.health.service) + " v" + (res.health && res.health.version) + " · " + res.members + " 位成员 / " + res.repositories + " 个项目" };
        return api.getHealth().then(function (h) { renderSettingsView._health = h; }).catch(function () {});
      }
      renderSettingsView._serverMsg = { cls: "err", text: res && res.auth_required ? "服务器要求有效的看板令牌，请填写令牌后重试。" : "无法连接：" + ((res && res.error) || "未知错误") };
    }).catch(function (err) {
      renderSettingsView._serverMsg = { cls: "err", text: String((err && err.message) || err) };
    }).then(function () {
      if (view === "settings") renderSettingsView(document.getElementById("view-settings"));
    });
  }

  function saveServerSettings(button) {
    var urlEl = document.getElementById("setServerUrl");
    var tokenEl = document.getElementById("setToken");
    var url = urlEl ? urlEl.value.trim() : settings.server_url;
    var token = tokenEl ? tokenEl.value.trim() : "";
    button.disabled = true;
    invoke("save_server", { url: url, token: token || null, clearToken: false }).then(function (res) {
      return invoke("bootstrap").then(function (next) {
        if (next) {
          boot = next;
          settings = next.settings;
          applyAgentSnapshot(next.agent);
        }
        renderSettingsView._serverMsg = { cls: "ok", text: "已保存服务器地址" + (res && res.has_token ? "并更新看板令牌" : "") + "，实时连接已重新建立。" };
        toast("服务器设置已保存");
        return api.getHealth().then(function (h) { renderSettingsView._health = h; }).catch(function () {});
      });
    }).catch(function (err) {
      button.disabled = false;
      renderSettingsView._serverMsg = { cls: "err", text: String((err && err.message) || err) };
    }).then(function () {
      if (view === "settings") renderSettingsView(document.getElementById("view-settings"));
    });
  }

  function saveDiscoverySettings(button) {
    var draft = ensureDraft(false);
    button.disabled = true;
    invoke("agent_save_discovery", { roots: draft.roots, exclude: draft.excludes }).then(function (res) {
      draft.dirty = false;
      toast("扫描目录已保存", res && res.restart_required ? "正在重启 Agent 以应用新配置…" : "配置已写入本地");
      if (res && res.restart_required) {
        suppressAgentNotify = true;
        return agentAction("agent_restart").then(function () {
          suppressAgentNotify = false;
          toast("Agent 已重启");
        }).catch(function (err) {
          suppressAgentNotify = false;
          toast("Agent 重启失败", String((err && err.message) || err), true);
        });
      }
      return null;
    }).then(function () {
      return refreshAgent();
    }).then(function () {
      ui.settingsDraft = null;
      if (view === "settings") renderSettingsView(document.getElementById("view-settings"));
    }).catch(function (err) {
      button.disabled = false;
      toast("保存扫描目录失败", String((err && err.message) || err), true);
    });
  }

  function onDocumentInput(ev) {
    var t = ev.target;
    if (!t || !t.id) return;
    if (t.id === "opacityRange") {
      var v = Number(t.value) / 100;
      settings.glass_opacity = v;
      document.documentElement.style.setProperty("--glass-alpha", String(v));
      var label = document.getElementById("opacityValue");
      if (label) label.textContent = Math.round(v * 100) + "%";
      t.style.setProperty("--fill", ((v - 0.15) / 0.6) * 100 + "%");
    } else if (t.id === "obUrl" && ui.onboarding) {
      ui.onboarding.url = t.value.trim();
    } else if (t.id === "obToken" && ui.onboarding) {
      ui.onboarding.token = t.value.trim();
    }
  }

  function onDocumentChange(ev) {
    var t = ev.target;
    if (!t || !t.id) return;
    if (t.id === "opacityRange") {
      savePreference({ glassOpacity: Number(t.value) / 100 });
    } else if (t.id === "actMember") {
      ui.filters.memberId = t.value;
      ui.pendingNew = 0;
      render();
    } else if (t.id === "actProject") {
      ui.filters.projectId = t.value;
      ui.pendingNew = 0;
      render();
    } else if (t.id === "actType") {
      ui.filters.typePrefix = t.value;
      ui.pendingNew = 0;
      render();
    }
  }

  function onDocumentKeydown(ev) {
    // macOS-native shortcuts (work while typing; they never insert text).
    if ((ev.metaKey || ev.ctrlKey) && !ev.shiftKey && !ev.altKey) {
      var viewsByIndex = ["overview", "members", "projects", "activity", "settings"];
      var key = String(ev.key || "").toLowerCase();
      if (key === ",") { ev.preventDefault(); navigate("settings"); return; }
      if (key === "r") { ev.preventDefault(); refreshState(); refreshAgent(); return; }
      if (/^[1-5]$/.test(ev.key)) {
        ev.preventDefault();
        navigate(viewsByIndex[Number(ev.key) - 1]);
        return;
      }
    }
    var t = ev.target;
    if (!t) return;
    if (t.id === "excludeInput" && ev.key === "Enter") {
      ev.preventDefault();
      var value = t.value.trim().replace(/^\/+|\/+$/g, "");
      if (!value) return;
      var draft = ensureDraft(false);
      if (draft.excludes.indexOf(value) < 0) {
        draft.excludes.push(value);
        draft.dirty = true;
      }
      t.value = "";
      withFocus(function () { renderSettingsView(document.getElementById("view-settings")); });
    } else if (t.id === "authToken" && ev.key === "Enter") {
      ev.preventDefault();
      saveAuthToken();
    }
  }

  function onDocumentSearch(ev) {
    var t = ev.target;
    if (t && t.id === "actSearch") {
      ui.filters.query = t.value;
      ui.pendingNew = 0;
      withFocus(function () { render(); });
    }
  }

  /* ------------------------------------------------------------------ */
  /* Boot                                                                */
  /* ------------------------------------------------------------------ */

  function bindEvents() {
    document.addEventListener("click", onDocumentClick);
    document.addEventListener("input", function (ev) {
      if (ev.target && ev.target.id === "actSearch") onDocumentSearch(ev);
      else onDocumentInput(ev);
    });
    document.addEventListener("change", onDocumentChange);
    document.addEventListener("keydown", onDocumentKeydown);
    document.getElementById("refreshBtn").addEventListener("click", function () {
      this.classList.add("is-spinning");
      var btn = this;
      refreshState().then(function () { return refreshAgent(); }).then(function () {
        setTimeout(function () { btn.classList.remove("is-spinning"); }, 420);
      });
    });
    document.getElementById("agentCard").addEventListener("click", function () { navigate("settings"); });

    if (window.matchMedia) {
      var mq = window.matchMedia("(prefers-color-scheme: dark)");
      if (mq.addEventListener) mq.addEventListener("change", function () { if (settings.theme === "system") applyTheme(); });
      var mqReduce = window.matchMedia("(prefers-reduced-transparency: reduce)");
      if (mqReduce.addEventListener) mqReduce.addEventListener("change", applyMaterials);
    }
    window.addEventListener("resize", function () { if (started && view === "overview" && !flow) scheduleRender(); });
    window.addEventListener("focus", function () { if (started) refreshAgent(); });
    document.addEventListener("visibilitychange", function () { if (!document.hidden && started) refreshAgent(); });
  }

  function startDashboard() {
    if (started) return;
    started = true;
    if (store.getState()) render();
    refreshState();
    invoke("stream_start").catch(function () {});
    if (agentTimer) clearInterval(agentTimer);
    agentTimer = setInterval(function () {
      if (document.hidden) return;
      refreshAgent();
    }, 7000);
  }

  function revealWindow() {
    invoke("show_window").catch(function () {});
  }

  function init() {
    bindEvents();
    updateClock();
    setInterval(function () {
      updateClock();
      if (!started || document.hidden) return;
      var active = document.activeElement;
      var editing = active && /INPUT|TEXTAREA|SELECT/.test(active.tagName);
      if (!editing && view !== "settings") render();
    }, 30000);

    invoke("bootstrap").then(function (info) {
      boot = info;
      settings = info.settings;
      applyAgentSnapshot(info.agent);
      desktopAutostart = !!(info.desktop && info.desktop.autostart);
      applyMaterials();
      updateChrome();
      if (!settings.onboarding_complete) {
        openOnboarding();
        revealWindow();
        return;
      }
      if (listen) {
        listen("mypulse://stream", function (ev) { onStreamEvent(ev.payload); }).catch(function () {});
        listen("mypulse://agent-changed", function (ev) {
          var p = ev.payload || {};
          if (p.ok && p.snapshot) {
            if (p.action === "stop" || p.action === "restart") suppressAgentNotify = true;
            applyAgentSnapshot(p.snapshot);
            suppressAgentNotify = false;
          }
          if (!p.ok && p.error) toast("Agent 操作失败", p.error, true);
          updateChrome();
          if (view === "settings") renderSettingsView(document.getElementById("view-settings"));
          refreshState();
        }).catch(function () {});
        listen("mypulse://navigate", function (ev) {
          if (ev.payload && views[ev.payload]) navigate(ev.payload);
        }).catch(function () {});
        listen("mypulse://window-hidden", function () { /* keep stream alive for instant tray open */ }).catch(function () {});
      }
      navigate("overview");
      startDashboard();
      revealWindow();
      api.getHealth().then(function (h) { renderSettingsView._health = h; }).catch(function () {});
    }).catch(function (err) {
      revealWindow();
      invoke("report_client", { message: "boot error: " + String((err && err.message) || err) }).catch(function () {});
      document.getElementById("view-overview").innerHTML =
        '<div class="card"><div class="empty"><strong>无法启动 MyPulse 桌面端</strong>' + esc(String((err && err.message) || err)) + "</div></div>";
    });
  }

  init();
})();
