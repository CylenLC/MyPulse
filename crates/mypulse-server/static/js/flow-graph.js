/* MyPulse Live Activity Flow — layered topology layout + beam orchestration.
 *
 * Data contract: mypulse_protocol::graph (ActivityGraphResponse). The server
 * is the single source of truth; this layer only lays out, renders and routes
 * interaction. Node/edge ids are stable across revisions, so incremental
 * updates reuse existing DOM and never reshuffle unrelated layout.
 *
 * Rendering stack (mirrors Token Monitor):
 *   SVG    — static rails per visible edge
 *   canvas — waveguide pulses (vendored topology-beams.js), active edges only
 *   HTML   — node cards, absolutely positioned inside a transformed stage
 *
 * Layers: Developer → Device → Repository → Coding Session. Branch and
 * worktree info lives on node/edge attributes and the detail panel — it never
 * adds topology layers.
 */
(function () {
  "use strict";

  var BEAMS = window.TokenMonitorTopologyBeams;
  var COLS = ["member", "device", "repository", "session"];
  var COL_TITLES = { member: "成员", device: "设备", repository: "项目", session: "工作会话" };
  var NODE_W = 212;
  var NODE_H = 46;
  var V_GAP = 10;
  var TOP_PAD = 40;
  var COL_X = [28, 316, 604, 892];
  var LAYOUT_W = COL_X[3] + NODE_W + 28;

  // Fold thresholds: when one parent owns more children than this, the rest
  // collapse into a single "+N" group node so 100×200×500 scale stays usable.
  var DEVICE_FOLD = 6;
  var SESSION_FOLD = 4;

  function hash01(str) {
    var h = 2166136261;
    for (var i = 0; i < str.length; i++) {
      h ^= str.charCodeAt(i);
      h = (h * 16777619) >>> 0;
    }
    return (h % 1000) / 1000;
  }

  function cmp(a, b) { return a < b ? -1 : a > b ? 1 : 0; }

  function cssRgb(varName, fallback) {
    var v = getComputedStyle(document.documentElement).getPropertyValue(varName).trim();
    return v ? "rgb(" + v + ")" : fallback;
  }

  function edgeColor(edge) {
    if (edge.kind === "owns") return cssRgb("--accent-rgb", "rgb(183,234,212)");
    if (edge.kind === "workspace") return cssRgb("--blue-rgb", "rgb(115,189,245)");
    var src = edge.detail && edge.detail.source;
    if (src === "claude-code") return cssRgb("--violet-rgb", "rgb(179,148,244)");
    if (src === "codex") return cssRgb("--orange-rgb", "rgb(244,160,115)");
    return cssRgb("--blue-rgb", "rgb(115,189,245)");
  }

  function isDark() {
    return document.documentElement.getAttribute("data-theme") !== "light";
  }

  /* ------------------------------------------------------------------ */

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
      '<div class="fg-viewport">' +
      '  <div class="fg-stage">' +
      '    <div class="fg-colheads"></div>' +
      '    <svg class="fg-edges" aria-hidden="true"></svg>' +
      '    <canvas class="fg-beams" aria-hidden="true"></canvas>' +
      '    <div class="fg-nodes" role="list"></div>' +
      "  </div>" +
      '  <div class="fg-empty" hidden>当前筛选或数据下没有可展示的节点。</div>' +
      '  <div class="fg-hint">滚轮 / 触控板缩放 · 拖拽平移 · 点击节点查看详情</div>' +
      "</div>" +
      '<div class="fg-controls">' +
      '  <button type="button" class="fg-btn" data-act="zoom-out" title="缩小">−</button>' +
      '  <span class="fg-zoom-label">100%</span>' +
      '  <button type="button" class="fg-btn" data-act="zoom-in" title="放大">+</button>' +
      '  <button type="button" class="fg-btn fg-fit" data-act="fit" title="适应窗口">⤢ 适应</button>' +
      '  <button type="button" class="fg-btn" data-act="fullscreen" title="全屏">⛶</button>' +
      "</div>";
    container.appendChild(root);

    var viewport = root.querySelector(".fg-viewport");
    var stage = root.querySelector(".fg-stage");
    var colheads = root.querySelector(".fg-colheads");
    var svg = root.querySelector(".fg-edges");
    var canvas = root.querySelector(".fg-beams");
    var nodesEl = root.querySelector(".fg-nodes");
    var emptyEl = root.querySelector(".fg-empty");
    var zoomLabel = root.querySelector(".fg-zoom-label");

    COLS.forEach(function (kind) {
      var h = document.createElement("div");
      h.className = "fg-colhead fg-colhead-" + kind;
      h.textContent = COL_TITLES[kind];
      h.style.transform = "translate(" + COL_X[COLS.indexOf(kind)] + "px, 0)";
      h.style.width = NODE_W + "px";
      colheads.appendChild(h);
    });

    var beams = BEAMS && BEAMS.createTopologyBeamRenderer
      ? BEAMS.createTopologyBeamRenderer(canvas, { paused: reduceMotion })
      : null;

    // ---- model -------------------------------------------------------
    var graph = null;            // latest ActivityGraphResponse
    var nodeById = {};           // id -> node
    var edgesIn = {};            // id -> [edge]
    var edgesOut = {};           // id -> [edge]
    var positions = {};          // visible id -> {x, y, w, h, col}
    var layoutSize = { w: LAYOUT_W, h: TOP_PAD };
    var expanded = {};           // groupNodeId -> true
    var groupNodes = {};         // id -> group node definition
    var hoverId = null;
    var selectedId = null;
    var nodeEls = {};            // id -> element
    var pathEls = {};            // edge id -> element
    var visibleIds = [];         // ordered visible node ids
    var visibleEdgeIds = [];     // ordered visible edge ids
    var aggEdges = [];           // synthesized collapsed-parent edges

    // ---- view transform ----------------------------------------------
    var view = { x: 0, y: 0, scale: 1 };

    function applyView() {
      stage.style.transform =
        "translate(" + view.x + "px," + view.y + "px) scale(" + view.scale + ")";
      zoomLabel.textContent = Math.round(view.scale * 100) + "%";
    }

    function fitView() {
      var vw = viewport.clientWidth || 800;
      var vh = viewport.clientHeight || 480;
      var s = Math.min(vw / (layoutSize.w + 16), vh / (layoutSize.h + 16), 1);
      view.scale = Math.max(0.2, s);
      view.x = (vw - layoutSize.w * view.scale) / 2;
      view.y = Math.max(12, (vh - layoutSize.h * view.scale) / 2);
      applyView();
    }

    function zoomAt(px, py, factor) {
      var next = Math.max(0.2, Math.min(2.5, view.scale * factor));
      factor = next / view.scale;
      view.x = px - (px - view.x) * factor;
      view.y = py - (py - view.y) * factor;
      view.scale = next;
      applyView();
    }

    viewport.addEventListener("wheel", function (ev) {
      ev.preventDefault();
      var rect = viewport.getBoundingClientRect();
      if (ev.ctrlKey || ev.metaKey) {
        // Pinch on trackpads reports ctrlKey.
        zoomAt(ev.clientX - rect.left, ev.clientY - rect.top, Math.exp(-ev.deltaY * 0.01));
      } else {
        view.x -= ev.deltaX;
        view.y -= ev.deltaY;
        applyView();
      }
    }, { passive: false });

    var drag = null;
    viewport.addEventListener("pointerdown", function (ev) {
      if (ev.target.closest(".fg-node") || ev.target.closest(".fg-btn")) return;
      drag = { x: ev.clientX, y: ev.clientY, vx: view.x, vy: view.y };
      viewport.setPointerCapture(ev.pointerId);
    });
    viewport.addEventListener("pointermove", function (ev) {
      if (!drag) return;
      view.x = drag.vx + (ev.clientX - drag.x);
      view.y = drag.vy + (ev.clientY - drag.y);
      applyView();
    });
    viewport.addEventListener("pointerup", function () { drag = null; });
    viewport.addEventListener("pointercancel", function () { drag = null; });

    root.querySelector(".fg-controls").addEventListener("click", function (ev) {
      var btn = ev.target.closest(".fg-btn");
      if (!btn) return;
      var act = btn.getAttribute("data-act");
      if (act === "zoom-in") zoomAt(viewport.clientWidth / 2, viewport.clientHeight / 2, 1.25);
      else if (act === "zoom-out") zoomAt(viewport.clientWidth / 2, viewport.clientHeight / 2, 0.8);
      else if (act === "fit") fitView();
      else if (act === "fullscreen") {
        if (document.fullscreenElement) document.exitFullscreen();
        else if (container.requestFullscreen) container.requestFullscreen();
      }
    });

    // ---- filtering ------------------------------------------------------
    function passesFilters(node) {
      if (filters.member && node.kind === "member" && node.id !== "member:" + filters.member) return false;
      if (filters.project && node.kind === "repository" && node.id !== "repo:" + filters.project) return false;
      if (filters.device && node.kind === "device" && node.id !== "device:" + filters.device) return false;
      if (filters.status && (node.kind === "device" || node.kind === "session") && node.status !== filters.status) return false;
      return true;
    }

    function computeVisible() {
      if (!graph) return new Set();
      var any = !!(filters.member || filters.project || filters.device || filters.status);
      if (!any) return null; // null = everything
      var keep = new Set();
      var queue = [];
      Object.keys(nodeById).forEach(function (id) {
        if (passesFilters(nodeById[id])) { keep.add(id); queue.push(id); }
      });
      // Grow seeds along edges so a single filter still shows a coherent
      // sub-topology. Member seeds expand downstream only; device/repo/
      // session seeds also pull their direct upstream context.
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
      // Keep member ancestors of kept devices so columns stay connected.
      Object.keys(nodeById).forEach(function (id) {
        var n = nodeById[id];
        if (n.kind === "device" && keep.has(id) && n.detail && n.detail.member_id) {
          keep.add("member:" + n.detail.member_id);
        }
      });
      return keep;
    }

    // ---- layout --------------------------------------------------------
    function layout() {
      positions = {};
      groupNodes = {};
      aggEdges = [];
      visibleIds = [];
      visibleEdgeIds = [];
      var keep = computeVisible();

      function visible(id) { return !keep || keep.has(id); }

      var members = [], devices = [], repos = [], sessions = [];
      Object.keys(nodeById).forEach(function (id) {
        var n = nodeById[id];
        if (!visible(id)) return;
        if (n.kind === "member") members.push(id);
        else if (n.kind === "device") devices.push(id);
        else if (n.kind === "repository") repos.push(id);
        else if (n.kind === "session") sessions.push(id);
      });
      members.sort(function (a, b) { return cmp(nodeById[a].label, nodeById[b].label) || cmp(a, b); });
      repos.sort(function (a, b) { return cmp(nodeById[a].label, nodeById[b].label) || cmp(a, b); });
      devices.sort(function (a, b) {
        var ma = (nodeById[a].detail && nodeById[a].detail.member_id) || "";
        var mb = (nodeById[b].detail && nodeById[b].detail.member_id) || "";
        return cmp(ma, mb) || cmp(nodeById[a].label, nodeById[b].label) || cmp(a, b);
      });
      sessions.sort(function (a, b) {
        var ra = (nodeById[a].detail && nodeById[a].detail.repository_id) || "";
        var rb = (nodeById[b].detail && nodeById[b].detail.repository_id) || "";
        return cmp(ra, rb) || cmp(nodeById[a].status || "", nodeById[b].status || "") || cmp(a, b);
      });

      var devicesCol = foldBy(devices, "device", "member_id", "member", DEVICE_FOLD);
      var sessionsCol = foldBy(sessions, "session", "repository_id", "repository", SESSION_FOLD);
      var columns = [members, devicesCol, repos, sessionsCol];
      var maxRows = 0;

      columns.forEach(function (col, ci) {
        var y = TOP_PAD;
        col.forEach(function (entry) {
          var id = entry.group ? entry.group.id : entry;
          positions[id] = { x: COL_X[ci], y: y, w: NODE_W, h: NODE_H, col: ci };
          if (entry.group) groupNodes[id] = entry.group;
          visibleIds.push(id);
          y += NODE_H + V_GAP;
        });
        maxRows = Math.max(maxRows, col.length);
      });

      layoutSize = { w: LAYOUT_W, h: Math.max(TOP_PAD + maxRows * (NODE_H + V_GAP) + 12, 320) };
      stage.style.width = layoutSize.w + "px";
      stage.style.height = layoutSize.h + "px";
      svg.setAttribute("width", layoutSize.w);
      svg.setAttribute("height", layoutSize.h);
      svg.setAttribute("viewBox", "0 0 " + layoutSize.w + " " + layoutSize.h);
      canvas.style.width = layoutSize.w + "px";
      canvas.style.height = layoutSize.h + "px";

      // Children hidden behind a group node.
      var hidden = {};
      [devicesCol, sessionsCol].forEach(function (col) {
        col.forEach(function (entry) {
          if (!entry.group) return;
          entry.children.forEach(function (cid) { hidden[cid] = true; });
        });
      });

      (graph.edges || []).forEach(function (e) {
        if (hidden[e.from] || hidden[e.to]) return;
        if (!positions[e.from] || !positions[e.to]) return;
        visibleEdgeIds.push(e.id);
      });

      // Aggregate edge for each group node (parent → group).
      [devicesCol, sessionsCol].forEach(function (col) {
        col.forEach(function (entry) {
          if (!entry.group || !positions[entry.parentId]) return;
          aggEdges.push({
            id: "edge:agg:" + entry.group.id,
            from: entry.parentId,
            to: entry.group.id,
            kind: entry.kind === "device" ? "owns" : "runs",
            active: entry.children.some(function (cid) {
              return (edgesIn[cid] || []).concat(edgesOut[cid] || [])
                .some(function (e) { return e.active; });
            }),
            confidence: null,
            detail: { source: entry.kind === "session" ? "session-cli" : null },
            aggregate: true,
          });
        });
      });

      function foldBy(ids, kind, detailKey, parentKind, limit) {
        var groups = {};
        var order = [];
        ids.forEach(function (id) {
          var pid = (nodeById[id].detail && nodeById[id].detail[detailKey]) || "";
          if (!groups[pid]) { groups[pid] = []; order.push(pid); }
          groups[pid].push(id);
        });
        var col = [];
        order.forEach(function (pid) {
          var list = groups[pid];
          var parentId = parentKind + ":" + pid;
          var groupKey = "group:" + kind + ":" + parentId;
          if (list.length <= limit || expanded[groupKey]) {
            list.forEach(function (id) { col.push(id); });
            return;
          }
          list.slice(0, limit).forEach(function (id) { col.push(id); });
          col.push({
            group: {
              id: groupKey,
              kind: kind,
              label: "+" + (list.length - limit),
              sublabel: kind === "session" ? "个会话已折叠" : "台设备已折叠",
              status: null,
              confidence: null,
              collapsedCount: list.length - limit,
            },
            parentId: parentId,
            kind: kind,
            children: list.slice(limit),
          });
        });
        return col;
      }
    }

    // ---- DOM -----------------------------------------------------------
    function nodeHtml(n) {
      var dot = document.createElement("span");
      dot.className = "fg-dot";
      var main = document.createElement("div");
      main.className = "fg-main";
      var label = document.createElement("div");
      label.className = "fg-label";
      label.textContent = n.label || "";
      label.title = n.label || "";
      main.appendChild(label);
      if (n.sublabel) {
        var sub = document.createElement("div");
        sub.className = "fg-sub";
        sub.textContent = n.sublabel;
        sub.title = n.sublabel;
        main.appendChild(sub);
      }
      var eln = document.createElement("div");
      eln.className = "fg-node fg-" + n.kind;
      eln.setAttribute("role", "listitem");
      eln.setAttribute("data-node-id", n.id);
      eln.tabIndex = 0;
      eln.setAttribute("aria-label", (n.label || n.id) + (n.status ? "，状态 " + n.status : ""));
      eln.appendChild(dot);
      eln.appendChild(main);
      if (n.kind === "session" && n.source) {
        var src = document.createElement("span");
        src.className = "fg-src fg-src-" + n.source;
        src.title = n.source;
        eln.appendChild(src);
      }
      var count = null;
      if (n.detail && (n.kind === "repository" || n.kind === "member") && n.detail.open_sessions) {
        count = n.detail.open_sessions;
      }
      if (n.collapsedCount) count = n.collapsedCount;
      if (count !== null) {
        var badge = document.createElement("span");
        badge.className = "fg-badge";
        badge.textContent = String(count);
        eln.appendChild(badge);
      }
      return eln;
    }

    function syncNodeEl(id) {
      var data = nodeById[id] || groupNodes[id];
      if (!data || !positions[id]) return;
      var eln = nodeEls[id];
      if (!eln) {
        eln = nodeHtml(data);
        nodesEl.appendChild(eln);
        nodeEls[id] = eln;
      } else {
        var cur = eln.querySelector(".fg-label");
        if (!cur || cur.textContent !== (data.label || "")) {
          var fresh = nodeHtml(data);
          eln.replaceWith(fresh);
          nodeEls[id] = eln = fresh;
        }
      }
      var p = positions[id];
      eln.style.transform = "translate(" + p.x + "px," + p.y + "px)";
      var cls = "fg-node fg-" + data.kind;
      if (data.status) cls += " fg-status-" + data.status;
      if (data.confidence) cls += " fg-conf-" + data.confidence;
      if (data.collapsedCount) cls += " fg-group";
      if (id === selectedId) cls += " fg-selected";
      if (id === hoverId) cls += " fg-hover";
      eln.className = cls;
    }

    function render() {
      if (!graph) return;
      var prevCount = visibleIds.length;
      layout();
      syncEdges();
      var seen = {};
      visibleIds.forEach(function (id) { seen[id] = true; syncNodeEl(id); });
      Object.keys(nodeEls).forEach(function (id) {
        if (!seen[id]) { nodeEls[id].remove(); delete nodeEls[id]; }
      });
      var hasNodes = visibleIds.length > 0;
      emptyEl.hidden = hasNodes;
      nodesEl.style.display = hasNodes ? "" : "none";
      updateBeams();
      if (!prevCount && hasNodes) fitView();
    }

    // ---- edges ----------------------------------------------------------
    function edgePathPoints(e) {
      var a = positions[e.from];
      var b = positions[e.to];
      if (!a || !b) return null;
      return {
        p1: { x: a.x + a.w, y: a.y + a.h / 2 },
        p2: { x: b.x, y: b.y + b.h / 2 },
      };
    }

    function pathD(p1, p2) {
      var dx = Math.max(24, (p2.x - p1.x) * 0.48);
      var c1x = p1.x + dx, c2x = p2.x - dx;
      return "M" + p1.x + " " + p1.y + " C " + c1x + " " + p1.y + ", " + c2x + " " + p2.y + ", " + p2.x + " " + p2.y;
    }

    function syncEdges() {
      var allEdges = (graph.edges || []).filter(function (e) {
        return visibleEdgeIds.indexOf(e.id) >= 0;
      }).concat(aggEdges);
      var seen = {};
      allEdges.forEach(function (e) {
        seen[e.id] = true;
        var pts = edgePathPoints(e);
        if (!pts) return;
        var path = pathEls[e.id];
        if (!path) {
          path = document.createElementNS("http://www.w3.org/2000/svg", "path");
          path.setAttribute("fill", "none");
          path.setAttribute("data-edge-id", e.id);
          svg.appendChild(path);
          pathEls[e.id] = path;
        }
        path.setAttribute("d", pathD(pts.p1, pts.p2));
        var cls = "fg-edge fg-edge-" + e.kind;
        if (e.active) cls += " fg-edge-active";
        if (e.confidence === "stale") cls += " fg-edge-stale";
        if (e.aggregate) cls += " fg-edge-agg";
        if (hoverId && e.from !== hoverId && e.to !== hoverId) cls += " fg-edge-dim";
        if (hoverId && (e.from === hoverId || e.to === hoverId)) cls += " fg-edge-trace";
        if (selectedId && (e.from === selectedId || e.to === selectedId)) cls += " fg-edge-trace";
        path.setAttribute("class", cls);
      });
      Object.keys(pathEls).forEach(function (id) {
        if (!seen[id]) { pathEls[id].remove(); delete pathEls[id]; }
      });
    }

    function updateBeams() {
      if (!beams) return;
      if (reduceMotion()) {
        beams.update([], { width: layoutSize.w, height: layoutSize.h, durationMs: 2900, dark: isDark() });
        return;
      }
      var edges = [];
      var all = (graph.edges || []).concat(aggEdges);
      all.forEach(function (e) {
        if (!e.active) return;
        if (e.aggregate) {
          if (visibleEdgeIds.indexOf("edge:agg:" + e.id.replace("edge:agg:", "")) >= 0) { /* unreachable */ }
        } else if (visibleEdgeIds.indexOf(e.id) < 0) {
          return;
        }
        var pts = edgePathPoints(e);
        if (!pts) return;
        edges.push({
          id: e.id,
          p1: pts.p1,
          p2: pts.p2,
          color: edgeColor(e),
          width: 1.6,
          rate: 0, // no token telemetry yet — shortest low-key pulse
          delay: hash01(e.id),
        });
      });
      beams.update(edges, {
        width: layoutSize.w,
        height: layoutSize.h,
        durationMs: 2900,
        dark: isDark(),
        dpr: window.devicePixelRatio || 1,
      });
    }

    // ---- interaction ------------------------------------------------------
    function setHover(id) {
      if (hoverId === id) return;
      hoverId = id;
      render();
    }

    nodesEl.addEventListener("pointerover", function (ev) {
      var n = ev.target.closest(".fg-node");
      setHover(n ? n.getAttribute("data-node-id") : null);
    });
    nodesEl.addEventListener("pointerout", function (ev) {
      var n = ev.target.closest(".fg-node");
      if (n && n.getAttribute("data-node-id") === hoverId) setHover(null);
    });
    nodesEl.addEventListener("click", function (ev) {
      var n = ev.target.closest(".fg-node");
      if (!n) return;
      var id = n.getAttribute("data-node-id");
      if (id.indexOf("group:") === 0) {
        expanded[id] = !expanded[id];
        render();
        return;
      }
      selectedId = id === selectedId ? null : id;
      render();
      onSelect(selectedId ? nodeById[selectedId] : null);
    });

    // Keyboard access: Enter/Space on a focused node behaves like a click.
    nodesEl.addEventListener("keydown", function (ev) {
      if (ev.key !== "Enter" && ev.key !== " ") return;
      var n = ev.target.closest(".fg-node");
      if (!n) return;
      ev.preventDefault();
      var id = n.getAttribute("data-node-id");
      if (id.indexOf("group:") === 0) {
        expanded[id] = !expanded[id];
        render();
        return;
      }
      selectedId = id === selectedId ? null : id;
      render();
      onSelect(selectedId ? nodeById[selectedId] : null);
    });

    // ---- public API -------------------------------------------------------
    function update(nextGraph) {
      graph = nextGraph;
      nodeById = {};
      edgesIn = {};
      edgesOut = {};
      (graph.nodes || []).forEach(function (n) { nodeById[n.id] = n; });
      (graph.edges || []).forEach(function (e) {
        (edgesOut[e.from] = edgesOut[e.from] || []).push(e);
        (edgesIn[e.to] = edgesIn[e.to] || []).push(e);
      });
      if (selectedId && !nodeById[selectedId]) { selectedId = null; onSelect(null); }
      if (hoverId && !nodeById[hoverId]) hoverId = null;
      render();
    }

    function setFilters(next) {
      filters = next;
      render();
    }

    function destroy() {
      if (beams) beams.destroy();
      root.remove();
    }

    applyView();

    return {
      update: update,
      setFilters: setFilters,
      fit: fitView,
      refreshTheme: updateBeams,
      destroy: destroy,
    };
  }

  window.MyPulseFlowGraph = { create: createFlowGraph };
})();
