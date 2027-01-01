/* MyPulse Live Activity Flow — fixed grid columns + vertical scroll + beam pulses.
 *
 * Data contract: mypulse_protocol::graph (ActivityGraphResponse). The server is
 * the single source of truth; this layer only lays out, renders and routes
 * interaction. Node/edge ids are stable across revisions, so incremental
 * updates reuse existing DOM and never reshuffle unrelated columns.
 *
 * Layout model (mirrors Token Monitor's `.dash-topo-*` stage):
 *   - Four CSS Grid columns sized with minmax(0, fr) — cards fill their column
 *     width, never scaled, never positioned by fixed pixel coordinates.
 *   - Fixed-size node cards in normal flow (height set by CSS) with natural
 *     vertical rhythm, inside a fixed-height container that scrolls vertically
 *     to reveal more cards (no drag-to-pan, no wheel-zoom).
 *   - SVG rails + canvas beams sit inside the grid at inset:0 and size to the
 *     content height, so they scroll together with the cards.
 *   - Edge anchors are read from real card DOM boxes once per layout change
 *     (rAF-batched), never per mouse move.
 *
 * Layers: Member → Device → Repository → Coding Session. Branch and worktree
 * info lives on node/edge attributes and the detail view — it never adds layers.
 */
(function () {
  "use strict";

  var BEAMS = window.TokenMonitorTopologyBeams;
  var COLS = ["member", "device", "repository", "session"];
  var COL_TITLES = { member: "成员", device: "设备", repository: "项目", session: "工作会话" };
  var COL_MIN_H = 320;

  // Fold thresholds: when one parent owns more children than this, the rest
  // collapse into a single "+N" fold card (click to expand), Token Monitor style.
  var DEVICE_FOLD = 6;
  var SESSION_FOLD = 6;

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
      '<div class="fg-scroller" role="list" aria-label="实时活动流向">' +
      '  <div class="fg-canvas">' +
      '    <svg class="fg-edges" aria-hidden="true"></svg>' +
      '    <canvas class="fg-beams" aria-hidden="true"></canvas>' +
      "  </div>" +
      '  <div class="fg-empty" hidden>当前筛选或数据下没有可展示的节点。</div>' +
      "</div>" +
      '<div class="fg-statusbar">' +
      '  <span class="fg-summary">实时拓扑 · 上下滚动查看更多 · 点击卡片查看详情</span>' +
      '  <button type="button" class="fg-btn fg-expand-btn" data-act="expand-all" hidden>展开全部</button>' +
      "</div>";
    container.appendChild(root);

    var scroller = root.querySelector(".fg-scroller");
    var canvasEl = root.querySelector(".fg-canvas");
    var svg = root.querySelector(".fg-edges");
    var canvas = root.querySelector(".fg-beams");
    var emptyEl = root.querySelector(".fg-empty");
    var summaryEl = root.querySelector(".fg-summary");
    var expandBtn = root.querySelector(".fg-expand-btn");

    var colHeads = {};
    COLS.forEach(function (kind) {
      var col = document.createElement("div");
      col.className = "fg-col fg-col-" + kind;
      var head = document.createElement("div");
      head.className = "fg-col-head";
      var title = document.createElement("span");
      title.className = "fg-col-title";
      title.textContent = COL_TITLES[kind];
      var count = document.createElement("span");
      count.className = "fg-col-count";
      head.appendChild(title);
      head.appendChild(count);
      col.appendChild(head);
      canvasEl.appendChild(col);
      colHeads[kind] = { el: col, headEl: head, countEl: count };
    });

    var beams = BEAMS && BEAMS.createTopologyBeamRenderer
      ? BEAMS.createTopologyBeamRenderer(canvas, { paused: reduceMotion })
      : null;

    // ---- model -------------------------------------------------------
    var graph = null;
    var nodeById = {};
    var edgesIn = {};
    var edgesOut = {};
    var positions = {};
    var layoutSize = { w: 900, h: COL_MIN_H };
    var expanded = {};
    var groupNodes = {};
    var hoverId = null;
    var selectedId = null;
    var nodeEls = {};
    var pathEls = {};
    var visibleIds = [];
    var visibleSet = {};
    var visibleEdgeIds = [];
    var aggEdges = [];
    var colEntries = [[], [], [], []];
    var foldCount = 0;
    var someExpanded = false;
    var measureQueued = false;
    var resizeObserver = null;

    // ---- view geometry -----------------------------------------------
    function scheduleMeasure() {
      if (measureQueued) return;
      measureQueued = true;
      requestAnimationFrame(function () {
        measureQueued = false;
        measureAndDraw();
      });
    }

    function measureAndDraw() {
      if (!graph) return;
      var cRect = canvasEl.getBoundingClientRect();
      var w = canvasEl.clientWidth || cRect.width || 800;
      var h = Math.max(canvasEl.offsetHeight || 0, COL_MIN_H);

      positions = {};
      COLS.forEach(function (kind, ci) {
        colEntries[ci].forEach(function (entry) {
          var id = entry.group ? entry.group.id : entry;
          var el = nodeEls[id];
          if (!el || !el.parentNode) return;
          var r = el.getBoundingClientRect();
          positions[id] = {
            x: r.left - cRect.left,
            y: r.top - cRect.top,
            w: r.width,
            h: r.height,
            col: ci,
          };
        });
      });

      layoutSize = { w: w, h: h };
      svg.setAttribute("width", w);
      svg.setAttribute("height", h);
      svg.setAttribute("viewBox", "0 0 " + w + " " + h);
      canvas.style.width = w + "px";
      canvas.style.height = h + "px";

      syncEdges();
      updateBeams();
    }

    // ---- filtering -----------------------------------------------------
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
      Object.keys(nodeById).forEach(function (id) {
        var n = nodeById[id];
        if (n.kind === "device" && keep.has(id) && n.detail && n.detail.member_id) {
          keep.add("member:" + n.detail.member_id);
        }
      });
      return keep;
    }

    function foldBy(ids, kind, detailKey, limit) {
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
        var parentId = (kind === "device" ? "member:" : "repo:") + pid;
        var groupKey = "group:" + kind + ":" + parentId;
        if (list.length <= limit || expanded[groupKey]) {
          if (list.length > limit && expanded[groupKey]) someExpanded = true;
          list.forEach(function (id) { col.push(id); });
          return;
        }
        list.slice(0, limit).forEach(function (id) { col.push(id); });
        var hiddenCount = list.length - limit;
        foldCount += hiddenCount;
        col.push({
          group: {
            id: groupKey,
            kind: kind,
            label: "+" + hiddenCount,
            sublabel: kind === "session" ? "个会话已折叠 · 点击展开" : "台设备已折叠 · 点击展开",
            status: null,
            confidence: null,
            collapsedCount: hiddenCount,
          },
          parentId: parentId,
          kind: kind,
          children: list.slice(limit),
        });
      });
      return col;
    }

    function buildColumns() {
      colEntries = [[], [], [], []];
      groupNodes = {};
      aggEdges = [];
      visibleIds = [];
      visibleSet = {};
      visibleEdgeIds = [];
      foldCount = 0;
      someExpanded = false;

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
      // Live sessions first, then grouped by repository.
      sessions.sort(function (a, b) {
        var sa = nodeById[a].status === "active" ? 0 : 1;
        var sb = nodeById[b].status === "active" ? 0 : 1;
        if (sa !== sb) return sa - sb;
        var ra = (nodeById[a].detail && nodeById[a].detail.repository_id) || "";
        var rb = (nodeById[b].detail && nodeById[b].detail.repository_id) || "";
        return cmp(ra, rb) || cmp(nodeById[a].label, nodeById[b].label) || cmp(a, b);
      });

      var devicesCol = foldBy(devices, "device", "member_id", DEVICE_FOLD);
      var sessionsCol = foldBy(sessions, "session", "repository_id", SESSION_FOLD);
      var columns = [members, devicesCol, repos, sessionsCol];

      columns.forEach(function (col, ci) {
        col.forEach(function (entry) {
          var id = entry.group ? entry.group.id : entry;
          if (entry.group) groupNodes[id] = entry.group;
          colEntries[ci].push(entry);
          visibleIds.push(id);
          visibleSet[id] = true;
        });
      });

      var hidden = {};
      [devicesCol, sessionsCol].forEach(function (col) {
        col.forEach(function (entry) {
          if (!entry.group) return;
          entry.children.forEach(function (cid) { hidden[cid] = true; });
        });
      });

      (graph.edges || []).forEach(function (e) {
        if (hidden[e.from] || hidden[e.to]) return;
        if (!visibleSet[e.from] || !visibleSet[e.to]) return;
        visibleEdgeIds.push(e.id);
      });

      [devicesCol, sessionsCol].forEach(function (col) {
        col.forEach(function (entry) {
          if (!entry.group) return;
          var parentId = entry.parentId;
          if (!visibleSet[parentId]) return;
          aggEdges.push({
            id: "edge:agg:" + entry.group.id,
            from: parentId,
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
      if (!data) return;
      var eln = nodeEls[id];
      if (!eln) {
        eln = nodeHtml(data);
        nodeEls[id] = eln;
      } else {
        var cur = eln.querySelector(".fg-label");
        var curSub = eln.querySelector(".fg-sub");
        var wantSub = data.sublabel || "";
        if (!cur || cur.textContent !== (data.label || "") || (curSub ? curSub.textContent : "") !== wantSub) {
          eln = nodeHtml(data);
          nodeEls[id] = eln;
        }
      }
      var cls = "fg-node fg-" + data.kind;
      if (data.status) cls += " fg-status-" + data.status;
      if (data.confidence) cls += " fg-conf-" + data.confidence;
      if (data.collapsedCount) cls += " fg-group";
      if (id === selectedId) cls += " fg-selected";
      if (id === hoverId) cls += " fg-hover";
      if (eln.className !== cls) eln.className = cls;
      return eln;
    }

    function reconcileChildren(parent, desired) {
      // Only touch the DOM when the ordered child list actually differs.
      var cur = parent.childNodes;
      var same = cur.length === desired.length;
      if (same) {
        for (var i = 0; i < desired.length; i++) {
          if (cur[i] !== desired[i]) { same = false; break; }
        }
      }
      if (same) return;
      // Move existing nodes instead of rebuilding (preserves focus/state).
      for (var j = 0; j < desired.length; j++) {
        parent.appendChild(desired[j]);
      }
    }

    function renderColumns() {
      var seen = {};
      visibleIds.forEach(function (id) { seen[id] = true; });

      COLS.forEach(function (kind, ci) {
        var want = [colHeads[kind].headEl];
        colEntries[ci].forEach(function (entry) {
          var id = entry.group ? entry.group.id : entry;
          var el = syncNodeEl(id);
          if (el) want.push(el);
        });
        colHeads[kind].countEl.textContent = String(colEntries[ci].length);
        reconcileChildren(colHeads[kind].el, want);
      });

      Object.keys(nodeEls).forEach(function (id) {
        if (!seen[id]) { nodeEls[id].remove(); delete nodeEls[id]; }
      });

      var hasNodes = visibleIds.length > 0;
      emptyEl.hidden = hasNodes;
      summaryEl.textContent = hasNodes
        ? ("实时拓扑 · 上下滚动查看更多 · 点击卡片查看详情" + (foldCount ? (" · 已折叠 " + foldCount + " 项") : ""))
        : "实时拓扑";
      if (foldCount > 0) {
        expandBtn.hidden = false;
        expandBtn.setAttribute("data-act", "expand-all");
        expandBtn.textContent = "展开全部";
      } else if (someExpanded) {
        expandBtn.hidden = false;
        expandBtn.setAttribute("data-act", "collapse-all");
        expandBtn.textContent = "收起折叠";
      } else {
        expandBtn.hidden = true;
      }
    }

    function render() {
      if (!graph) return;
      buildColumns();
      renderColumns();
      scheduleMeasure();
    }

    // ---- edges ---------------------------------------------------------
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
      var dx = Math.max(20, (p2.x - p1.x) * 0.48);
      var c1x = p1.x + dx, c2x = p2.x - dx;
      return "M" + p1.x + " " + p1.y + " C " + c1x + " " + p1.y + ", " + c2x + " " + p2.y + ", " + p2.x + " " + p2.y;
    }

    function allVisibleEdges() {
      var inVisible = {};
      visibleEdgeIds.forEach(function (id) { inVisible[id] = true; });
      return (graph.edges || []).filter(function (e) { return inVisible[e.id]; }).concat(aggEdges);
    }

    function syncEdges() {
      var all = allVisibleEdges();
      var seen = {};
      all.forEach(function (e) {
        var pts = edgePathPoints(e);
        if (!pts) return;
        seen[e.id] = true;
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
        if (path.getAttribute("class") !== cls) path.setAttribute("class", cls);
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
      var all = allVisibleEdges();
      all.forEach(function (e) {
        if (!e.active) return;
        var pts = edgePathPoints(e);
        if (!pts) return;
        edges.push({
          id: e.id,
          p1: pts.p1,
          p2: pts.p2,
          color: edgeColor(e),
          width: 1.6,
          rate: 0, // 活跃状态脉冲（无 token 速率），低幅稳定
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

    // ---- interaction ---------------------------------------------------
    function setHover(id) {
      if (hoverId === id) return;
      hoverId = id;
      renderColumns();
      scheduleMeasure();
    }

    function selectNode(id) {
      if (id.indexOf("group:") === 0) {
        expanded[id] = !expanded[id];
        render();
        return;
      }
      selectedId = id === selectedId ? null : id;
      render();
      onSelect(selectedId ? nodeById[selectedId] : null);
    }

    root.addEventListener("pointerover", function (ev) {
      var n = ev.target.closest ? ev.target.closest(".fg-node") : null;
      setHover(n ? n.getAttribute("data-node-id") : null);
    });
    root.addEventListener("pointerout", function (ev) {
      var n = ev.target.closest ? ev.target.closest(".fg-node") : null;
      if (n && n.getAttribute("data-node-id") === hoverId) setHover(null);
    });
    root.addEventListener("click", function (ev) {
      var btn = ev.target.closest ? ev.target.closest("[data-act]") : null;
      if (btn) {
        var act = btn.getAttribute("data-act");
        if (act === "expand-all") {
          Object.keys(groupNodes).forEach(function (gid) { expanded[gid] = true; });
          render();
          return;
        }
        if (act === "collapse-all") {
          expanded = {};
          render();
          return;
        }
      }
      var n = ev.target.closest ? ev.target.closest(".fg-node") : null;
      if (!n) return;
      selectNode(n.getAttribute("data-node-id"));
    });
    root.addEventListener("keydown", function (ev) {
      if (ev.key !== "Enter" && ev.key !== " ") return;
      var n = ev.target.closest ? ev.target.closest(".fg-node") : null;
      if (!n) return;
      ev.preventDefault();
      selectNode(n.getAttribute("data-node-id"));
    });

    if (window.ResizeObserver) {
      resizeObserver = new ResizeObserver(function () { scheduleMeasure(); });
      resizeObserver.observe(scroller);
    }

    // ---- public API ----------------------------------------------------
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
      if (resizeObserver) resizeObserver.disconnect();
      if (beams) beams.destroy();
      root.remove();
    }

    return {
      update: update,
      setFilters: setFilters,
      refreshTheme: function () { measureAndDraw(); },
      destroy: destroy,
    };
  }

  window.MyPulseFlowGraph = { create: createFlowGraph };
})();
