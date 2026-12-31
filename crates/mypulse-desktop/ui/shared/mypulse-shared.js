/*
 * MyPulse shared web + desktop client logic.
 *
 * Pure business logic shared by the embedded web dashboard
 * (crates/mypulse-server/static) and the Tauri desktop client. No DOM access,
 * no framework: formatting, event metadata, derived selectors over the
 * `/api/v1/mypulse/state` model, a small observable store and a transport
 * agnostic API facade.
 *
 * A byte-identical copy is bundled with the desktop UI under
 * `crates/mypulse-desktop/ui/shared/mypulse-shared.js` (see
 * `scripts/sync-shared-ui.sh`; `cargo test` asserts equality).
 */
(function (root, factory) {
  var api = factory();
  if (typeof module === "object" && module.exports) module.exports = api;
  root.MyPulseShared = api;
})(typeof globalThis !== "undefined" ? globalThis : this, function () {
  "use strict";

  /* ------------------------------------------------------------------ *
   * Formatting
   * ------------------------------------------------------------------ */

  function parseTs(value) {
    if (!value) return null;
    if (value instanceof Date) return isNaN(value.getTime()) ? null : value;
    var d = new Date(value);
    return isNaN(d.getTime()) ? null : d;
  }

  function relativeTime(value, now) {
    var d = parseTs(value);
    if (!d) return "未知";
    var ref = now ? parseTs(now) || new Date() : new Date();
    var sec = Math.round((ref.getTime() - d.getTime()) / 1000);
    var future = sec < 0;
    sec = Math.abs(sec);
    var text;
    if (sec < 10) text = "刚刚";
    else if (sec < 60) text = sec + " 秒前";
    else if (sec < 3600) text = Math.floor(sec / 60) + " 分钟前";
    else if (sec < 86400) text = Math.floor(sec / 3600) + " 小时前";
    else if (sec < 86400 * 30) text = Math.floor(sec / 86400) + " 天前";
    else text = d.toLocaleDateString("zh-CN", { month: "short", day: "numeric" });
    return future ? text.replace("前", "后") : text;
  }

  function clockTime(value) {
    var d = parseTs(value);
    if (!d) return "--:--";
    return d.toLocaleTimeString("zh-CN", { hour: "2-digit", minute: "2-digit", hour12: false });
  }

  function dateTime(value) {
    var d = parseTs(value);
    if (!d) return "未知";
    return d.toLocaleString("zh-CN", {
      month: "2-digit",
      day: "2-digit",
      hour: "2-digit",
      minute: "2-digit",
      hour12: false,
    });
  }

  function duration(seconds) {
    if (seconds === null || seconds === undefined || isNaN(Number(seconds))) return "—";
    var s = Math.max(0, Math.floor(Number(seconds)));
    if (s < 60) return s + "s";
    if (s < 3600) return Math.floor(s / 60) + "m";
    if (s < 86400) return Math.floor(s / 3600) + "h " + Math.floor((s % 3600) / 60) + "m";
    return Math.floor(s / 86400) + "d " + Math.floor((s % 86400) / 3600) + "h";
  }

  function compactNumber(n) {
    var v = Number(n) || 0;
    var abs = Math.abs(v);
    if (abs >= 1e9) return (v / 1e9).toFixed(abs >= 1e10 ? 0 : 1).replace(/\.0$/, "") + "B";
    if (abs >= 1e6) return (v / 1e6).toFixed(abs >= 1e7 ? 0 : 1).replace(/\.0$/, "") + "M";
    if (abs >= 1e4) return (v / 1e3).toFixed(abs >= 1e5 ? 0 : 1).replace(/\.0$/, "") + "K";
    return String(Math.round(v));
  }

  function fullNumber(n) {
    var v = Math.round(Number(n) || 0);
    return String(v).replace(/\B(?=(\d{3})+(?!\d))/g, ",");
  }

  function initials(name) {
    var parts = String(name || "").trim().split(/[\s_\-.]+/).filter(Boolean);
    if (!parts.length) return "?";
    return parts.slice(0, 2).map(function (p) { return p.charAt(0).toUpperCase(); }).join("");
  }

  function shortId(id, n) {
    var s = String(id || "");
    var len = n || 8;
    return s.length > len ? s.slice(0, len) + "…" : s;
  }

  function shortSha(sha) {
    return String(sha || "").slice(0, 7);
  }

  /* ------------------------------------------------------------------ *
   * Event + status metadata
   * ------------------------------------------------------------------ */

  var STATUS_LABELS = {
    active: "进行中",
    blocked: "受阻",
    completed: "已完成",
    finished: "已完成",
    stale: "已过期",
    abandoned: "已放弃",
    paused: "已暂停",
  };

  // Device presence (PR #9 / protocol v1 additive change). `online` is only
  // true for working/idle devices; "working" must be read from presence, never
  // inferred from online alone.
  var PRESENCE_LABELS = {
    working: "正在工作",
    idle: "空闲",
    stopped: "已停止",
    unknown: "连接异常",
    offline: "离线",
  };

  /**
   * Presence of a single device. The fallback branch only runs against a
   * pre-presence server response (no `presence` field) so old deployments keep
   * working; it is never used when the server provides the field.
   */
  function devicePresence(device, legacyMemberHasOpenSession) {
    var presence = device && device.presence;
    if (presence && PRESENCE_LABELS[presence]) return presence;
    if (!device || !device.online) return "offline";
    return legacyMemberHasOpenSession ? "working" : "idle";
  }

  function presenceLabel(presence) {
    return PRESENCE_LABELS[presence] || presence || "未知";
  }

  function presenceIsOnline(presence) {
    return presence === "working" || presence === "idle";
  }

  var SOURCE_LABELS = {
    "git-watcher": "git 监听",
    "repository-discovery": "仓库发现",
    "worktree-discovery": "工作树发现",
    "session-cli": "CLI 会话",
    "claude-code": "Claude Code",
    "codex": "Codex",
    "test-reporter": "测试上报",
    "generic-ipc": "通用 IPC",
    manual: "手动",
    "ai-summary": "AI 摘要",
    daemon: "自动",
    session: "上报",
    agent: "智能体",
    github: "GitHub",
    hook: "Hook",
    test: "测试",
    cli: "CLI",
    generic: "通用",
  };

  var EVENT_LABELS = {
    "git.commit_created": "提交代码",
    "git.branch_changed": "切换分支",
    "git.head_changed": "更新 HEAD",
    "git.workspace_changed": "文件变更",
    "git.unknown": "Git 活动",
    "repository.discovered": "发现仓库",
    "repository.removed": "移除仓库",
    "repository.migrated": "项目身份迁移",
    "device.offline": "设备离线",
    "worktree.discovered": "发现工作树",
    "worktree.removed": "移除工作树",
    "worktree.state_changed": "工作树变化",
    "session.started": "开始会话",
    "session.updated": "更新会话",
    "session.blocked": "会话受阻",
    "session.completed": "完成会话",
    "session.finished": "结束会话",
    "session.resumed": "恢复会话",
    "session.test_result": "测试结果",
    "device.heartbeat": "设备心跳",
    "device.state_snapshot": "状态同步",
  };

  var TONES = {
    git: "blue",
    worktree: "violet",
    repository: "violet",
    session: "mint",
    device: "slate",
  };

  function statusLabel(status) {
    return STATUS_LABELS[status] || status || "未知";
  }

  function sourceLabel(source) {
    return SOURCE_LABELS[source] || source || "未知";
  }

  function eventTypeLabel(type) {
    return EVENT_LABELS[type] || String(type || "").replace(/[._]/g, " ");
  }

  function eventTone(event) {
    if (!event) return "slate";
    var type = String(event.event_type || "");
    var prefix = type.split(".")[0];
    if (prefix === "session") return "mint";
    if (prefix === "git") return "blue";
    if (prefix === "worktree" || prefix === "repository") return "violet";
    if (prefix === "device") return "slate";
    if (event.source === "github") return "amber";
    return TONES[prefix] || "slate";
  }

  /* ------------------------------------------------------------------ *
   * Pure selectors over the DashboardState model
   * ------------------------------------------------------------------ */

  var OPEN_SESSION_STATUS = { active: true, blocked: true };

  function openSessions(sessions) {
    return (sessions || []).filter(function (s) { return !!OPEN_SESSION_STATUS[s.status]; });
  }

  var MEMBER_PRESENCE_PRIORITY = ["working", "idle", "unknown", "stopped", "offline"];

  function memberView(member, now) {
    var info = member.member || {};
    var devices = member.devices || [];
    var worktrees = member.worktrees || [];
    var sessions = openSessions(member.sessions);
    var presences = devices.map(function (d) {
      return devicePresence(d, sessions.length > 0);
    });
    var presence = "offline";
    for (var i = 0; i < MEMBER_PRESENCE_PRIORITY.length; i++) {
      if (presences.indexOf(MEMBER_PRESENCE_PRIORITY[i]) >= 0) {
        presence = MEMBER_PRESENCE_PRIORITY[i];
        break;
      }
    }
    var online = !!member.online;
    var current = worktrees.slice().sort(function (a, b) {
      return String(b.last_activity_at || "").localeCompare(String(a.last_activity_at || ""));
    })[0] || null;
    return {
      id: info.id || member.member_id || "",
      name: info.name || "未知成员",
      handle: info.handle || "",
      github_login: info.github_login || null,
      // Aggregate presence derived from server-reported device presences.
      // working is never inferred from `online`; `online` remains the server's
      // "at least one working/idle device" flag for counts.
      status: presence,
      presence: presence,
      working: presence === "working",
      online: online,
      onlineDevices: presences.filter(presenceIsOnline).length,
      devicePresences: presences,
      devices: devices,
      worktrees: worktrees,
      openSessions: sessions,
      sessions: member.sessions || [],
      current: current,
      projectName: current ? current.repository_name || current.repository_id : null,
      branch: current ? current.branch || (current.detached ? "detached" : "") : null,
      dirty: worktrees.some(function (w) { return w.has_uncommitted_changes; }),
      lastUpdatedAt: member.last_updated_at || null,
      lastActivityAt: current ? current.last_activity_at : null,
      ago: member.last_updated_at ? relativeTime(member.last_updated_at, now) : "",
    };
  }

  function isToday(value, now) {
    var d = parseTs(value);
    if (!d) return false;
    var ref = now ? parseTs(now) || new Date() : new Date();
    return (
      d.getFullYear() === ref.getFullYear() &&
      d.getMonth() === ref.getMonth() &&
      d.getDate() === ref.getDate()
    );
  }

  function overview(state, now) {
    var members = (state && state.members) || [];
    var worktrees = ((state && state.worktrees) || []).filter(function (w) { return w.active !== false; });
    var repositories = (state && state.repositories) || [];
    var sessions = openSessions(state && state.sessions);
    var activity = (state && state.activity) || [];
    var views = members.map(function (m) { return memberView(m, now); });
    var online = views.filter(function (v) { return v.online; });
    var active = views.filter(function (v) { return v.working; });
    var activeRepoIds = {};
    worktrees.forEach(function (w) {
      if (w.repository_id) activeRepoIds[w.repository_id] = true;
    });
    var todayEvents = activity.filter(function (a) { return isToday(a.occurred_at, now); });
    var devices = [];
    members.forEach(function (m) { devices = devices.concat(m.devices || []); });
    return {
      members: views,
      onlineMembers: online.length,
      activeMembers: active.length,
      idleMembers: online.length - active.length,
      totalMembers: members.length,
      activeProjects: Object.keys(activeRepoIds).length,
      totalProjects: repositories.length,
      activeWorkspaces: worktrees.length,
      dirtyWorkspaces: worktrees.filter(function (w) { return w.has_uncommitted_changes; }).length,
      openSessions: sessions.length,
      blockedSessions: sessions.filter(function (s) { return s.status === "blocked"; }).length,
      todayEvents: todayEvents.length,
      totalEvents: activity.length,
      onlineDevices: devices.filter(function (d) {
        return presenceIsOnline(devicePresence(d, sessions.length > 0));
      }).length,
      totalDevices: devices.length,
      overlaps: ((state && state.overlaps) || []).length,
    };
  }

  /** Hourly event counts for the trailing `hours` window (local time). */
  function activityByHour(activity, hours, now) {
    var n = hours || 24;
    var ref = now ? parseTs(now) || new Date() : new Date();
    var buckets = [];
    var end = new Date(ref.getTime());
    end.setMinutes(0, 0, 0);
    for (var i = n - 1; i >= 0; i--) {
      var start = new Date(end.getTime() - i * 3600 * 1000);
      buckets.push({
        start: start,
        label: start.toLocaleTimeString("zh-CN", { hour: "2-digit", minute: "2-digit", hour12: false }),
        hour: start.getHours(),
        count: 0,
      });
    }
    var startMs = buckets[0].start.getTime();
    var endMs = end.getTime() + 3600 * 1000;
    (activity || []).forEach(function (item) {
      var d = parseTs(item.occurred_at);
      if (!d) return;
      var t = d.getTime();
      if (t < startMs || t >= endMs) return;
      var idx = Math.floor((t - startMs) / 3600000);
      if (idx >= 0 && idx < buckets.length) buckets[idx].count += 1;
    });
    var peak = buckets.reduce(function (m, b) { return Math.max(m, b.count); }, 0);
    return { buckets: buckets, peak: peak, total: buckets.reduce(function (s, b) { return s + b.count; }, 0) };
  }

  /** Daily event counts for the trailing `days` window (local dates). */
  function activityByDay(activity, days, now) {
    var n = days || 14;
    var ref = now ? parseTs(now) || new Date() : new Date();
    var buckets = [];
    for (var i = n - 1; i >= 0; i--) {
      var d = new Date(ref.getFullYear(), ref.getMonth(), ref.getDate() - i);
      buckets.push({
        date: d,
        key: d.getFullYear() + "-" + (d.getMonth() + 1) + "-" + d.getDate(),
        label: (d.getMonth() + 1) + "/" + d.getDate(),
        count: 0,
      });
    }
    var index = {};
    buckets.forEach(function (b, i) { index[b.key] = i; });
    (activity || []).forEach(function (item) {
      var d = parseTs(item.occurred_at);
      if (!d) return;
      var key = d.getFullYear() + "-" + (d.getMonth() + 1) + "-" + d.getDate();
      if (key in index) buckets[index[key]].count += 1;
    });
    var peak = buckets.reduce(function (m, b) { return Math.max(m, b.count); }, 0);
    return { buckets: buckets, peak: peak, total: buckets.reduce(function (s, b) { return s + b.count; }, 0) };
  }

  /** Event counts grouped by repository, sorted descending. */
  function activityByProject(state, activity) {
    var items = activity || (state && state.activity) || [];
    var repos = (state && state.repositories) || [];
    var names = {};
    repos.forEach(function (r) { names[r.repository_id] = r.name; });
    var groups = {};
    items.forEach(function (item) {
      if (!item.repository_id) return;
      var g = groups[item.repository_id] || (groups[item.repository_id] = {
        repository_id: item.repository_id,
        name: item.repository_name || names[item.repository_id] || item.repository_id,
        count: 0,
        members: {},
        lastAt: null,
        tones: {},
      });
      g.count += 1;
      if (item.member_id) g.members[item.member_id] = item.member_name || item.member_id;
      if (!g.lastAt || String(item.occurred_at) > g.lastAt) g.lastAt = item.occurred_at;
      var tone = eventTone(item);
      g.tones[tone] = (g.tones[tone] || 0) + 1;
    });
    return Object.keys(groups)
      .map(function (id) {
        var g = groups[id];
        return {
          repository_id: g.repository_id,
          name: g.name,
          count: g.count,
          members: Object.keys(g.members).map(function (k) { return g.members[k]; }),
          lastAt: g.lastAt,
          tones: g.tones,
        };
      })
      .sort(function (a, b) { return b.count - a.count; });
  }

  function memberActivity(memberId, activity, limit) {
    var list = (activity || []).filter(function (a) { return a.member_id === memberId; });
    list.sort(function (a, b) { return (b.cursor || 0) - (a.cursor || 0); });
    return limit ? list.slice(0, limit) : list;
  }

  function projectView(repo, state, now) {
    var worktrees = ((state && state.worktrees) || []).filter(function (w) {
      return w.repository_id === repo.repository_id;
    });
    var sessions = openSessions((state && state.sessions) || []).filter(function (s) {
      return s.repository_id === repo.repository_id;
    });
    var activity = ((state && state.activity) || []).filter(function (a) {
      return a.repository_id === repo.repository_id;
    });
    var members = {};
    worktrees.forEach(function (w) {
      members[w.member_id] = { id: w.member_id, name: w.member_name || w.member_id, branches: [] };
      if (w.branch) members[w.member_id].branches.push(w.branch);
    });
    var overlaps = ((state && state.overlaps) || []).filter(function (o) {
      return o.repository_id === repo.repository_id;
    });
    var dirty = worktrees.filter(function (w) { return w.has_uncommitted_changes; });
    var lastActivity = worktrees.reduce(function (latest, w) {
      return !latest || String(w.last_activity_at || "") > String(latest) ? w.last_activity_at || latest : latest;
    }, null);
    var series = activityByDay(activity, 14, now);
    return {
      id: repo.repository_id,
      name: repo.name || repo.repository_id,
      repo: repo,
      worktrees: worktrees,
      sessions: sessions,
      activity: activity,
      members: Object.keys(members).map(function (k) { return members[k]; }),
      overlaps: overlaps,
      dirty: dirty,
      lastActivityAt: lastActivity,
      series: series,
      visibility: repo.visibility || "team",
      lifecycle: repo.lifecycle || "active",
      mergedInto: repo.merged_into || null,
    };
  }

  /** Filter the activity timeline. `filters` fields are optional. */
  function filterActivity(activity, filters) {
    var f = filters || {};
    var memberId = f.memberId || "";
    var projectId = f.projectId || "";
    var tone = f.tone || "";
    var typePrefix = f.typePrefix || "";
    var sinceMs = f.sinceMs || 0;
    var query = (f.query || "").trim().toLowerCase();
    var items = (activity || []).filter(function (a) {
      if (memberId && a.member_id !== memberId) return false;
      if (projectId && a.repository_id !== projectId) return false;
      if (tone && eventTone(a) !== tone) return false;
      if (typePrefix && String(a.event_type || "").indexOf(typePrefix) !== 0) return false;
      if (sinceMs) {
        var d = parseTs(a.occurred_at);
        if (!d || d.getTime() < sinceMs) return false;
      }
      if (query) {
        var hay = [a.summary, a.member_name, a.repository_name, a.event_type]
          .filter(Boolean)
          .join(" ")
          .toLowerCase();
        if (hay.indexOf(query) < 0) return false;
      }
      return true;
    });
    return items.slice().sort(function (a, b) { return (b.cursor || 0) - (a.cursor || 0); });
  }

  /* ------------------------------------------------------------------ *
   * Observable store
   * ------------------------------------------------------------------ */

  function createStore() {
    var state = null;
    var cursor = 0;
    var listeners = [];

    function emit(reason) {
      listeners.slice().forEach(function (fn) {
        try { fn(state, reason); } catch (e) { /* listener errors must not break ingest */ }
      });
    }

    function mergeActivity(items) {
      if (!state) return;
      var existing = {};
      (state.activity || []).forEach(function (a) { existing[a.cursor] = true; });
      var changed = false;
      (items || []).forEach(function (a) {
        if (!a || existing[a.cursor] !== undefined) return;
        existing[a.cursor] = true;
        state.activity.push(a);
        changed = true;
        if (a.cursor > cursor) cursor = a.cursor;
      });
      if (changed) {
        state.activity.sort(function (a, b) { return (a.cursor || 0) - (b.cursor || 0); });
        var overflow = state.activity.length - 500;
        if (overflow > 0) state.activity.splice(0, overflow);
      }
    }

    return {
      getState: function () { return state; },
      getCursor: function () { return cursor; },
      setCursor: function (value) { cursor = Math.max(cursor, Number(value) || 0); },
      subscribe: function (fn) {
        listeners.push(fn);
        return function unsubscribe() {
          var i = listeners.indexOf(fn);
          if (i >= 0) listeners.splice(i, 1);
        };
      },
      /** Apply a full dashboard state snapshot. */
      applyState: function (next) {
        if (!next) return;
        state = next;
        state.activity = (state.activity || []).slice().sort(function (a, b) {
          return (a.cursor || 0) - (b.cursor || 0);
        });
        cursor = Math.max(cursor, Number(next.cursor) || 0);
        emit("state");
      },
      /**
       * Apply an SSE `update` frame. Returns true when a full state refresh is
       * recommended (always true for now; the frame itself carries no entity
       * payload beyond an optional activity item).
       */
      applyUpdate: function (update) {
        if (!update) return false;
        cursor = Math.max(cursor, Number(update.cursor) || 0);
        if (update.activity) {
          mergeActivity([update.activity]);
          emit("activity");
        }
        return true;
      },
      /** Append a page of history items (newest first or any order). */
      appendHistory: function (items) {
        mergeActivity(items);
        emit("history");
      },
    };
  }

  /* ------------------------------------------------------------------ *
   * API facade (transport-agnostic)
   * ------------------------------------------------------------------ */

  /**
   * transport: { getState(), getActivity(after, limit), getHealth?(), getMe?() }
   * Each method returns a Promise. The HTTP transport below is used by the web
   * dashboard; the desktop client passes a Tauri IPC transport instead.
   */
  function createApi(transport) {
    return {
      getState: function () { return transport.getState(); },
      getActivity: function (after, limit) {
        return transport.getActivity ? transport.getActivity(after, limit) : Promise.resolve({ items: [] });
      },
      getHealth: function () {
        return transport.getHealth ? transport.getHealth() : Promise.resolve(null);
      },
      getMe: function () {
        return transport.getMe ? transport.getMe() : Promise.resolve(null);
      },
    };
  }

  /** Fetch-based transport for the same-origin web dashboard. */
  function createHttpTransport(options) {
    var baseUrl = (options && options.baseUrl) || "";
    var token = (options && options.token) || "";
    function url(path, query) {
      var u = baseUrl + path;
      var params = [];
      if (query) {
        Object.keys(query).forEach(function (k) {
          if (query[k] !== undefined && query[k] !== null && query[k] !== "") {
            params.push(encodeURIComponent(k) + "=" + encodeURIComponent(query[k]));
          }
        });
      }
      if (token) params.push("token=" + encodeURIComponent(token));
      return params.length ? u + "?" + params.join("&") : u;
    }
    function getJson(path, query) {
      return fetch(url(path, query), {
        headers: { Accept: "application/json" },
        cache: "no-store",
      }).then(function (resp) {
        if (resp.status === 401 || resp.status === 403) {
          var err = new Error("unauthorized");
          err.auth = true;
          throw err;
        }
        if (!resp.ok) throw new Error("HTTP " + resp.status);
        return resp.json();
      });
    }
    return {
      getState: function () { return getJson("/api/v1/mypulse/state"); },
      getActivity: function (after, limit) {
        return getJson("/api/v1/mypulse/activity", { after: after, limit: limit });
      },
      getHealth: function () { return getJson("/healthz"); },
      getMe: function () { return getJson("/api/v1/mypulse/me"); },
      streamUrl: function (since) { return url("/api/v1/mypulse/stream", { since: since }); },
    };
  }

  return {
    format: {
      parseTs: parseTs,
      relativeTime: relativeTime,
      clockTime: clockTime,
      dateTime: dateTime,
      duration: duration,
      compactNumber: compactNumber,
      fullNumber: fullNumber,
      initials: initials,
      shortId: shortId,
      shortSha: shortSha,
    },
    meta: {
      STATUS_LABELS: STATUS_LABELS,
      SOURCE_LABELS: SOURCE_LABELS,
      EVENT_LABELS: EVENT_LABELS,
      statusLabel: statusLabel,
      sourceLabel: sourceLabel,
      eventTypeLabel: eventTypeLabel,
      eventTone: eventTone,
      PRESENCE_LABELS: PRESENCE_LABELS,
      presenceLabel: presenceLabel,
      presenceIsOnline: presenceIsOnline,
    },
    derive: {
      openSessions: openSessions,
      devicePresence: devicePresence,
      memberView: memberView,
      overview: overview,
      activityByHour: activityByHour,
      activityByDay: activityByDay,
      activityByProject: activityByProject,
      memberActivity: memberActivity,
      projectView: projectView,
      filterActivity: filterActivity,
      isToday: isToday,
    },
    createStore: createStore,
    createApi: createApi,
    createHttpTransport: createHttpTransport,
  };
});
