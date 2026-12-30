/* MyPulse Team Activity dashboard — vanilla JS, push-driven via SSE. */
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
      authTitleEl.textContent = "Sign in to MyPulse";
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
    } catch (e) { /* ignore */ }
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
      if (e && e.auth) showAuth("Sign in to view the dashboard.");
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

  /* ---------- DOM helpers ---------- */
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

  /* ---------- formatting ---------- */
  function parseTs(ts) {
    if (!ts) return null;
    var d = new Date(ts);
    return isNaN(d.getTime()) ? null : d;
  }

  function ago(ts) {
    var d = parseTs(ts);
    if (!d) return "never";
    var s = Math.max(0, Math.round((Date.now() - d.getTime()) / 1000));
    if (s < 10) return "just now";
    if (s < 60) return s + "s ago";
    if (s < 3600) return Math.floor(s / 60) + "m ago";
    if (s < 86400) return Math.floor(s / 3600) + "h ago";
    return Math.floor(s / 86400) + "d ago";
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
    "git-watcher": "git watcher",
    "repository-discovery": "repository discovery",
    "worktree-discovery": "worktree discovery",
    "session-cli": "CLI session",
    "claude-code": "Claude Code",
    "codex": "Codex",
    "daemon": "daemon",
    "test-reporter": "test report",
    "generic-ipc": "generic IPC",
    "manual": "manual",
    "github": "GitHub",
    "ai-summary": "AI summary",
  };

  function sourceLabel(source) { return SOURCE_LABELS[source] || source || "unknown"; }

  function provenance(source) {
    if (!source) return ["unknown", "UNKNOWN"];
    if (source === "github") return ["github", "GITHUB"];
    if (source === "manual") return ["manual", "MANUAL"];
    if (["git-watcher", "repository-discovery", "worktree-discovery", "daemon"].indexOf(source) >= 0) {
      return ["auto", "AUTO"];
    }
    return ["reported", "REPORTED"];
  }

  function provBadge(source) {
    var p = provenance(source);
    return el("span", { class: "prov " + p[0], title: "Source: " + sourceLabel(source) }, p[1]);
  }

  function statusPill(status) {
    var cls = { active: "green", blocked: "red", completed: "blue", stale: "amber" }[status] || "outline";
    return el("span", { class: "pill " + cls }, status || "unknown");
  }

  function testPill(test) {
    if (!test) return null;
    var cls = test.outcome === "passed" ? "green" : test.outcome === "failed" ? "red" : "outline";
    var parts = [];
    if (test.passed !== null && test.passed !== undefined) parts.push(test.passed + " passed");
    if (test.failed !== null && test.failed !== undefined) parts.push(test.failed + " failed");
    if (test.skipped !== null && test.skipped !== undefined) parts.push(test.skipped + " skipped");
    var label = "tests " + test.outcome + (parts.length ? " · " + parts.join(", ") : "");
    return el("span", { class: "pill " + cls, title: test.summary || "" }, label);
  }

  function branchChip(branch, detached, head) {
    if (detached || !branch) {
      return el("span", { class: "branch detached", title: "Detached HEAD" }, "detached @" + (head ? String(head).slice(0, 7) : "unknown"));
    }
    return el("span", { class: "branch", title: branch }, branch);
  }

  function dirtyPill(wt) {
    if (!wt.has_uncommitted_changes) return el("span", { class: "pill green" }, "clean");
    var label = "M" + wt.modified_files + " S" + wt.staged_files + " ?" + wt.untracked_files;
    if (wt.added_lines || wt.deleted_lines) label += " · +" + wt.added_lines + " −" + wt.deleted_lines;
    return el("span", { class: "pill amber", title: "Uncommitted changes (modified / staged / untracked)" }, label);
  }

  function aheadBehind(wt) {
    if (wt.ahead === null || wt.ahead === undefined) return null;
    return el("span", { class: "mono", title: "Relative to local remote-tracking branch (may be stale)" }, "↑" + wt.ahead + " ↓" + wt.behind);
  }

  /* ---------- rendering ---------- */
  function renderWorktree(wt, opts) {
    opts = opts || {};
    var meta = [];
    if (!opts.hideRepo) meta.push(el("span", { class: "repo-link" }, wt.repository_name || wt.repository_id));
    meta.push(dirtyPill(wt));
    var ab = aheadBehind(wt);
    if (ab) meta.push(ab);
    if (wt.is_main) meta.push(el("span", { class: "pill outline" }, "main worktree"));
    if (opts.memberName) meta.push(el("span", { class: "muted" }, opts.memberName));
    meta.push(el("span", { class: "muted", title: "Last observed file/git change" }, "changed " + ago(wt.last_activity_at)));
    var line = el("div", { class: "wt-line" }, branchChip(wt.branch, wt.detached, wt.head_commit), meta);
    var children = [line];
    if (wt.changed_files && wt.changed_files.length) {
      var files = wt.changed_files.slice(0, 6).join(", ");
      if (wt.changed_files.length > 6) files += " +" + (wt.changed_files.length - 6) + " more";
      children.push(el("div", { class: "files", title: "Relative paths of changed files" }, files));
    }
    var sessions = (wt.open_sessions || []);
    if (sessions.length) {
      children.push(el("div", { class: "wt-meta" },
        el("span", null, sessions.length + " active session" + (sessions.length === 1 ? "" : "s")),
        sessions.map(function (s) {
          return el("span", null, "· " + (s.objective || "objective unknown"));
        })
      ));
    }
    return el("div", { class: "wt" }, children);
  }

  function renderSession(s) {
    var objective = s.objective
      ? el("span", { class: "session-objective" }, s.objective)
      : el("span", { class: "session-objective unknown" }, "objective not reported");
    var head = el("div", { class: "session-line" }, statusPill(s.status), objective, provBadge(s.source),
      el("span", { class: "muted" }, sourceLabel(s.source)));
    var children = [head];
    if (s.current_step) {
      children.push(el("div", { class: "session-step" }, el("span", { class: "label" }, "step "), s.current_step));
    } else if (s.status === "active") {
      children.push(el("div", { class: "session-step muted" }, "step not reported"));
    }
    if (s.blockers && s.blockers.length) {
      children.push(el("div", { class: "blockers" }, s.blockers.map(function (b) {
        return el("span", { class: "pill red" }, "blocked: " + b);
      })));
    }
    if (s.latest_summary) {
      children.push(el("div", { class: "session-step" }, el("span", { class: "label" }, "summary "), s.latest_summary));
    }
    var foot = [];
    if (s.test_status) foot.push(testPill(s.test_status));
    if (s.related_issue) foot.push(el("span", { class: "pill outline" }, "issue " + s.related_issue));
    if (s.related_pr) foot.push(el("span", { class: "pill outline" }, "PR " + s.related_pr));
    foot.push(el("span", { title: "Session " + s.session_id }, "started " + ago(s.started_at)));
    foot.push(el("span", { title: "Updated " + (s.updated_at || "") }, "updated " + ago(s.updated_at)));
    children.push(el("div", { class: "session-foot" }, foot));
    return el("div", { class: "session" }, children);
  }

  function renderMembers() {
    clear(membersEl);
    var members = state.members || [];
    if (!members.length) {
      membersEl.append(el("div", { class: "block empty" }, "No team members have registered yet."));
      return;
    }
    members.forEach(function (m) {
      var member = m.member;
      var openSessions = (m.sessions || []).filter(function (s) { return s.status === "active" || s.status === "blocked"; });
      var closedSessions = (m.sessions || []).filter(function (s) { return s.status !== "active" && s.status !== "blocked"; }).slice(0, 3);
      var onlineDevices = (m.devices || []).filter(function (d) { return d.online; });
      var presence = [];
      presence.push(el("span", { class: "pill " + (m.online ? "green" : "") },
        el("span", { class: "dot " + (m.online ? "on" : "off") }),
        m.online ? "online · " + onlineDevices.length + " device" + (onlineDevices.length === 1 ? "" : "s") : "offline"));
      presence.push(el("span", { class: "pill " + (openSessions.length ? "blue" : "outline") },
        openSessions.length + " open session" + (openSessions.length === 1 ? "" : "s")));
      if ((m.worktrees || []).some(function (w) { return w.has_uncommitted_changes; })) {
        presence.push(el("span", { class: "pill amber" }, "uncommitted changes"));
      }
      var head = el("div", { class: "member-head" },
        el("div", { class: "avatar" }, initials(member.name)),
        el("div", { class: "who" },
          el("h2", null, member.name, el("span", { class: "handle" }, "@" + member.handle)),
          el("div", { class: "sub" },
            member.github_login ? "github " + member.github_login + " · " : "",
            "last update " + ago(m.last_updated_at))),
        el("div", { class: "presence" }, presence));

      var wtCol = el("div", { class: "member-col" },
        el("h3", null, "Worktrees · " + (m.worktrees || []).length));
      if ((m.worktrees || []).length) {
        m.worktrees.forEach(function (w) { wtCol.append(renderWorktree(w)); });
      } else {
        wtCol.append(el("div", { class: "muted" }, "No worktrees observed yet."));
      }

      var sCol = el("div", { class: "member-col" }, el("h3", null, "Work sessions"));
      if (openSessions.length) {
        openSessions.forEach(function (s) { sCol.append(renderSession(s)); });
      } else {
        sCol.append(el("div", { class: "muted" }, "No active or blocked sessions."));
      }
      if (closedSessions.length) {
        sCol.append(el("h3", { style: "margin-top:10px" }, "Recently ended"));
        closedSessions.forEach(function (s) { sCol.append(renderSession(s)); });
      }

      var deviceLine = (m.devices || []).map(function (d) {
        return el("span", null,
          el("span", { class: "dot " + (d.online ? "on" : "off") }),
          " ", el("b", null, d.name), " " + d.os + "/" + d.arch + " · " + (d.revoked_at ? "revoked" : d.online ? "online" : "last seen " + ago(d.last_seen_at)) + (d.paused ? " · paused" : ""));
      });

      var block = el("div", { class: "block" },
        head,
        el("div", { class: "member-body" }, wtCol, sCol),
        el("div", { class: "devices" }, deviceLine.length ? deviceLine : "No devices registered."));
      membersEl.append(block);
    });
  }

  function renderProject(pt, repoId, memberName) {
    var sessions = (state.sessions || []).filter(function (s) {
      return (s.workspace_id && s.workspace_id === pt.workspace_id && (s.status === "active" || s.status === "blocked"));
    });
    var children = [renderWorktree(pt, { hideRepo: true, memberName: memberName })];
    sessions.forEach(function (s) {
      children.push(el("div", { class: "session-step" },
        statusPill(s.status), " ", s.objective || el("span", { class: "muted" }, "objective not reported"),
        s.current_step ? el("span", null, " · " + s.current_step) : null,
        " ", provBadge(s.source)));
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
        showAuth("Only the repository owner can change sharing.");
        return;
      }
      if (!resp.ok) throw new Error("HTTP " + resp.status);
      await refreshState();
    } catch (e) {
      bannerEl.hidden = false;
      bannerEl.textContent = "Could not change sharing: " + e.message;
    } finally {
      btn.disabled = false;
    }
  }

  function renderProjects() {
    clear(projectsEl);
    var repos = state.repositories || [];
    if (!repos.length) {
      projectsEl.append(el("div", { class: "block empty" }, "No repositories discovered yet."));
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
      head.push(el("span", { class: "mono muted" }, repo.canonical_remote || "local-only repository"));
      head.push(el("span", { class: "spacer" }));
      head.push(el("span", { class: "pill" }, repo.active_members.length + " active member" + (repo.active_members.length === 1 ? "" : "s")));
      head.push(el("span", { class: "pill" }, repo.active_workspaces + " worktree" + (repo.active_workspaces === 1 ? "" : "s")));
      head.push(el("span", { class: "pill " + (repo.open_sessions ? "blue" : "outline") }, repo.open_sessions + " open"));
      if (repo.visibility) {
        var canToggle = me && (me.is_admin || (me.member && repo.owner_member_id === me.member.id));
        if (canToggle) {
          var shareBtn = el("button", {
            class: "ghost-btn share-toggle",
            title: "Toggle whether the team can see this repository's progress",
          }, repo.visibility === "team" ? "Shared · click to make private" : "Private · click to share");
          shareBtn.addEventListener("click", function () { toggleSharing(repo, shareBtn); });
          head.push(shareBtn);
        } else {
          head.push(el("span", { class: "pill " + (repo.visibility === "team" ? "green" : "outline") }, repo.visibility));
        }
      }
      if (repo.ci_status) {
        var ci = repo.ci_status;
        var cls = ci.status === "completed" ? (ci.conclusion === "success" ? "green" : ci.conclusion === "failure" ? "red" : "amber") : "blue";
        head.push(el("span", { class: "pill " + cls, title: (ci.name || "CI") + " · " + ci.status + (ci.conclusion ? "/" + ci.conclusion : "") }, "CI " + (ci.conclusion || ci.status)));
      }
      var block = el("div", { class: "block" }, el("div", { class: "block-head" }, head));

      // Overlaps (potential, not conflicts).
      overlaps.forEach(function (o) {
        var reasons = o.reasons.map(function (r) {
          return el("span", { class: "pill amber" }, r.kind.replace(/_/g, " ") + ": " + r.detail);
        });
        block.append(el("div", { class: "overlap" },
          el("div", { class: "overlap-title" }, "Potential overlap", el("span", { class: "pill outline" }, o.kind.replace(/_/g, " ")), el("span", { class: "muted" }, "not a merge conflict")),
          el("div", { class: "overlap-sides" },
            el("b", null, o.left.member_name), " ", branchChip(o.left.branch, false, null), " ↔ ",
            el("b", null, o.right.member_name), " ", branchChip(o.right.branch, false, null)),
          el("div", { class: "overlap-reasons" }, reasons)));
      });

      var left = el("div", { class: "project-col" }, el("h3", null, "Active worktrees & sessions · " + repoWts.length));
      if (repoWts.length) {
        repoWts.forEach(function (w) { left.append(renderProject(w, repo.repository_id, memberNames[w.member_id] || w.member_id)); });
      } else {
        left.append(el("div", { class: "muted" }, "No active worktrees."));
      }

      var right = el("div", { class: "project-col" },
        el("h3", null, "Pull requests · " + repo.pull_requests.length));
      if (repo.pull_requests.length) {
        right.append(el("ul", { class: "gh-list" }, repo.pull_requests.map(function (pr) {
          var pill = pr.merged ? el("span", { class: "pill violet" }, "merged") : el("span", { class: "pill " + (pr.state === "open" ? "green" : "") }, pr.state);
          return el("li", null, el("span", { class: "gh-num" }, "#" + pr.number), el("span", { class: "gh-title", title: pr.title }, pr.title), pill);
        })));
      } else {
        right.append(el("div", { class: "muted" }, "No pull request data (connect GitHub to populate)."));
      }
      right.append(el("h3", { style: "margin-top:12px" }, "Issues · " + repo.issues.length));
      if (repo.issues.length) {
        right.append(el("ul", { class: "gh-list" }, repo.issues.map(function (issue) {
          return el("li", null, el("span", { class: "gh-num" }, "#" + issue.number), el("span", { class: "gh-title", title: issue.title }, issue.title),
            el("span", { class: "pill " + (issue.state === "open" ? "green" : "") }, issue.state));
        })));
      } else {
        right.append(el("div", { class: "muted" }, "No issue data (connect GitHub to populate)."));
      }

      block.append(el("div", { class: "project-grid" }, left, right));

      // AI progress summaries attached to this repository (newest first).
      var summaries = (state.summaries || []).filter(function (s) {
        return s.repository_id === repo.repository_id;
      }).slice(0, 5);
      if (summaries.length) {
        var sumWrap = el("div", { class: "summary-list" },
          el("h3", null, "AI progress summaries · " + summaries.length));
        summaries.forEach(function (s) {
          sumWrap.append(el("div", { class: "summary-item" },
            el("div", { class: "summary-meta" },
              el("span", { class: "pill violet" }, "AI"),
              el("b", null, s.member_name || "Member"),
              el("span", { class: "muted" }, ago(s.occurred_at) + " · " + (s.scope || "session") + (s.model ? " · " + s.model : "")),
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
      activityEl.append(el("div", { class: "block empty" }, "No development activity yet. File saves, heartbeats and tool calls are never shown here."));
      return;
    }
    var list = el("ul", { class: "timeline" }, items.slice(0, 120).map(function (a) {
      var occurred = parseTs(a.occurred_at);
      return el("li", null,
        el("span", { class: "t", title: a.occurred_at || "" }, occurred ? ago(a.occurred_at) : "unknown"),
        el("span", { class: "who" }, a.member_name || "System"),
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
      var h = hashOf([state.members, state.worktrees]);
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
    clockEl.textContent = "Updated " + now.toLocaleTimeString([], { hour12: false });
    var overlaps = (state.overlaps || []).length;
    if (overlaps > 0) {
      bannerEl.hidden = false;
      bannerEl.textContent = overlaps + " potential development overlap" + (overlaps === 1 ? "" : "s") + " detected — see the Projects view. Classified as potential overlap, not a confirmed conflict.";
    } else {
      bannerEl.hidden = true;
    }
  }

  /* ---------- data flow ---------- */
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
      if (e.auth) checkHealth().then(function () { showAuth("Sign in to view the dashboard."); });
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
    setConn("connecting", "Connecting…");
    stream = new EventSource(url);

    stream.onopen = function () { setConn("live", "Live"); };

    stream.addEventListener("state", function (ev) {
      try {
        var data = JSON.parse(ev.data);
        state = data;
        cursor = Math.max(cursor, data.cursor || 0);
        rendered.members = rendered.projects = rendered.activity = null;
        setConn("live", "Live");
        renderCurrent(false);
        overlayEl.hidden = true;
      } catch (e) { /* ignore malformed frame */ }
    });

    stream.addEventListener("update", function (ev) {
      try {
        var u = JSON.parse(ev.data);
        if (u.cursor) cursor = Math.max(cursor, u.cursor);
        if (u.activity && state) mergeActivity(u.activity);
        scheduleRefresh();
      } catch (e) { /* ignore */ }
    });

    stream.onerror = function () {
      // EventSource reconnects automatically using Last-Event-ID (cursor).
      setConn("down", "Reconnecting…");
    };
  }

  /* ---------- tabs & theme ---------- */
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

  /* ---------- boot ---------- */
  checkHealth().then(loadMe);
  refreshState();
  connect();
})();
