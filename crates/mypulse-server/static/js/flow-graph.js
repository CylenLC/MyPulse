/* MyPulse Live Activity Flow — shared topology renderer (Web + Tauri desktop).
 *
 * Single source of truth for both clients. Kept identical in:
 *   - crates/mypulse-server/static/js/flow-graph.js   (Web Dashboard)
 *   - crates/mypulse-desktop/ui/js/flow-graph.js      (Tauri Desktop)
 * Sync via scripts/sync_live_flow.py (source lives in shared/live-flow/).
 *
 * Adapted from Token Monitor (MIT, https://github.com/Javis603/token-monitor):
 *   - layoutTopologyLinks / buildPathLut: cubic bezier dx = max(24, dx*0.48)
 *     so SVG rails and topology-beams.js waveguide pulses share one curve.
 *   - Port elements on card edges (Token Monitor `.topo-port` + [data-port]):
 *     anchor positions read from real DOM rects, multiple links per node
 *     fan out across the edge so they never overlap.
 *   - layoutTopologyBeams: active-only waveguide pulses, hop delay clock
 *     (0.16 / 0.62 / 1.08 of --topo-dur), edgeAlpha callback dims pulses of
 *     unrelated links during focus (never random rates — rate=0, activity only).
 *   - topologyLineage / applyTopologyFocus: focus state drives CSS classes only
 *     (zero layout mutation on hover, ~200ms transitions), with MyPulse's
 *     membership-aware attribution so shared repositories never pull another
 *     member's sessions into a single member's path.
 *   - captureListSnapshot / animateListSnapshot FLIP: cards glide on rank
 *     changes (300ms cubic-bezier(0.22,1,0.36,1)), entering cards fade in.
 *   - Member palette & low-saturation identity colors: color follows the
 *     member_id across every layer and refresh, independent of online state.
 */
(function () {
  "use strict";

  var BEAMS = window.TokenMonitorTopologyBeams;
  var ICON_CLAUDE = "data:image/png;base64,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";
  var ICON_CODEX = "data:image/png;base64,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";
  var ICON_TERM = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="m5 7 5 5-5 5M13 17h6"/></svg>';

  var PALETTE = ["#20B69E", "#489FB5", "#CC9276", "#9382C8", "#7298C6", "#91A77C"];
  var NEUTRAL = "#8C96A8";
  var COLS = ["member", "device", "repository", "session"];
  var COL_TITLES = { member: "成员", device: "设备", repository: "项目", session: "工作会话" };
  var TOPO_DUR = 2900;
  var HOP_DELAY = { owns: 0.16, workspace: 0.62, runs: 1.08 };

  var DEVICE_FOLD = 6;
  var SESSION_FOLD = 6;
  // Fit-to-height capacity (Token Monitor dashboardModel.js picks the cards
  // that fit): each column shows at most this many cards so all four columns
  // stay centered in view; overflow collapses into a +N fold card.
  var FLIP_MS = 300;
  var FLIP_EASE = "cubic-bezier(0.22, 1, 0.36, 1)";

  function hash32(str) {
    var h = 2166136261;
    for (var i = 0; i < str.length; i++) {
      h ^= str.charCodeAt(i);
      h = Math.imul(h, 16777619);
    }
    return h >>> 0;
  }
  function memberColor(memberId) {
    if (!memberId) return NEUTRAL;
    return PALETTE[hash32(String(memberId)) % PALETTE.length];
  }
  function hexToRgbTuple(hex) {
    var h = hex.replace("#", "");
    return parseInt(h.slice(0, 2), 16) + "," + parseInt(h.slice(2, 4), 16) + "," + parseInt(h.slice(4, 6), 16);
  }
  function rgba(hex, a) {
    return "rgba(" + hexToRgbTuple(hex) + "," + a + ")";
  }
  function cmp(a, b) { return a < b ? -1 : a > b ? 1 : 0; }
  function esc(s) {
    return String(s == null ? "" : s).replace(/[&<>"']/g, function (c) {
      return { "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c];
    });
  }
  function fmtAgo(iso) {
    if (!iso) return "—";
    var t = Date.parse(iso);
    if (isNaN(t)) return "—";
    var s = Math.max(0, (Date.now() - t) / 1000);
    if (s < 60) return Math.round(s) + " 秒前";
    if (s < 3600) return Math.round(s / 60) + " 分钟前";
    if (s < 86400) return Math.round(s / 3600) + " 小时前";
    return Math.round(s / 86400) + " 天前";
  }
  function isDark() {
    return document.documentElement.getAttribute("data-theme") !== "light";
  }
  function statusLabel(st) {
    return {
      working: "工作中", idle: "空闲", unknown: "未知", stopped: "已暂停", offline: "离线",
      active: "活跃", blocked: "受阻", stale: "静默", completed: "已完成",
    }[st] || (st || "未知");
  }
  function toolLabel(source) {
    var s = String(source || "").toLowerCase();
    if (s.indexOf("claude") >= 0) return "Claude Code";
    if (s.indexOf("codex") >= 0) return "Codex";
    if (s.indexOf("cli") >= 0) return "会话 CLI";
    return source ? String(source) : "通用会话";
  }
  function toolIconHtml(source) {
    var s = String(source || "").toLowerCase();
    if (s.indexOf("claude") >= 0) return '<img class="fg-tool-img" src="' + ICON_CLAUDE + '" alt="" aria-hidden="true">';
    if (s.indexOf("codex") >= 0) return '<img class="fg-tool-img" src="' + ICON_CODEX + '" alt="" aria-hidden="true">';
    return '<span class="fg-tool-svg" aria-hidden="true">' + ICON_TERM + "</span>";
  }

  function createFlowGraph(container, options) {
    options = options || {};
    var onSelect = options.onSelect || function () {};
    var filters = options.filters || { member: "", project: "", device: "", status: "" };
    var reduceMotion = function () {
      return options.reduceMotion
        ? options.reduceMotion()
        : !!(window.matchMedia && window.matchMedia("(prefers-reduced-motion: reduce)").matches);
    };

    var root = document.createElement("div");
    root.className = "fg-root";
    root.innerHTML =
      '<div class="fg-stage">' +
      '  <div class="fg-scroll">' +
      '    <div class="fg-space">' +
      '      <svg class="fg-edges" aria-hidden="true"></svg>' +
      '      <canvas class="fg-beams" aria-hidden="true"></canvas>' +
      '      <div class="fg-grid" role="list"></div>' +
      "    </div>" +
      "  </div>" +
      '  <div class="fg-empty" hidden>当前筛选或数据下没有可展示的节点。</div>' +
      '  <div class="fg-foot">' +
      '    <span class="fg-foot-label">成员 → 设备 → 项目 → 会话 · 悬停查看路径 · 上下滚动</span>' +
      '    <span class="fg-foot-right"><span class="fg-foot-count"></span><button type="button" class="fg-linkbtn fg-collapse-btn" data-act="collapse-all" hidden>收起</button><button type="button" class="fg-linkbtn fg-expand-btn" data-act="expand-all" hidden>展开全部</button></span>' +
      "  </div>" +
      "</div>";
    container.appendChild(root);

    var stageEl = root.querySelector(".fg-stage");
    var scrollEl = root.querySelector(".fg-scroll");
    var spaceEl = root.querySelector(".fg-space");
    var gridEl = root.querySelector(".fg-grid");
    var svg = root.querySelector(".fg-edges");
    var canvas = root.querySelector(".fg-beams");
    var emptyEl = root.querySelector(".fg-empty");
    var countEl = root.querySelector(".fg-foot-count");
    var foldBtn = root.querySelector('[data-act="expand-all"]');
    var collapseBtn = root.querySelector('.fg-collapse-btn');

    var colEls = {};
    COLS.forEach(function (kind) {
      var col = document.createElement("div");
      col.className = "fg-col fg-col-" + kind;
      var block = document.createElement("div");
      block.className = "fg-col-block";
      var head = document.createElement("div");
      head.className = "fg-col-head";
      head.innerHTML = '<span class="fg-col-name">' + COL_TITLES[kind] + '</span><span class="fg-col-n"></span>';
      var list = document.createElement("div");
      list.className = "fg-col-list";
      block.appendChild(head);
      block.appendChild(list);
      col.appendChild(block);
      gridEl.appendChild(col);
      colEls[kind] = { list: list, nEl: head.querySelector(".fg-col-n") };
    });

    // Single tooltip instance per document (glass style, Token Monitor tt-flow).
    var tipEl = document.createElement("div");
    tipEl.className = "fg-tooltip";
    tipEl.hidden = true;
    document.body.appendChild(tipEl);

    var beams = BEAMS && BEAMS.createTopologyBeamRenderer
      ? BEAMS.createTopologyBeamRenderer(canvas, {
          paused: reduceMotion,
          edgeAlpha: function (id) {
            if (!focusState) return 1;
            return focusState.edges.has(id) ? 1 : 0;
          },
        })
      : null;

    // ---- model state ---------------------------------------------------
    var graph = null;
    var nodeById = {};
    var edgeById = {};
    var allEdges = [];
    var edgesIn = {};   // node id -> [edges]
    var edgesOut = {};  // node id -> [edges]
    var idx = null;     // membership attribution indexes
    var expanded = {};
    var colQuota = { member: 0, device: 0, repository: 0, session: 0 };
    var groupNodes = {};
    var groupMeta = {}; // group id -> { parentId, children:[], kind }
    var visibleIds = [];
    var colItems = { member: [], device: [], repository: [], session: [] };
    var lastOrder = { member: [], device: [], repository: [], session: [] };
    var positions = {};
    var ports = {};     // edge.id -> { p1, p2 }
    var nodeEls = {};
    var linkEls = {};   // edge.id -> <g>
    var foldCount = 0;
    var someExpanded = false;
    var focusState = null; // { nodes:Set, edges:Set, hoverId }
    var measureQueued = false;
    var followUntil = 0;
    var resizeObserver = null;
    var layoutTimer = 0;

    // ---- attribution indexes -------------------------------------------
    function buildIndex() {
      var memberDevices = {}, deviceMember = {}, memberRepos = {}, memberSessions = {};
      var deviceRepos = {}, repoDevices = {}, repoSessions = {}, sessionRepo = {}, sessionDevice = {}, sessionMember = {};
      var wsByWorktree = {};

      function add(map, k, v) { (map[k] = map[k] || {})[v] = true; }
      function keys(map, k) { return Object.keys(map[k] || {}); }

      allEdges.forEach(function (e) {
        if (e.kind === "owns") {
          var mid = e.from.slice(7);
          add(memberDevices, e.from, e.to);
          deviceMember[e.to] = e.from;
          memberDevices[e.from] = memberDevices[e.from] || {};
          void mid;
        } else if (e.kind === "workspace") {
          add(deviceRepos, e.from, e.to);
          add(repoDevices, e.to, e.from);
          var mid2 = deviceMember[e.from] || (e.detail && e.detail.member_id);
          if (mid2) {
            var mKey = mid2.indexOf("member:") === 0 ? mid2 : "member:" + mid2;
            add(memberRepos, mKey, e.to);
          }
          if (e.detail && e.detail.workspace_id) {
            wsByWorktree[e.detail.workspace_id] = { from: e.from, to: e.to, edge: e };
          }
        } else if (e.kind === "runs") {
          add(repoSessions, e.from, e.to);
          sessionRepo[e.to] = e.from;
        }
      });

      Object.keys(nodeById).forEach(function (id) {
        var n = nodeById[id];
        if (n.kind !== "session") return;
        var d = n.detail || {};
        var dev = null;
        if (d.device_id) dev = "device:" + d.device_id;
        else if (n.device_id) dev = "device:" + n.device_id;
        var repo = sessionRepo[id] || (d.repository_id ? "repo:" + d.repository_id : null);
        if (!dev && d.workspace_id && wsByWorktree[d.workspace_id]) dev = wsByWorktree[d.workspace_id].from;
        var mid = d.member_id ? ("member:" + d.member_id) : null;
        if (!mid && dev && deviceMember[dev]) mid = deviceMember[dev];
        if (!dev && mid && repo && memberDevices[mid] && repoDevices[repo]) {
          // Fallback: device of that member that works on this repo.
          Object.keys(memberDevices[mid]).forEach(function (did) {
            if (!dev && repoDevices[repo][did]) dev = did;
          });
        }
        sessionDevice[id] = dev;
        sessionMember[id] = mid;
        if (mid) add(memberSessions, mid, id);
      });

      return {
        memberDevices: memberDevices, deviceMember: deviceMember, memberRepos: memberRepos,
        memberSessions: memberSessions, deviceRepos: deviceRepos, repoDevices: repoDevices,
        repoSessions: repoSessions, sessionRepo: sessionRepo, sessionDevice: sessionDevice,
        sessionMember: sessionMember, wsByWorktree: wsByWorktree, keys: keys,
      };
    }

    function nodeMemberId(id) {
      if (!idx || !id) return null;
      if (id.indexOf("member:") === 0) return id.slice(7);
      if (idx.deviceMember[id]) return idx.deviceMember[id].slice(7);
      if (idx.sessionMember[id]) return idx.sessionMember[id].slice(7);
      return null;
    }

    function edgeMemberId(e) {
      if (e.ownerMember !== undefined) return e.ownerMember; // aggregate edges precomputed
      if (e.kind === "owns") return nodeMemberId(e.from);
      if (e.kind === "workspace") return nodeMemberId(e.from);
      if (e.kind === "runs") return nodeMemberId(e.to); // session's owner, not shared repo's
      return null;
    }

    // ---- lineage (membership-exact) ------------------------------------
    function lineageForNode(id) {
      var nodes = new Set();
      var edges = new Set();
      var kind = id.indexOf("group:") === 0 ? "group" : (nodeById[id] ? nodeById[id].kind : null);
      if (!idx) return { nodes: nodes, edges: edges };

      function addEdge(e) { edges.add(e.id); }

      if (kind === "member") {
        nodes.add(id);
        var devs = Object.keys(idx.memberDevices[id] || {});
        devs.forEach(function (d) { nodes.add(d); });
        var repos = Object.keys(idx.memberRepos[id] || {});
        repos.forEach(function (r) { nodes.add(r); });
        var sss = Object.keys(idx.memberSessions[id] || {});
        sss.forEach(function (s) { nodes.add(s); });
        allEdges.forEach(function (e) {
          if (e.kind === "owns" && e.from === id && nodes.has(e.to)) addEdge(e);
          else if (e.kind === "workspace" && nodes.has(e.from) && nodes.has(e.to)) addEdge(e);
          // runs edge only when the session belongs to THIS member (shared repo safe):
          else if (e.kind === "runs" && nodes.has(e.from) && nodes.has(e.to)) addEdge(e);
        });
      } else if (kind === "device") {
        nodes.add(id);
        var mid = idx.deviceMember[id];
        var mId = mid;
        if (mId) {
          nodes.add(mId);
          allEdges.forEach(function (e) { if (e.kind === "owns" && e.from === mId && e.to === id) addEdge(e); });
        }
        var rList = Object.keys(idx.deviceRepos[id] || {});
        rList.forEach(function (r) { nodes.add(r); });
        // Sessions attributable to THIS device:
        var sList = [];
        Object.keys(idx.sessionDevice).forEach(function (sid) {
          if (idx.sessionDevice[sid] === id) sList.push(sid);
        });
        sList.forEach(function (s) { nodes.add(s); });
        allEdges.forEach(function (e) {
          if (e.kind === "workspace" && e.from === id) addEdge(e);
          else if (e.kind === "runs" && nodes.has(e.to) && rList.indexOf(e.from) >= 0) addEdge(e);
        });
      } else if (kind === "repository") {
        nodes.add(id);
        var devList = Object.keys(idx.repoDevices[id] || {});
        devList.forEach(function (d) {
          nodes.add(d);
          var mm = idx.deviceMember[d];
          if (mm) nodes.add(mm);
        });
        Object.keys(idx.repoSessions[id] || {}).forEach(function (s) { nodes.add(s); });
        allEdges.forEach(function (e) {
          if (e.kind === "workspace" && e.to === id) addEdge(e);
          else if (e.kind === "owns" && nodes.has(e.to) && devList.indexOf(e.to) >= 0) addEdge(e);
          else if (e.kind === "runs" && e.from === id) addEdge(e);
        });
      } else if (kind === "session") {
        nodes.add(id);
        var sRepo = idx.sessionRepo[id];
        var sDev = idx.sessionDevice[id];
        var sMid = idx.sessionMember[id];
        var sNode = nodeById[id] || {};
        var sDetail = sNode.detail || {};
        if (sRepo) {
          nodes.add(sRepo);
          allEdges.forEach(function (e) { if (e.kind === "runs" && e.to === id && e.from === sRepo) addEdge(e); });
        }
        if (sDev) {
          nodes.add(sDev);
          var matched = false;
          if (sDetail.workspace_id && idx.wsByWorktree[sDetail.workspace_id]) {
            var ws = idx.wsByWorktree[sDetail.workspace_id];
            if (ws.from === sDev) { edges.add(ws.edge.id); matched = true; }
          }
          if (!matched) {
            allEdges.forEach(function (e) {
              if (e.kind === "workspace" && e.from === sDev && e.to === sRepo && !matched) { addEdge(e); matched = true; }
            });
          }
        }
        if (sMid) {
          nodes.add(sMid);
          if (sDev) allEdges.forEach(function (e) { if (e.kind === "owns" && e.from === sMid && e.to === sDev) addEdge(e); });
        }
      } else if (kind === "group") {
        var meta = groupMeta[id];
        nodes.add(id);
        if (meta && meta.children && meta.children.length) {
          // Show direct related nodes of hidden children (compact fold card lineage):
          meta.children.forEach(function (cid) {
            if (!nodeById[cid]) return;
            nodes.add(cid);
            allEdges.forEach(function (e) {
              if ((e.from === cid || e.to === cid) && (e.kind === "runs" || e.kind === "workspace")) {
                if (nodeById[e.from] && nodeById[e.to]) { nodes.add(e.from); nodes.add(e.to); edges.add(e.id); }
              }
            });
          });
        }
        if (meta && meta.parentId) {
          var sub = lineageForNode(meta.parentId);
          sub.nodes.forEach(function (n) { nodes.add(n); });
          sub.edges.forEach(function (eid) { edges.add(eid); });
          edges.add("edge:agg:" + id);
        }
      }
      return { nodes: nodes, edges: edges };
    }

    function applyFocus(nextFocus) {
      focusState = nextFocus;
      if (!focusState) {
        stageEl.removeAttribute("data-focus");
        Object.keys(nodeEls).forEach(function (id) { nodeEls[id].removeAttribute("data-related"); });
        Object.keys(linkEls).forEach(function (id) { linkEls[id].removeAttribute("data-related"); });
        if (beams) refreshBeams();
        return;
      }
      stageEl.setAttribute("data-focus", "true");
      var nSet = new Set(focusState.nodes), eSet = new Set(focusState.edges);
      // Fold cards light up when they contain hidden items belonging to the focus path.
      Object.keys(groupMeta).forEach(function (gid) {
        var m = groupMeta[gid];
        var hasRelatedChild = m.children.some(function (cid) { return nSet.has(cid); });
        if (hasRelatedChild) {
          nSet.add(gid);
          eSet.add("edge:agg:" + gid);
          if (m.kind === "device") {
            // Its parent member -> group owns edge is already in eSet if member in focus.
          }
        }
      });
      Object.keys(nodeEls).forEach(function (id) {
        if (nSet.has(id)) nodeEls[id].setAttribute("data-related", "1");
        else nodeEls[id].removeAttribute("data-related");
      });
      Object.keys(linkEls).forEach(function (id) {
        if (eSet.has(id)) linkEls[id].setAttribute("data-related", "1");
        else linkEls[id].removeAttribute("data-related");
      });
      if (beams) refreshBeams();
    }

    // ---- filtering & columns -------------------------------------------
    function passesFilters(node) {
      if (filters.member && node.kind === "member" && node.id !== "member:" + filters.member) return false;
      if (filters.project && node.kind === "repository" && node.id !== "repo:" + filters.project) return false;
      if (filters.device && node.kind === "device" && node.id !== "device:" + filters.device) return false;
      if (filters.status && (node.kind === "device" || node.kind === "session") && node.status !== filters.status) return false;
      return true;
    }

    function computeVisibleSet() {
      if (!graph) return new Set();
      var any = !!(filters.member || filters.project || filters.device || filters.status);
      if (!any) return null;
      var keep = new Set();
      var queue = [];
      Object.keys(nodeById).forEach(function (id) {
        if (passesFilters(nodeById[id])) { keep.add(id); queue.push(id); }
      });
      while (queue.length) {
        var id = queue.pop();
        (edgesOut[id] || []).forEach(function (e) {
          if (!keep.has(e.to)) { keep.add(e.to); queue.push(e.to); }
        });
        if (nodeById[id] && nodeById[id].kind !== "member") {
          (edgesIn[id] || []).forEach(function (e) {
            if (!keep.has(e.from)) { keep.add(e.from); queue.push(e.from); }
          });
        }
      }
      // Keep member ancestors attached.
      Object.keys(nodeById).forEach(function (id) {
        var n = nodeById[id];
        if (n.kind === "device" && keep.has(id)) {
          var mid = idx.deviceMember[id] || (n.detail && n.detail.member_id ? "member:" + n.detail.member_id : null);
          if (mid) keep.add(mid);
        }
      });
      return keep;
    }

    function sortStable(kind, ids, targetOrder) {
      // Stability-first: preserve relative order of surviving items; insert new
      // items near their target (barycenter) position. Zero SSE churn.
      var prev = lastOrder[kind].filter(function (id) { return ids.indexOf(id) >= 0; });
      var prevSet = {};
      prev.forEach(function (id) { prevSet[id] = true; });
      var targetPos = {};
      targetOrder.forEach(function (id, i) { targetPos[id] = i; });
      var res = prev.slice();
      targetOrder.forEach(function (id) {
        if (prevSet[id]) return;
        var tp = targetPos[id];
        // Find insertion slot among existing items by comparing target ranks.
        var slot = res.length;
        for (var i = 0; i < res.length; i++) {
          var rp = targetPos[res[i]] !== undefined ? targetPos[res[i]] : i;
          if (tp < rp) { slot = i; break; }
        }
        res.splice(slot, 0, id);
      });
      lastOrder[kind] = res.slice();
      return res;
    }

    function foldList(items, kind, detailKey, limit) {
      var groups = {};
      var order = [];
      items.forEach(function (id) {
        var key = (nodeById[id].detail && nodeById[id].detail[detailKey]) || (idx.deviceMember[id] || "");
        if (!groups[key]) { groups[key] = []; order.push(key); }
        groups[key].push(id);
      });
      var out = [];
      order.forEach(function (key) {
        var list = groups[key];
        var parentId = kind === "device" ? "member:" + key : "repo:" + key;
        var gid = "group:" + kind + ":" + parentId;
        if (list.length <= limit || expanded[gid]) {
          if (list.length > limit && expanded[gid]) someExpanded = true;
          list.forEach(function (id) { out.push({ id: id, group: false }); });
          return;
        }
        list.slice(0, limit).forEach(function (id) { out.push({ id: id, group: false }); });
        var hiddenIds = list.slice(limit);
        foldCount += hiddenIds.length;
        groupNodes[gid] = {
          id: gid, kind: kind, label: "+" + hiddenIds.length,
          sublabel: kind === "session" ? "个会话已折叠" : "台设备已折叠",
          collapsedCount: hiddenIds.length, status: null, confidence: null,
        };
        groupMeta[gid] = { id: gid, kind: kind, parentId: parentId, children: hiddenIds };
        out.push({ id: gid, group: true });
      });
      return out;
    }

    function buildColumns() {
      groupNodes = {};
      groupMeta = {};
      foldCount = 0;
      someExpanded = false;
      var keep = computeVisibleSet();
      function ok(id) { return !keep || keep.has(id); }

      var members = [], devices = [], repos = [], sessions = [];
      Object.keys(nodeById).forEach(function (id) {
        var n = nodeById[id];
        if (!ok(id)) return;
        if (n.kind === "member") members.push(id);
        else if (n.kind === "device") devices.push(id);
        else if (n.kind === "repository") repos.push(id);
        else if (n.kind === "session") sessions.push(id);
      });
      members.sort(function (a, b) { return cmp(nodeById[a].label, nodeById[b].label) || cmp(a, b); });
      lastOrder.member = members;
      var mPos = {};
      members.forEach(function (m, i) { mPos[m] = i; });

      // Devices: grouped under their member's column position so owns edges don't cross.
      var devicesSorted = devices.slice().sort(function (a, b) {
        var ma = mPos[idx.deviceMember[a]] !== undefined ? mPos[idx.deviceMember[a]] : 999;
        var mb = mPos[idx.deviceMember[b]] !== undefined ? mPos[idx.deviceMember[b]] : 999;
        if (ma !== mb) return ma - mb;
        return cmp(nodeById[a].label, nodeById[b].label) || cmp(a, b);
      });

      // Repositories: barycenter of connected members -> fewer crossings.
      function repoBary(r) {
        var ms = [];
        Object.keys(idx.repoDevices[r] || {}).forEach(function (d) {
          var m = idx.deviceMember[d];
          if (m && mPos[m] !== undefined) ms.push(mPos[m]);
        });
        if (!ms.length) return 1e6;
        ms.sort(function (a, b) { return a - b; });
        return ms.reduce(function (a, b) { return a + b; }, 0) / ms.length;
      }
      var reposSorted = repos.slice().sort(function (a, b) {
        var ba = repoBary(a), bb = repoBary(b);
        if (ba !== bb) return ba - bb;
        return cmp(nodeById[a].label, nodeById[b].label) || cmp(a, b);
      });
      var reposOrdered = sortStable("repository", repos, reposSorted);
      lastOrder.repository = reposOrdered.slice();
      var rPos = {};
      reposOrdered.forEach(function (r, i) { rPos[r] = i; });

      // Sessions: barycenter over their repository and owning device positions.
      var dPos = {};
      // Device order hints from member order + device label (stable before devicesOrdered):
      devicesSorted.forEach(function (d, i) { dPos[d] = i; });
      function sessionRank(s) {
        var r = idx.sessionRepo[s];
        var rp = r && rPos[r] !== undefined ? rPos[r] : 999;
        var om = idx.sessionMember[s] || "";
        var mp = om && mPos[om] !== undefined ? mPos[om] : 999;
        var d = idx.sessionDevice[s];
        var dp = d && dPos[d] !== undefined ? dPos[d] : 9999;
        // Primary: repository position; secondary: owning member position; tertiary: device position.
        return [rp, mp, dp];
      }
      // Active sessions first (Token Monitor surfaces live sessions), then rank by
      // repo -> owning member -> device to keep same-color runs non-crossing.
      var sessionsSorted = sortStable("session", sessions, sessions.slice().sort(function (a, b) {
        var sa = nodeById[a].status === "active" ? 0 : 1;
        var sb = nodeById[b].status === "active" ? 0 : 1;
        if (sa !== sb) return sa - sb;
        var ra = sessionRank(a), rb = sessionRank(b);
        for (var i = 0; i < 3; i++) if (ra[i] !== rb[i]) return ra[i] - rb[i];
        return cmp(nodeById[a].label, nodeById[b].label) || cmp(a, b);
      }));
      // sortStable already updates lastOrder.session for us.

      var devicesOrdered = sortStable("device", devices, devicesSorted);
      lastOrder.device = devicesOrdered.slice();
      var sessionsOrdered = sessionsSorted;
      // lastOrder.session already maintained by sortStable above.

      // Fit-to-height column cap computed from the scroll viewport height.
      var availH = (scrollEl && scrollEl.clientHeight) || 470;
      var cap = Math.max(3, Math.min(16, Math.floor((availH - 76) / 58)));
      lastCap = cap;

      function columnCap(baseList, kind, labelRest, extraItems) {
        // baseList: per-parent folded items ({id, group}) OR plain id objects.
        // If expandAll quota allows more, show more items (user scrolls vertically).
        var effCap = colQuota[kind] > cap ? colQuota[kind] : cap;
        // Record expanded state BEFORE the early return: when everything fits
        // after expanding, the list is returned untouched — the collapse button
        // must still stay visible (foldCount is 0 in that case).
        someExpanded = someExpanded || (effCap > cap);
        if (baseList.length <= effCap) return baseList;
        var keepN = Math.max(1, effCap - 1);
        var keep = baseList.slice(0, keepN);
        // Collect concrete hidden items (skipping items already represented by kept fold cards).
        var keepIds = {};
        keep.forEach(function (it) { keepIds[it.id] = true; });
        Object.keys(groupMeta).forEach(function (gid) {
          if (gid.indexOf("group:" + kind + ":") === 0 && !keepIds[gid]) {
            if (groupNodes[gid]) foldCount -= groupNodes[gid].collapsedCount;
            delete groupNodes[gid];
            delete groupMeta[gid];
          }
        });
        var hidden = [];
        (extraItems || baseList.map(function (it) { return it.id; })).forEach(function (id) {
          if (keepIds[id]) return;
          var represented = false;
          Object.keys(groupMeta).forEach(function (gid) {
            var gm = groupMeta[gid];
            if (gm && gm.children.indexOf(id) >= 0) represented = true;
          });
          if (!represented && hidden.indexOf(id) < 0) hidden.push(id);
        });
        if (hidden.length) {
          foldCount += hidden.length;
          var gid = "group:col:" + kind;
          groupNodes[gid] = { id: gid, kind: kind, label: "+" + hidden.length, sublabel: labelRest + "已折叠 · 点击展开更多", collapsedCount: hidden.length, status: null, confidence: null };
          groupMeta[gid] = { id: gid, kind: kind, parentId: null, children: hidden, colFold: true };
          keep.push({ id: gid, group: true });
        }
        return keep;
      }

      var colDefs = [
        { kind: "member", items: columnCap(members.map(function (id) { return { id: id, group: false }; }), "member", "位成员") },
        { kind: "device", items: columnCap(foldList(devicesOrdered, "device", "member_id", DEVICE_FOLD), "device", "台设备", devicesOrdered) },
        { kind: "repository", items: columnCap(reposOrdered.map(function (id) { return { id: id, group: false }; }), "repository", "个项目") },
        { kind: "session", items: columnCap(foldList(sessionsOrdered, "session", "repository_id", SESSION_FOLD), "session", "个会话", sessionsOrdered) },
      ];
      // Note foldList keys sessions by repository_id; keep them ordered by session order.
      visibleIds = [];
      colDefs.forEach(function (c) {
        colItems[c.kind] = c.items;
        c.items.forEach(function (it) { visibleIds.push(it.id); });
      });

      var hidden = {};
      Object.keys(groupMeta).forEach(function (gid) {
        groupMeta[gid].children.forEach(function (cid) { hidden[cid] = true; });
      });
      var visibleSet = {};
      visibleIds.forEach(function (id) { visibleSet[id] = true; });
      var visEdgeIds = [];
      allEdges.forEach(function (e) {
        if (hidden[e.from] || hidden[e.to]) return;
        if (visibleSet[e.from] && visibleSet[e.to]) visEdgeIds.push(e.id);
      });
      visEdgeIdsMap = {};
      visEdgeIds.forEach(function (id) { visEdgeIdsMap[id] = true; });

      // Aggregate edges parent -> fold card (only for per-parent folds with visible parent).
      aggEdges = [];
      Object.keys(groupMeta).forEach(function (gid) {
        var m = groupMeta[gid];
        if (!m.parentId || !visibleSet[m.parentId]) return;
        var owners = {};
        m.children.forEach(function (cid) {
          var om = m.kind === "device" ? nodeMemberId(m.parentId) : nodeMemberId(cid);
          if (om) owners[om] = true;
        });
        var oKeys = Object.keys(owners);
        var ownerMember = oKeys.length === 1 ? oKeys[0] : null;
        var active = m.children.some(function (cid) {
          return (edgesIn[cid] || []).concat(edgesOut[cid] || []).some(function (e) { return e.active; });
        });
        aggEdges.push({
          id: "edge:agg:" + gid, from: m.parentId, to: gid,
          kind: m.kind === "device" ? "owns" : "runs",
          active: active, confidence: null, aggregate: true,
          ownerMember: ownerMember,
          detail: { source: m.kind === "session" ? "session-cli" : null },
        });
      });
    }
    var visEdgeIdsMap = {};
    var aggEdges = [];

    // ---- DOM -----------------------------------------------------------
    function nodeHtml(n) {
      var kind = n.kind;
      var om = n.group ? null : (nodeMemberId(n.id));
      var color = om ? memberColor(om) : NEUTRAL;
      var rgb = hexToRgbTuple(color);
      var cls = "fg-node fg-" + kind;
      var active = n.status === "working" || n.status === "active";
      if (active) cls += " is-active";
      if (n.status) cls += " fg-status-" + n.status;
      if (n.collapsedCount) cls += " fg-fold";
      if (selectedId === n.id) cls += " fg-selected";
      if (n.confidence === "stale") cls += " fg-stale";

      var iconHtml = "";
      if (kind === "session" && !n.group) {
        iconHtml = '<span class="fg-tool">' + toolIconHtml(n.source || (n.detail && n.detail.source)) + "</span>";
      } else {
        iconHtml = '<span class="fg-dot" aria-hidden="true"></span>';
      }
      var rightHtml = "";
      if (n.collapsedCount) rightHtml = '<span class="fg-num">+' + n.collapsedCount + "</span>";
      else if (kind === "member" && n.detail && n.detail.open_sessions) rightHtml = '<span class="fg-num">' + n.detail.open_sessions + "</span>";
      else if (kind === "repository" && n.detail && n.detail.open_sessions) rightHtml = '<span class="fg-num">' + n.detail.open_sessions + "</span>";
      else if (kind === "session" && n.status) rightHtml = '<span class="fg-state fg-state-' + n.status + '">' + esc(statusLabel(n.status)) + "</span>";

      var sub = n.sublabel || "";
      if (kind === "session" && !n.group) {
        var br = n.detail && n.detail.branch;
        if (br) sub = br;
        else sub = toolLabel(n.source || (n.detail && n.detail.source));
      }

      var html =
        '<div class="fg-line1">' + iconHtml + '<span class="fg-title">' + esc(n.label || "") + "</span>" + rightHtml + "</div>" +
        '<div class="fg-sub">' + esc(sub) + "</div>";
      var el = document.createElement("div");
      el.className = cls;
      el.style.setProperty("--node-rgb", rgb);
      el.style.setProperty("--node-color", color);
      el.setAttribute("data-node-id", n.id);
      el.setAttribute("data-kind", kind);
      el.setAttribute("role", "listitem");
      el.tabIndex = 0;
      el.setAttribute("aria-label", (n.label || n.id) + "，" + statusLabel(n.status || (n.collapsedCount ? "折叠" : "")));
      el.innerHTML = html;
      return el;
    }

    var selectedId = null;

    function syncNode(id, force) {
      var data = groupNodes[id] || nodeById[id];
      if (!data) return null;
      var cur = nodeEls[id];
      var sig = (data.label || "") + "|" + (data.sublabel || "") + "|" + (data.status || "") + "|" + (data.collapsedCount || 0)
        + "|" + (data.source || "") + "|" + (data.detail && data.detail.branch || "") + "|" + (data.detail && data.detail.open_sessions || 0);
      if (!cur) {
        cur = nodeHtml(data);
        cur._sig = sig;
        nodeEls[id] = cur;
      } else if (cur._sig !== sig) {
        // Update content without destroying element identity (FLIP works).
        var cls = "fg-node fg-" + data.kind;
        var active = data.status === "working" || data.status === "active";
        if (active) cls += " is-active";
        if (data.status) cls += " fg-status-" + data.status;
        if (data.collapsedCount) cls += " fg-fold";
        if (selectedId === id) cls += " fg-selected";
        if (data.confidence === "stale") cls += " fg-stale";
        cur.className = cls;
        var html =
          '<div class="fg-line1">' +
          (data.kind === "session" && !data.collapsedCount ? '<span class="fg-tool">' + toolIconHtml(data.source || (data.detail && data.detail.source)) + "</span>" : '<span class="fg-dot" aria-hidden="true"></span>') +
          '<span class="fg-title">' + esc(data.label || "") + "</span>" +
          (data.collapsedCount ? '<span class="fg-num">+' + data.collapsedCount + "</span>"
            : (data.kind === "member" || data.kind === "repository") && data.detail && data.detail.open_sessions ? '<span class="fg-num">' + data.detail.open_sessions + "</span>"
              : data.kind === "session" && data.status ? '<span class="fg-state fg-state-' + data.status + '">' + esc(statusLabel(data.status)) + "</span>" : "") +
          "</div>";
        var sub = data.sublabel || "";
        if (data.kind === "session" && !data.collapsedCount) sub = (data.detail && data.detail.branch) || toolLabel(data.source || (data.detail && data.detail.source));
        html += '<div class="fg-sub">' + esc(sub) + "</div>";
        cur.innerHTML = html;
        cur._sig = sig;
      }
      if (selectedId === id) cur.classList.add("fg-selected");
      else cur.classList.remove("fg-selected");
      void force;
      return cur;
    }

    function reconcileList(listEl, wanted) {
      var wantSet = new Set(wanted);
      // Remove stale children no longer in the desired list FIRST.
      var stale = false;
      Array.prototype.slice.call(listEl.childNodes).forEach(function (n) {
        if (!wantSet.has(n)) { n.remove(); stale = true; }
      });
      var cur = Array.prototype.slice.call(listEl.childNodes);
      var same = cur.length === wanted.length;
      if (same) {
        for (var i = 0; i < wanted.length; i++) if (cur[i] !== wanted[i]) { same = false; break; }
      }
      if (same && !stale) return false;
      for (var j = 0; j < wanted.length; j++) {
        // appendChild in order places each wanted node at its exact position.
        listEl.appendChild(wanted[j]);
      }
      return true;
    }

    function renderColumnsDom() {
      if (graph) buildColumns();
      var prevPos = captureRects();
      var leaving = [];
      Object.keys(nodeEls).forEach(function (id) {
        var el = nodeEls[id];
        if (el && !el.parentNode) leaving.push(el);
      });

      COLS.forEach(function (kind) {
        var listEl = colEls[kind].list;
        var wanted = [];
        colItems[kind].forEach(function (it) {
          var el = syncNode(it.id, false);
          if (el) wanted.push(el);
        });
        colEls[kind].nEl.textContent = String(wanted.length);
        reconcileList(listEl, wanted);
      });

      Object.keys(nodeEls).forEach(function (id) {
        var el = nodeEls[id];
        if (el && !el.parentNode) {
          if (!reduceMotion() && !document.hidden) leaving.push(el);
          else { el.remove(); delete nodeEls[id]; }
        }
      });
      // Drop references to detached nodes.
      Object.keys(nodeEls).forEach(function (id) {
        if (!nodeEls[id].parentNode) delete nodeEls[id];
      });

      var total = visibleIds.length;
      emptyEl.hidden = total > 0;
      countEl.textContent = total + " 节点";
      updateFoldButton();
      if (focusState) applyFocus(focusState);
      scheduleMeasure();
      playFlip(prevPos, leaving);
    }

    function updateFoldButton() {
      if (foldCount > 0) {
        foldBtn.hidden = false;
        foldBtn.setAttribute("data-act", "expand-all");
        foldBtn.textContent = someExpanded ? "展开更多" : "展开全部";
      } else {
        foldBtn.hidden = true;
      }
      if (collapseBtn) collapseBtn.hidden = !(someExpanded || Object.keys(expanded).length > 0);
    }

    // ---- FLIP (ported from Token Monitor captureListSnapshot/animateListSnapshot) ----
    function captureRects() {
      var spaceRect = spaceEl.getBoundingClientRect();
      var map = {};
      Object.keys(nodeEls).forEach(function (id) {
        var el = nodeEls[id];
        if (!el || !el.parentNode) return;
        var r = el.getBoundingClientRect();
        if (r.height > 0) map[id] = { left: r.left - spaceRect.left, top: r.top - spaceRect.top, width: r.width, height: r.height };
      });
      return map;
    }

    function playFlip(prev, leaving) {
      if (reduceMotion() || document.hidden || !graph || flipFresh) { flipFresh = false; return; }
      var enteredByCol = {};
      var animated = false;
      Object.keys(nodeEls).forEach(function (id) {
        var el = nodeEls[id];
        if (!el || !el.parentNode) return;
        var r = el.getBoundingClientRect();
        var spaceRect = spaceEl.getBoundingClientRect();
        var p = prev[id];
        if (p) {
          var dy = p.top - (r.top - spaceRect.top);
          var dx = p.left - (r.left - spaceRect.left);
          if (Math.abs(dy) >= 0.5 || Math.abs(dx) >= 0.5) {
            el.getAnimations().forEach(function (a) { a.cancel(); });
            el.animate(
              [{ transform: "translate(" + dx.toFixed(1) + "px," + dy.toFixed(1) + "px)" }, { transform: "none" }],
              { duration: FLIP_MS, easing: FLIP_EASE, fill: "backwards" }
            );
            animated = true;
          }
        } else {
          var col = el.getAttribute("data-kind");
          var idxIn = enteredByCol[col] || 0;
          enteredByCol[col] = idxIn + 1;
          el.animate([{ opacity: 0 }], { duration: 160, delay: 60 + Math.min(idxIn, 6) * 20, easing: FLIP_EASE, fill: "backwards" });
          animated = true;
        }
      });
      // Removed cards fade out in place (position absolute snapshot).
      var seenLeave = new Set();
      leaving.forEach(function (oldEl) {
        if (!oldEl || seenLeave.has(oldEl) || oldEl.classList.contains("fg-leaving")) return;
        seenLeave.add(oldEl);
        var p = prev[oldEl.getAttribute("data-node-id")];
        if (p && oldEl.isConnected === false) {
          // Snapshot ghost appended to spaceEl:
          var ghost = document.createElement("div");
          ghost.className = oldEl.className + " fg-leaving";
          ghost.style.cssText = "position:absolute;left:" + p.left + "px;top:" + p.top + "px;width:" + p.width + "px;height:" + p.height + "px;margin:0;pointer-events:none;z-index:1;opacity:.8;";
          ghost.innerHTML = oldEl.innerHTML;
          spaceEl.appendChild(ghost);
          ghost.animate([{ opacity: 0.8 }, { opacity: 0 }], { duration: 110, easing: "ease-out", fill: "forwards" })
            .finished.then(function () { ghost.remove(); }, function () { ghost.remove(); });
        }
      });
      if (animated) {
        followUntil = performance.now() + FLIP_MS + 80;
        scheduleMeasure();
      }
    }
    var flipFresh = true;

    // ---- edges & ports --------------------------------------------------
    function visibleEdges() {
      var out = [];
      allEdges.forEach(function (e) { if (visEdgeIdsMap[e.id]) out.push(e); });
      aggEdges.forEach(function (e) {
        if (positions[e.from] && positions[e.to]) out.push(e);
      });
      return out;
    }

    function measureAndDraw() {
      if (!graph) return;
      var spaceW = spaceEl.clientWidth;
      var spaceH = spaceEl.offsetHeight;
      // Grid fills at least the visible viewport height so columns center.
      var scrollH = scrollEl.clientHeight;
      gridEl.style.minHeight = Math.max(scrollH, 260) + "px";
      spaceH = spaceEl.offsetHeight;

      positions = {};
      var rectsById = {};
      visibleIds.forEach(function (id) {
        var el = nodeEls[id];
        if (!el || !el.parentNode) return;
        var r = el.getBoundingClientRect();
        var sx = scrollEl.scrollLeft, sy = scrollEl.scrollTop;
        var sRect = spaceEl.getBoundingClientRect();
        // Rect relative to spaceEl content (scroll-independent):
        var x = (r.left - sRect.left) + sx;
        var y = (r.top - sRect.top) + sy;
        positions[id] = { x: x, y: y, w: r.width, h: r.height };
        rectsById[id] = positions[id];
      });

      layoutW = spaceW;
      layoutH = Math.max(spaceH, scrollH, 260);
      svg.setAttribute("viewBox", "0 0 " + layoutW.toFixed(1) + " " + layoutH.toFixed(1));
      svg.setAttribute("width", layoutW);
      svg.setAttribute("height", layoutH);
      svg.style.height = layoutH + "px";
      canvas.style.width = layoutW + "px";
      canvas.style.height = layoutH + "px";

      drawLinks();
      refreshBeams();

      if (performance.now() < followUntil) {
        scheduleMeasureFollow();
      }
    }
    var lastCap = 6;
    function capSize() { return lastCap || 6; }
    var layoutW = 900, layoutH = 400;
    var measureFollowQueued = false;
    function scheduleMeasureFollow() {
      if (measureFollowQueued) return;
      measureFollowQueued = true;
      requestAnimationFrame(function () {
        measureFollowQueued = false;
        if (graph) {
          // Skip resetting grid minHeight every frame; just recompute positions.
          var sRect = spaceEl.getBoundingClientRect();
          var sx = scrollEl.scrollLeft, sy = scrollEl.scrollTop;
          positions = {};
          visibleIds.forEach(function (id) {
            var el = nodeEls[id];
            if (!el || !el.parentNode) return;
            var r = el.getBoundingClientRect();
            positions[id] = { x: (r.left - sRect.left) + sx, y: (r.top - sRect.top) + sy, w: r.width, h: r.height };
          });
          layoutH = Math.max(spaceEl.offsetHeight, scrollEl.clientHeight, 260);
          svg.setAttribute("height", layoutH);
          drawLinks();
          refreshBeams();
        }
        if (performance.now() < followUntil) scheduleMeasureFollow();
      });
    }

    function scheduleMeasure() {
      if (measureQueued) return;
      measureQueued = true;
      requestAnimationFrame(function () {
        measureQueued = false;
        measureAndDraw();
      });
    }

    // Compute ports with per-node fan-out so multiple links never overlap,
    // and build cubic bezier with Token Monitor's exact control offsets.
    function computePorts(edges) {
      var inByNode = {}, outByNode = {};
      edges.forEach(function (e) {
        (inByNode[e.to] = inByNode[e.to] || []).push(e);
        (outByNode[e.from] = outByNode[e.from] || []).push(e);
      });
      var portOffset = {}; // edge.id -> {o1, o2}
      function assign(list, otherKey) {
        var byNode = list;
        Object.keys(byNode).forEach(function (nid) {
          var arr = byNode[nid];
          if (arr.length <= 1) {
            if (arr.length === 1) portOffset[arr[0].id][nid === arr[0].to ? "o2" : "o1"] = 0;
            return;
          }
          arr.sort(function (a, b) {
            var ya = positions[a[otherKey]] ? positions[a[otherKey]].y : 0;
            var yb = positions[b[otherKey]] ? positions[b[otherKey]].y : 0;
            return (ya - yb) || cmp(a.id, b.id);
          });
          var nodeH = positions[nid] ? positions[nid].h : 50;
          var span = Math.max(0, Math.min(nodeH - 14, (arr.length - 1) * 8));
          arr.forEach(function (e, i) {
            var off = arr.length === 1 ? 0 : -span / 2 + (span * i) / (arr.length - 1);
            if (nid === e.to) portOffset[e.id].o2 = off; else portOffset[e.id].o1 = off;
          });
        });
      }
      Object.keys(inByNode).forEach(function (nid) {
        (inByNode[nid] || []).forEach(function (e) { portOffset[e.id] = portOffset[e.id] || {}; });
      });
      assign(inByNode, "from");
      // Ensure o1 defaults exist:
      Object.keys(outByNode).forEach(function (nid) {
        (outByNode[nid] || []).forEach(function (e) { portOffset[e.id] = portOffset[e.id] || {}; });
      });
      assign(outByNode, "to");

      ports = {};
      edges.forEach(function (e) {
        var a = positions[e.from], b = positions[e.to];
        if (!a || !b) return;
        var p = portOffset[e.id] || {};
        var p1 = { x: a.x + a.w, y: a.y + a.h / 2 + (p.o1 || 0) };
        var p2 = { x: b.x, y: b.y + b.h / 2 + (p.o2 || 0) };
        ports[e.id] = { p1: p1, p2: p2 };
      });
    }

    function pathD(p1, p2) {
      var dx = Math.max(24, (p2.x - p1.x) * 0.48);
      return "M" + p1.x.toFixed(1) + "," + p1.y.toFixed(1) + " C" + (p1.x + dx).toFixed(1) + "," + p1.y.toFixed(1) + " " + (p2.x - dx).toFixed(1) + "," + p2.y.toFixed(1) + " " + p2.x.toFixed(1) + "," + p2.y.toFixed(1);
    }

    function linkHtml(e) {
      var NS = "http://www.w3.org/2000/svg";
      var g = document.createElementNS(NS, "g");
      g.setAttribute("class", "fg-link");
      g.setAttribute("data-edge-id", e.id);
      var hit = document.createElementNS(NS, "path");
      hit.setAttribute("class", "fg-rail-hit");
      hit.setAttribute("fill", "none");
      var rail = document.createElementNS(NS, "path");
      rail.setAttribute("class", "fg-rail");
      rail.setAttribute("fill", "none");
      var c1 = document.createElementNS(NS, "circle");
      c1.setAttribute("class", "fg-port");
      c1.setAttribute("r", "2.75");
      var c2 = document.createElementNS(NS, "circle");
      c2.setAttribute("class", "fg-port");
      c2.setAttribute("r", "2.75");
      g.appendChild(hit);
      g.appendChild(rail);
      g.appendChild(c1);
      g.appendChild(c2);
      return g;
    }

    function drawLinks() {
      var edges = visibleEdges();
      computePorts(edges);
      var seen = {};
      edges.forEach(function (e) {
        var pp = ports[e.id];
        if (!pp) return;
        seen[e.id] = true;
        var g = linkEls[e.id];
        var created = false;
        if (!g) {
          g = linkHtml(e);
          svg.appendChild(g);
          linkEls[e.id] = g;
          created = true;
        }
        var stroke = e.aggregate && !e.ownerMember ? NEUTRAL : memberColor(edgeMemberId(e));
        var path = g.children[1];
        var d = pathD(pp.p1, pp.p2);
        if (path.getAttribute("d") !== d) path.setAttribute("d", d);
        var hit = g.children[0];
        if (hit.getAttribute("d") !== d) hit.setAttribute("d", d);
        path.style.stroke = stroke;
        var c1 = g.children[2], c2 = g.children[3];
        c1.setAttribute("cx", pp.p1.x.toFixed(1));
        c1.setAttribute("cy", pp.p1.y.toFixed(1));
        c2.setAttribute("cx", pp.p2.x.toFixed(1));
        c2.setAttribute("cy", pp.p2.y.toFixed(1));
        c1.setAttribute("fill", stroke);
        c2.setAttribute("fill", stroke);
        var cls = "fg-rail" + (e.aggregate ? " is-agg" : "") + (e.active ? " is-active" : "");
        if (path.getAttribute("class") !== cls) path.setAttribute("class", cls);
        void created;
      });
      Object.keys(linkEls).forEach(function (id) {
        if (!seen[id]) { linkEls[id].remove(); delete linkEls[id]; }
      });
      if (focusState) applyFocus(focusState);
    }

    function refreshBeams() {
      if (!beams) return;
      if (reduceMotion()) {
        beams.update([], { width: layoutW, height: layoutH, durationMs: TOPO_DUR, dark: isDark() });
        return;
      }
      var list = [];
      visibleEdges().forEach(function (e) {
        if (!e.active) return;
        var pp = ports[e.id];
        if (!pp) return;
        var om = edgeMemberId(e);
        var color = om ? memberColor(om) : "#73BDF5";
        list.push({
          id: e.id, p1: pp.p1, p2: pp.p2,
          color: color,
          width: 1.5,
          rate: 0, // 无真实 token 速率：只表达活跃状态，不伪造 tok/s
          delay: HOP_DELAY[e.kind] || 0.62, // Token Monitor hop 时钟
        });
      });
      beams.update(list, { width: layoutW, height: layoutH, durationMs: TOPO_DUR, dark: isDark(), dpr: window.devicePixelRatio || 1 });
    }

    // ---- tooltip --------------------------------------------------------
    function tooltipHtml(n) {
      var kind = n.kind;
      var d = n.detail || {};
      var om = nodeMemberId(n.id);
      var color = om ? memberColor(om) : NEUTRAL;
      var head = esc(n.label || "");
      var meta = "";
      var stats = "";
      var detailRows = "";
      // F-line reserved usage metrics (rendered ONLY if real data exists):
      var u = (n.usage && typeof n.usage === "object") ? n.usage : null;
      var hasUsage = !!(u && (u.tokens > 0 || u.live_tok_per_sec > 0));

      if (kind === "member") {
        var mid = n.id.slice(7);
        var projCount = idx ? Object.keys(idx.memberRepos[n.id] || {}).length : 0;
        var devCount = idx ? Object.keys(idx.memberDevices[n.id] || {}).length : (d.devices || 0);
        var st = statusLabel(n.status || "offline");
        meta = st + " · @" + esc((n.sublabel || "").replace(/^@/, "") || head);
        stats = '<div class="fg-tt-stats">' +
          '<span><b>' + devCount + '</b> 设备</span><span><b>' + projCount + '</b> 项目</span><span><b>' + (d.open_sessions || 0) + '</b> 开放会话</span></div>';
        void mid;
      } else if (kind === "device") {
        meta = (n.sublabel || "") + " · " + statusLabel(n.status || "offline") + (d.paused ? " · 已暂停" : "");
        var repos = idx ? Object.keys(idx.deviceRepos[n.id] || {}).map(function (r) { return nodeById[r] ? nodeById[r].label : r; }) : [];
        detailRows = '<div class="fg-tt-sec">关联项目 · ' + repos.length + "</div>" +
          '<div class="fg-tt-tags">' + (repos.slice(0, 5).map(function (r) { return '<span>' + esc(r) + "</span>"; }).join("") || '<em>暂无</em>') + (repos.length > 5 ? "<i>+" + (repos.length - 5) + "</i>" : "") + "</div>";
        var mName = d.member_id && nodeById["member:" + d.member_id] ? nodeById["member:" + d.member_id].label : null;
        if (mName) meta += " · 属于 " + mName;
      } else if (kind === "repository") {
        var memberCount = d.active_members || 0;
        var mems = idx ? Object.keys(idx.repoDevices[n.id] || {}).map(function (dv) { var mm = idx.deviceMember[dv]; return mm && nodeById[mm]; }).filter(Boolean) : [];
        var uniq = [];
        mems.forEach(function (m) { if (uniq.indexOf(m) < 0) uniq.push(m); });
        meta = (memberCount || uniq.length) + " 位协作成员 · " + (d.active_workspaces || 0) + " 个工作树 · " + (d.open_sessions || 0) + " 个开放会话";
        detailRows = '<div class="fg-tt-sec">协作成员</div><div class="fg-tt-mems">' +
          uniq.slice(0, 5).map(function (m) {
            var c = memberColor(nodeMemberId(m.id));
            return '<span><i style="background:' + c + '"></i>' + esc(m.label) + "</span>";
          }).join("") + "</div>";
        void stats;
      } else if (kind === "session") {
        meta = toolLabel(d.source || n.source) + " · " + statusLabel(n.status);
        var br = d.branch || "—";
        var devName = d.device_id && nodeById["device:" + d.device_id] ? nodeById["device:" + d.device_id].label : (n.sublabel || "");
        detailRows = '<div class="fg-tt-kv"><span>分支</span><b>' + esc(br) + "</b></div>" +
          (devName ? '<div class="fg-tt-kv"><span>设备</span><b>' + esc(devName) + "</b></div>" : "") +
          '<div class="fg-tt-kv"><span>更新</span><b>' + esc(fmtAgo(d.updated_at)) + "</b></div>";
      }
      var usageHtml = "";
      if (hasUsage) {
        // Reserved for dev-line F: only shown when real telemetry exists.
        usageHtml = '<div class="fg-tt-usage"><b>' + esc(Math.round(u.tokens || 0)) + '</b> tokens' +
          (u.cost != null ? " · ¥" + esc(u.cost) : "") +
          (u.live_tok_per_sec ? " · " + esc(Math.round(u.live_tok_per_sec)) + " tok/s" : "") + "</div>";
      }
      return '<div class="fg-tt"><div class="fg-tt-head"><i style="background:' + color + '"></i><span>' + head + "</span></div>" +
        (meta ? '<div class="fg-tt-meta">' + esc(meta) + "</div>" : "") +
        stats + detailRows + usageHtml + "</div>";
    }

    function showTooltipFor(id) {
      var n = nodeById[id] || groupNodes[id];
      var el = nodeEls[id];
      if (!n || !el) return hideTooltip();
      tipEl.innerHTML = tooltipHtml(n);
      tipEl.hidden = false;
      positionTooltip(el);
    }

    function positionTooltip(anchorEl) {
      var r = anchorEl.getBoundingClientRect();
      var tipRect = tipEl.getBoundingClientRect();
      var w = tipRect.width || 240, h = tipRect.height || 80;
      var winW = window.innerWidth || 1000, winH = window.innerHeight || 800;
      var anchorX = r.left + r.width / 2;
      var x = Math.max(10, Math.min(winW - w - 10, anchorX - w / 2));
      var stageTop = stageEl.getBoundingClientRect().top;
      var aboveY = r.top - 10 - h;
      var y = aboveY >= Math.max(8, stageTop + 4) ? aboveY : Math.min(winH - h - 8, r.bottom + 10);
      tipEl.style.transform = "translate3d(" + Math.round(x) + "px," + Math.round(y) + "px,0)";
    }

    function hideTooltip() {
      if (!tipEl.hidden) tipEl.hidden = true;
    }

    // ---- interaction ----------------------------------------------------
    function onNodeEnter(id) {
      if (!nodeById[id] && !groupNodes[id]) return;
      var lf = lineageForNode(id);
      applyFocus({ nodes: lf.nodes, edges: lf.edges });
      showTooltipFor(id);
    }
    function onNodeLeave() {
      applyFocus(null);
      hideTooltip();
    }

    root.addEventListener("pointerover", function (ev) {
      var linkG = ev.target.closest ? ev.target.closest(".fg-link") : null;
      if (linkG) {
        // Links are behind cards; highlight path of its owner member (or edge endpoints).
        var e = edgeById[linkG.getAttribute("data-edge-id")] || null;
        if (e) {
          var lf = e.kind === "workspace" ? lineageForNode(e.from) : lineageForNode(e.to);
          lf.nodes.add(e.from); lf.nodes.add(e.to);
          applyFocus({ nodes: lf.nodes, edges: lf.edges });
          if (focusState) focusState.edges.add(e.id);
          Object.keys(linkEls).forEach(function (id) {
            if (focusState.edges.has(id)) linkEls[id].setAttribute("data-related", "1");
          });
          hideTooltip();
        }
        return;
      }
      var n = ev.target.closest ? ev.target.closest(".fg-node") : null;
      if (n) {
        var id = n.getAttribute("data-node-id");
        if (!focusState || focusState.hoverNodeId !== id) {
          onNodeEnter(id);
          if (focusState) focusState.hoverNodeId = id;
        }
      }
    });

    root.addEventListener("pointerout", function (ev) {
      var to = ev.relatedTarget;
      if (to && root.contains(to)) {
        // Moving between two nodes handled by pointerover of the new node.
        var fromNode = ev.target.closest ? ev.target.closest(".fg-node") : null;
        var toNode = to.closest ? to.closest(".fg-node") : null;
        if (fromNode && fromNode !== toNode) { applyFocus(null); hideTooltip(); }
        if (!fromNode && !toNode) { applyFocus(null); hideTooltip(); }
        return;
      }
      applyFocus(null);
      hideTooltip();
    });

    scrollEl.addEventListener("scroll", function () {
      if (tipEl.hidden) return;
      var f = focusState && focusState.hoverNodeId;
      if (f && nodeEls[f]) positionTooltip(nodeEls[f]);
      else hideTooltip();
    }, { passive: true });

    function activateNode(id) {
      if (id.indexOf("group:col:") === 0) {
        var ck = id.slice("group:col:".length);
        colQuota[ck] = Math.min(Math.max(capSize(), colQuota[ck] || 0) + 16, 60);
        renderColumnsDom();
        return;
      }
      if (id.indexOf("group:") === 0) {
        expanded[id] = !expanded[id];
        renderColumnsDom();
        return;
      }
      selectedId = id === selectedId ? null : id;
      renderColumnsDom();
      onSelect(selectedId ? nodeById[selectedId] : null);
    }

    root.addEventListener("click", function (ev) {
      var btn = ev.target.closest ? ev.target.closest("[data-act]") : null;
      if (btn) {
        var act = btn.getAttribute("data-act");
        if (act === "expand-all") {
          ["member", "device", "repository", "session"].forEach(function (k) {
            var current = Math.max(capSize(), colQuota[k] || 0);
            colQuota[k] = Math.min(current + 24, Math.max(40, capSize()));
          });
        }
        if (act === "collapse-all") { colQuota = { member: 0, device: 0, repository: 0, session: 0 }; expanded = {}; }
        renderColumnsDom();
        return;
      }
      var n = ev.target.closest ? ev.target.closest(".fg-node") : null;
      if (n) activateNode(n.getAttribute("data-node-id"));
    });

    root.addEventListener("keydown", function (ev) {
      if (ev.key !== "Enter" && ev.key !== " ") return;
      var n = ev.target.closest ? ev.target.closest(".fg-node") : null;
      if (!n) return;
      ev.preventDefault();
      activateNode(n.getAttribute("data-node-id"));
    });

    if (window.ResizeObserver) {
      resizeObserver = new ResizeObserver(function () { scheduleMeasure(); });
      resizeObserver.observe(scrollEl);
    }

    // ---- public API ------------------------------------------------------
    function update(nextGraph) {
      var first = !graph;
      graph = nextGraph;
      nodeById = {};
      edgeById = {};
      allEdges = graph.edges || [];
      edgesIn = {};
      edgesOut = {};
      (graph.nodes || []).forEach(function (n) { nodeById[n.id] = n; });
      allEdges.forEach(function (e) {
        edgeById[e.id] = e;
        (edgesOut[e.from] = edgesOut[e.from] || []).push(e);
        (edgesIn[e.to] = edgesIn[e.to] || []).push(e);
      });
      idx = buildIndex();
      if (selectedId && !nodeById[selectedId]) { selectedId = null; onSelect(null); }
      if (focusState) {
        var hid = focusState.hoverNodeId;
        focusState = null;
        if (hid && nodeEls[hid]) onNodeEnter(hid);
      }
      if (first) {
        flipFresh = true;
        renderColumnsDom();
        // Measure once after layout settles (grid minHeight applied).
        clearTimeout(layoutTimer);
        layoutTimer = setTimeout(function () { measureAndDraw(); }, 60);
      } else {
        renderColumnsDom();
      }
    }

    function setFilters(next) {
      filters = next || {};
      renderColumnsDom();
    }

    function destroy() {
      if (resizeObserver) resizeObserver.disconnect();
      if (beams) beams.destroy();
      clearTimeout(layoutTimer);
      tipEl.remove();
      root.remove();
    }

    return {
      update: update,
      setFilters: setFilters,
      refreshTheme: function () { scheduleMeasure(); },
      destroy: destroy,
    };
  }

  window.MyPulseFlowGraph = { create: createFlowGraph, memberColor: memberColor, PALETTE: PALETTE };
})();
