/* MyPulse Live Activity Flow — shared topology renderer (Web + Tauri desktop).
 *
 * Single source of truth for both clients. Kept identical in:
 *   - crates/mypulse-server/static/js/flow-graph.js   (Web Dashboard)
 *   - crates/mypulse-desktop/ui/js/flow-graph.js      (Tauri Desktop)
 * Sync via scripts/sync_live_flow.py (source lives in shared/live-flow/).
 *
 * Adapted from Token Monitor (MIT, https://github.com/Javis603/token-monitor):
 *   - layoutTopologyLinks (dashboard.js): cubic bezier dx = max(24, dx*0.48),
 *     dx rounded toFixed(1), viewBox "0 0 round(w) round(h)", stroke-width
 *     attribute sw = 1.15 + clamp(share,0,1)*0.85 (CSS leaves width to the attribute).
 *   - Port anchors measured from real [data-port] DOM rects relative to the SVG
 *     rect (pr.left + pr.width/2 - rect.left) — one shared .fg-port per node side,
 *     rails and beams land on the exact same port center in WebKit and Chromium.
 *   - topologyBeams.js (vendored verbatim): waveguide pulses on active links only,
 *     width = rail swNum, rate = 0 when no token rate exists (never fabricated),
 *     hop delays {1:0.16, 2:0.62, 3:1.08}, edgeAlpha unrelated = 0.12 on focus.
 *   - topologySweepHtml / topoPort* / topoWorkspace* (dashboard.css): running-state
 *     border + sheen sweep and role-matched port flashes on one document clock
 *     (startTime = 0, --topo-dur = 2.9s), shared multi-member repository uses
 *     has-tool-gradient + fg-workspace-border with 115deg band gradient.
 *   - topologyLineage / applyTopologyFocus / previewTopologyNode / leaveTopologyNode:
 *     immediate lineage focus on pointerover, clear only when leaving a card to
 *     outside (relatedTarget has no card), 350ms cold tooltip delay / 500ms warm
 *     window; membership-exact attribution so shared repositories never pull
 *     another member's sessions into a member's path.
 *   - Member palette = Token Monitor usageCharts.js fallbackModelColors (pure,
 *     non-vendor hues, 6 slots — never extended or redesigned). Member slots are
 *     assigned by a sticky collision-free allocator (createMemberPaletteAllocator):
 *     <=6 members always get distinct palette slots; incumbents never move on
 *     refresh, reorder, filter, theme switch or newcomer joins. Every member id
 *     (bare or "member:"-prefixed) normalizes to one bare canonical id; member /
 *     device / session borders & ports, owns/workspace/runs rails, pulses and
 *     sweeps all resolve color from that same bare member id (instance slot ->
 *     displayColor on dark, HSL lightness ceiling on light, hue & saturation
 *     preserved). Unattributed (null) items use NEUTRAL (--muted gray), never a
 *     palette member hue. Shared multi-member repositories keep TM's multi-band
 *     workspace gradient; sessions never inherit repository colors.
 */
(function () {
  "use strict";

  var BEAMS = window.TokenMonitorTopologyBeams;
  var ICON_CLAUDE = "data:image/png;base64,iVBORw0KGgoAAAANSUhEUgAAACQAAAAkCAYAAADhAJiYAAAAAXNSR0IArs4c6QAAACBjSFJNAAB6JgAAgIQAAPoAAACA6AAAdTAAAOpgAAA6mAAAF3CculE8AAAARGVYSWZNTQAqAAAACAABh2kABAAAAAEAAAAaAAAAAAADoAEAAwAAAAEAAQAAoAIABAAAAAEAAAAkoAMABAAAAAEAAAAkAAAAACoO4/wAAAhXSURBVFgJzVhpbFxXFf7eMquXGe+xHTcLbVrLkCqpaRNRgrulhMRtSpvSoBJCARWpLVspIH5ZYhMSlB8oUYMqEVURNHWRoClxQ5BoaAIBJXVa2rp7S53Ytafe7RnP8ubxnTP2ZGy/sSNEBFey5829593z3XO+s9wx4DFOdbSHo8nQOsc1mgE34mRd0zAM10P0gqdc1zUs08gCxphluD2jgUR3a8eh+PwNjMIJt6PNfj1Rey+V3wfXbfbbVuHyf+05lXGIy+ghyD1rQoP7jI5nM7Ob5wG9/I0dlZbf2B+0rfZMNou0w8NcxOGzTNimiemMc8hJubtbft45LOpM+ffGA1sChg8Hwj6rPZHOXHQwolMOLLpEp+gWDDKvgDLh0vtK/PaWqVTecrK2YLhZmprWczPecq6upRe8t9iE6BTdgkHkjO6vb48GfL4XacImcVWx4Tp88dKPoOq67Yi/9TKGnv298CAvLmD8lTXwVdbpeuFaXqjIg7iOFutNptNrzWDQvjpgLw6GBIdh+1B9w+0Ir25GVdstCC5fDQGZG1y3LNTdeg+W73oQwcZVBWuU4Pv6VwSQGEIwCBYTDrYxpouIzkxz3c2kkZkYoSIHhmkhclVbXombdeErr0SwfoWuF26m8rYNw+enfHEPKAbBQtPem5Qw9BxysvObjPz1CNxUEllapqx5Pfw1DVzmu5QxQ2FV6iSmkB4bJmhTDxGoa0TTPd9D0+cfglUaVQ56qVIMxCLA/J4ZT8xsmFRUquYXq8TffgVj3c/BtHywwmWIrN+Ucw1lrVCJujVDME58Ui3lq6pDw133q3tDK69AeMWanLwHIsEgWEzR6zVcnrpm82ew6oEfofrGOxiPGpAYfu4PtMCQWiay7lr4q+pVuUXgJnmW+qAP2WScgEvRcMdXaMVGgG5ODw8i0fsmYNle6nROsOS0FBEJ1DbAF61GddutaNz5VUZQDZIDvRg+0aUA7bIKVFxzg7rGKovoXLK/l25xUfupuxG6hBYh9+Rwg4cPID0SU1cWUafTiwKKHTmI+LuvUdBA6eXr0PSF75I7rRg9+Uck+95VReViJQK3SyJqqelzb6Ny01bIfDadVKsN/+VpjL/0D3XpYmBkzbr/Yy0dXkIG+ZMZH8EENzL9fo0guzSCspaPwk2nMPXGiwpSuCOJUlwk1ky+/y/U3HSnbimRNfVqNwaefixnmaWieTFAsqNECmjyydfOUFEvAvWXwBepQvjSD8P0+Zh7bJiBEKOnnN8DXKtEaMXlnAuSoEx2ox+g7+AeknyCu5EgjE43y9wlZOGf7i+KCkYRhskLlJITEZS8OPnKKUyTlFXX34ZoaxtKr1iPLFOAJEexjAClIMxgKFde+G6s69ckeX9uvaIG/uplSnL5FMuP//MkX5nbUXgDMiyennlET5SrX3IIia7+J/cR3GnUfHKnckdqmw51x/mDOFMTkFCPXnOj5iu7LKqWk0NKskwPDWD8hRM88FxARs+3d4gt8kOE627ZjdI1V8KZGoeTTCDLZOdMx5GdTkAT38iguqtq0zb4eHKpY/OHlBLTH6JyyfCjSDHsU4PnMM1gmD73DlKxc8o99ULBywstRC9N9pxWkpr+IDclN8Tctp9RwhJAReIaCWfhD5usgu1mHmmFVKwPU2++pFGaGjzLABnVQ0lmpwoY3NuLQwssJFtq0ZRTC3+ofJZHmhyVkNAiW7v1c8qP80V2BhBltO6JrLhdMBOIQwtnaXHh1QhzmZJd9i8YCy3ERYkezHUtsgxtN5MiMetRee1WFtdPkNQJ5ZVEl7g6P6hEeCbuCX+oRau/lJEgs7lamKVH3ul7Yi+/XwCg/MYzD5J3JLSjV7ejYuNmdeFkz/OYev0FJsFtDO+hGRcHcsDosuiGmzBwaL+GvVVSppYMLGti9r4MQvDRU8dy1p+nzNNleRnaWtxR1tLKenYnT7pSCTr0599hgmlg+a5vkWNBLSXVbNzUIqualfgZRqT0TLGjnRB5HbPkl4jkn3oiryz34OkyXSIYIXHNlp2o2LBZXxY3DB55nGXjHTTueghy4rOP/ZQnrtB8Ejv6BOpvZ0GlW8fZFSTOvoXam+9S68W6fqPBoDycB6Lw61wHFqxI9FgsFeVrN2oJGXhqP84eeFiTo3QB5Ws3YOT4M8wlf0OwYSXrVoph3YehY09RMRBpvQ7jZ05gkMlROLfsti/lKn1Bf1WgLv9Y1EISktLbvPfL75O80wpKQjay/uP5vjr2p05YDH2xlJOY5KauJruy5qtQfuVG1G75LN579IfaetRt/yIag2H0de71zD+ziJbsXlPDA5ogxefBxtWoa9/N7xN4nxYTEFZ5lG1Jrc7pbYSWjR09qK2G1DW5FIyePobeR3/ASE2xtJQo8FkAhZ9CLWnQkvwsOnK1xuBGYdR/+stK4v4nH0GS2VbW/BW1bD3KFbT2z0wZSWZk4ZMkoChd5ydgIXzfwb0zh1vIFMXgIiEWeiSwxJVZ+UTXSDHt/+0+TLz6vPbPUjICbOwNZvEMy4z01jKk8o91H2f0HcY0ia3ZmUA1BxU5eg6Dsc/mxf9w1nW/VkROp5VPrEe9v/qx1i1RmBuunl7aUu2jaZFZa0uGF0Jrphdh8ccigxjgGs4ztukaf0/ykrbURXF2w8J2QfLI2JnjsJl1JSXMySsEYLBruJAhF8VkJtsbMM2TCrvnOzu+GfbZP4svcZX22lwrvVyFpO7NayW85L3mwn4b8XTmweafdD6s7LLjk3t4x+7iHdtLftE5cafcav9TMKJTdAsGUaSALvtFV9JN4+542jkU8tmQn0ou9hAdokt0im7BIDrnMO3/6gerQov8L3/S+zdZP+iNo4bcMgAAAABJRU5ErkJggg==";
  var ICON_CODEX = "data:image/png;base64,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";
  var ICON_TERM = '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round"><path d="m5 7 5 5-5 5M13 17h6"/></svg>';

  // Token Monitor usageCharts.js fallbackModelColors — verbatim palette, non-vendor hues.
  var PALETTE = ["#6ab4f0", "#5fbf8a", "#a57df0", "#d97bc4", "#f0d66a", "#f06a7b"];
  // Neutral gray for unattributed (null) items only — tokens.css dark --muted hex.
  // Deliberately NOT in PALETTE so an unattributed session/device/edge never
  // masquerades as whichever member was assigned palette slot 0 (blue).
  var NEUTRAL = "#a3a19f";
  var COLS = ["member", "device", "repository", "session"];
  var COL_TITLES = { member: "成员", device: "设备", repository: "项目", session: "工作会话" };
  var TOPO_DUR = 2900; // fallback when --topo-dur cannot be parsed (TM --topo-dur: 2.9s)
  var TRAVEL_END = 0.22; // topologyBeams.js TRAVEL_END (crest arrival = delay + 0.22)
  var HOP_DELAY = { owns: 0.16, workspace: 0.62, runs: 1.08 }; // TM TOPOLOGY_HOP_DELAY {1,2,3}
  void TRAVEL_END;
  var SWEEP_HTML = '<span class="fg-sweep-border" aria-hidden="true"><span class="fg-sweep-gradient"></span></span>'
    + '<span class="fg-sweep-sheen" aria-hidden="true"><span class="fg-sweep-gradient"></span></span>';

  // Single-scroll windowing constants (must match flow-graph.css geometry):
  // fixed card height 50px + row-gap 10px -> stride 60px.
  var CARD_H = 50;
  var CARD_GAP = 10;
  var CARD_STRIDE = CARD_H + CARD_GAP;
  var VIRT_THRESHOLD = 48;
  var VIRT_OVERSCAN = 10;
  var BEAM_FULL_MAX_H = 2400;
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
  function normalizeMemberId(raw) {
    if (raw == null) return null;
    var s = String(raw).replace(/^\s+|\s+$/g, "");
    while (s.indexOf("member:") === 0) s = s.slice(7);
    return s || null;
  }
  // Pure preferred-slot hash color (standalone helper / fallback before reconcile).
  // Accepts bare memberId or "member:<id>" — both normalize to the same bare id.
  // Inside a flow graph instance, colors come from the collision-free allocator's
  // slot assignment (memberCanonicalOf / memberDisplayColorOf).
  function memberColor(memberId) {
    var bare = normalizeMemberId(memberId);
    if (!bare) return NEUTRAL;
    return PALETTE[hash32(bare) % PALETTE.length];
  }

  // Sticky collision-free allocator over Token Monitor's native 6-slot PALETTE.
  //   - owned: injective map bareId -> slot shared by active owners and soft-held
  //     reservations of absent members (bounded by PALETTE.length slots).
  //   - extra: sticky overflow slots for active members beyond palette capacity
  //     (only reachable when |active| > PALETTE.length).
  function createMemberPaletteAllocator() {
    var N = PALETTE.length;
    var has = Object.prototype.hasOwnProperty;
    function own(m, k) { return has.call(m, k); }
    var owned = Object.create(null);
    var extra = Object.create(null);

    function probeSeq(id) {
      var start = hash32(id) % N;
      var seq = [];
      for (var k = 0; k < N; k++) seq.push((start + k) % N);
      return seq;
    }

    function reconcile(memberIds) {
      var activeLookup = Object.create(null);
      (memberIds || []).forEach(function (raw) {
        var b = normalizeMemberId(raw);
        if (b) activeLookup[b] = true;
      });
      var activeIds = Object.keys(activeLookup).sort(cmp);

      // Keep sticky overflow slots only for surviving active members.
      var nextExtra = Object.create(null);
      activeIds.forEach(function (aid) { if (own(extra, aid)) nextExtra[aid] = extra[aid]; });
      extra = nextExtra;

      var nextOwned = Object.create(null);
      var slotOwner = new Array(N);
      for (var i = 0; i < N; i++) slotOwner[i] = null;

      // Pass 1 — active incumbents keep their exact previous slots (never move).
      activeIds.forEach(function (aid) {
        if (own(owned, aid)) {
          var s = owned[aid];
          if (s >= 0 && s < N && slotOwner[s] === null) {
            slotOwner[s] = aid;
            nextOwned[aid] = s;
          }
        }
      });

      // Pass 2 — absent members' reservations survive on still-free slots (soft hold).
      Object.keys(owned).sort(cmp).forEach(function (oid) {
        if (activeLookup[oid] || own(nextOwned, oid)) return;
        var s = owned[oid];
        if (s >= 0 && s < N && slotOwner[s] === null) {
          slotOwner[s] = oid;
          nextOwned[oid] = s;
        }
      });

      var pending = activeIds.filter(function (aid) { return !own(nextOwned, aid); });
      pending.sort(function (a, b) {
        var ha = hash32(a), hb = hash32(b);
        return ha !== hb ? ha - hb : cmp(a, b);
      });

      // Pass 3 — newcomers take free unreserved slots first (hash-preference probing).
      var afterFree = [];
      pending.forEach(function (pid) {
        var seq = probeSeq(pid);
        for (var k = 0; k < N; k++) {
          var s = seq[k];
          if (slotOwner[s] === null) {
            slotOwner[s] = pid;
            nextOwned[pid] = s;
            delete extra[pid];
            return;
          }
        }
        afterFree.push(pid);
      });

      // Pass 4 — active capacity pressure: only now claim slots soft-held by ABSENT
      // members. Active incumbents are never evicted or bumped.
      var stillUnslotted = [];
      afterFree.forEach(function (pid) {
        var seq = probeSeq(pid);
        for (var k = 0; k < N; k++) {
          var s = seq[k];
          var occ = slotOwner[s];
          if (occ !== null && !activeLookup[occ]) {
            delete nextOwned[occ];
            slotOwner[s] = pid;
            nextOwned[pid] = s;
            delete extra[pid];
            return;
          }
        }
        stillUnslotted.push(pid);
      });

      // Pass 5 — overflow (|active| > N): mathematically unavoidable color sharing;
      // keep sticky overflow picks, assign new overflow picks to least-loaded slot
      // with hash-probe tie-break so overflow never flickers on refresh either.
      var activeLoad = new Array(N);
      for (i = 0; i < N; i++) activeLoad[i] = 0;
      activeIds.forEach(function (aid) { if (own(nextOwned, aid)) activeLoad[nextOwned[aid]]++; });
      var newOverflow = [];
      stillUnslotted.forEach(function (pid) {
        if (own(extra, pid)) activeLoad[extra[pid]]++;
        else newOverflow.push(pid);
      });
      newOverflow.forEach(function (pid) {
        var seq = probeSeq(pid);
        var best = seq[0], bestLoad = Infinity;
        for (var k = 0; k < N; k++) {
          var s = seq[k];
          if (activeLoad[s] < bestLoad) { bestLoad = activeLoad[s]; best = s; }
        }
        extra[pid] = best;
        activeLoad[best]++;
      });

      owned = nextOwned;
    }

    function slotFor(memberId) {
      var id = normalizeMemberId(memberId);
      if (!id) return -1;
      if (own(owned, id)) return owned[id];
      if (own(extra, id)) return extra[id];
      return hash32(id) % N;
    }

    function canonicalColor(memberId) {
      var s = slotFor(memberId);
      return s < 0 ? NEUTRAL : PALETTE[s];
    }

    return {
      reconcile: reconcile,
      slotFor: slotFor,
      canonicalColor: canonicalColor,
      size: function () { return Object.keys(owned).length + Object.keys(extra).length; },
    };
  }
  // Token Monitor dashboard.js displayColor (verbatim): lift very dark hexes on glass.
  function displayColor(hex) {
    var m = /^#([0-9a-fA-F]{6})$/.exec(String(hex || ""));
    if (!m) return hex || "#6ab4f0";
    var r = parseInt(m[1].slice(0, 2), 16), g = parseInt(m[1].slice(2, 4), 16), b = parseInt(m[1].slice(4, 6), 16);
    var lum = 0.2126 * r + 0.7152 * g + 0.0722 * b;
    if (lum >= 42) return hex;
    var lift = function (c) { return Math.round(c + (205 - c) * 0.62); };
    return "rgb(" + lift(r) + ", " + lift(g) + ", " + lift(b) + ")";
  }
  function rgbToHsl(r, g, b) {
    r /= 255; g /= 255; b /= 255;
    var max = Math.max(r, g, b), min = Math.min(r, g, b);
    var h = 0, s = 0, l = (max + min) / 2;
    if (max !== min) {
      var d = max - min;
      s = l > 0.5 ? d / (2 - max - min) : d / (max + min);
      if (max === r) h = (g - b) / d + (g < b ? 6 : 0);
      else if (max === g) h = (b - r) / d + 2;
      else h = (r - g) / d + 4;
      h /= 6;
    }
    return [h, s, l];
  }
  function hslToHex(h, s, l) {
    function hue2rgb(p, q, t) {
      if (t < 0) t += 1;
      if (t > 1) t -= 1;
      if (t < 1 / 6) return p + (q - p) * 6 * t;
      if (t < 1 / 2) return q;
      if (t < 2 / 3) return p + (q - p) * (2 / 3 - t) * 6;
      return p;
    }
    var r, g, b;
    if (s === 0) { r = g = b = l; } else {
      var q = l < 0.5 ? l * (1 + s) : l + s - l * s;
      var p = 2 * l - q;
      r = hue2rgb(p, q, h + 1 / 3);
      g = hue2rgb(p, q, h);
      b = hue2rgb(p, q, h - 1 / 3);
    }
    function hex2(v) { var x = Math.max(0, Math.min(255, Math.round(v * 255))).toString(16); return x.length < 2 ? "0" + x : x; }
    return "#" + hex2(r) + hex2(g) + hex2(b);
  }
  // One source color per theme for rails, ports, borders, sweeps and pulses.
  // Dark: TM displayColor unchanged (all palette hexes have lum >= 126).
  // Light: hue & saturation preserved exactly; lightness capped at 0.34 so ALL 6
  // palette hues (including intrinsically bright gold #f0d66a and green #5fbf8a)
  // reach >= 3.4:1 WCAG non-text contrast on white / #f5f5f4 glass (at l=0.44 gold
  // was only 2.10:1 and green 2.98:1). Unattributed NEUTRAL (#a3a19f) also uses this
  // rule, yielding a legible dark neutral gray on light glass.
  var LIGHT_L_MAX = 0.34;
  function effectiveColor(hex) {
    var base = displayColor(hex);
    if (isDark()) return base;
    var m = /^#([0-9a-fA-F]{6})$/.exec(String(base));
    if (!m) return base;
    var r = parseInt(m[1].slice(0, 2), 16), g = parseInt(m[1].slice(2, 4), 16), b = parseInt(m[1].slice(4, 6), 16);
    var hsl = rgbToHsl(r, g, b);
    if (hsl[2] <= LIGHT_L_MAX) return base;
    return hslToHex(hsl[0], hsl[1], LIGHT_L_MAX);
  }
  function memberDisplayColor(memberId) {
    return effectiveColor(memberColor(memberId));
  }
  function hexToRgbTuple(hex) {
    var h = String(hex || "").replace("#", "");
    if (h.length !== 6) return "236,235,232";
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
    // Exact Token Monitor check (dashboard.js layoutTopologyBeams): computed color-scheme.
    return getComputedStyle(document.documentElement).colorScheme.trim() !== "light";
  }
  // Backend protocol SessionStatus::is_open() (crates/mypulse-protocol/src/events.rs):
  // Active | Blocked are open; Completed (ended_at set) and daemon-expired Stale
  // are non-open ("会话已过期" / completed). Device/member presence (offline,
  // stopped/paused, unknown silent heartbeat, paused flag) is deliberately NOT
  // consulted here: an open session on a paused, silent or offline device is
  // still open and must never be treated as ended.
  function isOpenSession(n) {
    if (!n) return false;
    if (n.kind !== undefined && n.kind !== "session") return false;
    return n.status === "active" || n.status === "blocked";
  }
  function sessionPriorityRank(n, execMap, id) {
    if (execMap && execMap[id]) return 0;            // 1. 正在执行 (truthful fresh confirmed)
    if (n && n.status === "active") return 1;        // 2. 近期活跃且仍开放 (open active not executing)
    return 2;                                        // 3. 其他开放会话 (open blocked etc.)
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
      if (options.reduceMotion) return !!options.reduceMotion();
      // Animations are enabled by default (explicit opt-out attribute only).
      return document.documentElement.getAttribute("data-reduce-motion") === "on";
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
      '  <div class="fg-empty" hidden>当前筛选下没有可展示的开放会话。</div>' +
      "</div>";
    container.appendChild(root);

    var stageEl = root.querySelector(".fg-stage");
    var scrollEl = root.querySelector(".fg-scroll");
    var spaceEl = root.querySelector(".fg-space");
    var gridEl = root.querySelector(".fg-grid");
    var svg = root.querySelector(".fg-edges");
    var canvas = root.querySelector(".fg-beams");
    var emptyEl = root.querySelector(".fg-empty");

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
      var topSpacer = document.createElement("div");
      topSpacer.className = "fg-virt-spacer";
      topSpacer.style.display = "none";
      var bottomSpacer = document.createElement("div");
      bottomSpacer.className = "fg-virt-spacer";
      bottomSpacer.style.display = "none";
      block.appendChild(head);
      block.appendChild(list);
      col.appendChild(block);
      gridEl.appendChild(col);
      colEls[kind] = { list: list, nEl: head.querySelector(".fg-col-n"), topSpacer: topSpacer, bottomSpacer: bottomSpacer, sliceStart: -1, sliceEnd: -1 };
    });

    // Single tooltip instance per document (glass style, Token Monitor tt-flow).
    var tipEl = document.createElement("div");
    tipEl.className = "fg-tooltip";
    tipEl.hidden = true;
    document.body.appendChild(tipEl);

    var beams = BEAMS && BEAMS.createTopologyBeamRenderer
      ? BEAMS.createTopologyBeamRenderer(canvas, {
          paused: function () { return reduceMotion() || document.hidden; }, // TM layoutTopologyBeams
          edgeAlpha: function (id) {
            // Read live per frame (never rebuild LUTs on hover). Unrelated = 0.12 like TM.
            if (!focusState) return 1;
            return focusState.edges.has(id) ? 1 : 0.12;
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
    var visibleIds = [];
    var liveVisibleSet = {};  // node ids in current live flow columns (open sessions only)
    var liveSessionSet = {};  // all open session ids (structural weights)
    var openSessByDev = {};   // device id -> open session count (for line weights)
    var openSessByDevRepo = {}; // deviceId|repoId -> open session count
    var colItems = { member: [], device: [], repository: [], session: [] };
    var lastOrder = { member: [], device: [], repository: [], session: [] };
    var positions = {};
    var ports = {};     // edge.id -> { p1, p2 }
    var nodeEls = {};
    var linkEls = {};   // edge.id -> <g>
    var restoreScrollTop = null; // pending scroll position to restore after layout
    var focusState = null; // { nodes:Set, edges:Set, hoverId }
    var measureQueued = false;
    var followUntil = 0;
    var resizeObserver = null;
    var themeObserver = null;
    var layoutTimer = 0;
    var scrollSyncQueued = false;
    var beamBaseY = 0;
    var beamWindowH = 0;
    var needClockSync = false;
    var nodeFlow = {};     // node id -> visual & flow state
    var edgeFlow = {};     // edge id -> { active, swNum, swAttr, color }
    var sessionExec = {};  // session id -> bool (fresh active session on non-offline/paused device)
    var paletteAllocator = createMemberPaletteAllocator();
    var tooltipTimer = null;
    var tipWarmUntil = 0;

    // ---- attribution indexes -------------------------------------------
    function buildIndex() {
      var memberDevices = {}, deviceMember = {}, memberRepos = {}, memberSessions = {};
      var deviceRepos = {}, repoDevices = {}, repoSessions = {}, sessionRepo = {}, sessionDevice = {}, sessionMember = {};
      var wsByWorktree = {};

      function add(map, k, v) { (map[k] = map[k] || {})[v] = true; }
      function keys(map, k) { return Object.keys(map[k] || {}); }

      // Pass A: owns edges first so deviceMember is complete regardless of edge order.
      allEdges.forEach(function (e) {
        if (e.kind === "owns") {
          add(memberDevices, e.from, e.to);
          deviceMember[e.to] = e.from;
        }
      });
      // Device detail fallback when an owns edge was filtered out of the payload.
      Object.keys(nodeById).forEach(function (id) {
        var n = nodeById[id];
        if (n.kind !== "device" || deviceMember[id]) return;
        var dm = n.detail ? normalizeMemberId(n.detail.member_id) : null;
        if (dm) {
          var mNode = "member:" + dm;
          deviceMember[id] = mNode;
          add(memberDevices, mNode, id);
        }
      });

      allEdges.forEach(function (e) {
        if (e.kind === "workspace") {
          add(deviceRepos, e.from, e.to);
          add(repoDevices, e.to, e.from);
          var mid2 = deviceMember[e.from] || (e.detail && e.detail.member_id ? normalizeMemberId(e.detail.member_id) : null);
          if (mid2) {
            var mKey = String(mid2).indexOf("member:") === 0 ? mid2 : "member:" + mid2;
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
        var rawDev = d.device_id || n.device_id || null;
        var dev = rawDev ? (String(rawDev).indexOf("device:") === 0 ? String(rawDev) : "device:" + rawDev) : null;
        var repo = sessionRepo[id] || (d.repository_id ? "repo:" + d.repository_id : null);
        if (!dev && d.workspace_id && wsByWorktree[d.workspace_id]) dev = wsByWorktree[d.workspace_id].from;
        var dMid = normalizeMemberId(d.member_id);
        var mid = dMid ? "member:" + dMid : null;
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

    // Canonical BARE member id for any node id (member:/device:/session:) — single
    // identity key shared by member card, device card, session card and all rails.
    function nodeMemberId(id) {
      if (!id) return null;
      var s = String(id);
      if (s.indexOf("member:") === 0) return normalizeMemberId(s);
      if (idx) {
        if (idx.deviceMember[s]) return normalizeMemberId(idx.deviceMember[s]);
        if (idx.sessionMember[s]) return normalizeMemberId(idx.sessionMember[s]);
      }
      var n = nodeById[s];
      if (n && n.detail && n.detail.member_id) return normalizeMemberId(n.detail.member_id);
      return null;
    }

    function edgeMemberId(e) {
      if (e.ownerMember !== undefined) return normalizeMemberId(e.ownerMember);
      if (e.kind === "owns") return nodeMemberId(e.from);
      if (e.kind === "workspace") return nodeMemberId(e.from);
      if (e.kind === "runs") return nodeMemberId(e.to); // session's owner, not shared repo's
      return null;
    }

    // Instance display color from collision-free slot assignment (theme-aware).
    // Unattributed (null) items get NEUTRAL muted gray, never a member palette hue.
    function memberDisplayColorOf(memberId) {
      return effectiveColor(paletteAllocator.canonicalColor(memberId));
    }

    // ---- lineage (membership-exact) ------------------------------------
    function lineageForNode(id) {
      var nodes = new Set();
      var edges = new Set();
      var kind = nodeById[id] ? nodeById[id].kind : null;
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
      }
      // Closed (non-open) sessions are never rendered in the live flow: prune them
      // from lineage sets so hover attributes only ever match live nodes.
      var liveNodes = new Set();
      nodes.forEach(function (nid) {
        var nn = nodeById[nid];
        if (nn && nn.kind === "session" && !isOpenSession(nn)) return;
        liveNodes.add(nid);
      });
      var liveEdges = new Set();
      edges.forEach(function (eid) {
        var ee = edgeById[eid];
        if (ee && ee.kind === "runs") {
          var sn = nodeById[ee.to];
          if (!sn || !isOpenSession(sn)) return;
        }
        liveEdges.add(eid);
      });
      return { nodes: liveNodes, edges: liveEdges };
    }

    function applyFocus(nextFocus) {
      focusState = nextFocus;
      // Beams read focusState inside their per-frame edgeAlpha callback — no
      // beams.update() call on hover (zero LUT rebuilds, identical to Token Monitor).
      if (!focusState) {
        stageEl.removeAttribute("data-focus");
        Object.keys(nodeEls).forEach(function (id) { nodeEls[id].removeAttribute("data-related"); });
        Object.keys(linkEls).forEach(function (id) { linkEls[id].removeAttribute("data-related"); });
        return;
      }
      stageEl.setAttribute("data-focus", "true");
      var nSet = new Set(focusState.nodes), eSet = new Set(focusState.edges);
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

    // ---- truthful execution / recent / online state model ----------------
    // Six business states (all cards keep opacity:1 when not hovered):
    //   executing (正在执行/工作中/执行中): fresh confirmed open work, dynamic sweep + beams
    //   recent    (近期活跃): open session/device work present, last server confirmation
    //                         outside the freshness window -> static, no sweep/beams
    //   idle      (在线): online heartbeat, no executing session -> static
    //   stale     (静默): status stale or heartbeat overdue (unknown) -> static
    //   paused    (已暂停): stopped or device paused -> static
    //   offline   (离线): offline -> static
    // (blocked = 受阻 red status text; completed = clean card.)
    function computeFlowStates() {
      sessionExec = {};
      nodeFlow = {};
      var ids = Object.keys(nodeById);

      function baseFlow(kind, accent) {
        return {
          kind: kind, executing: false, stateKind: "", statusText: null, statusCls: "",
          accent: accent, activeColors: [], multi: false, inLive: false, outLive: false,
        };
      }

      // Pass 1 — open sessions (closed/history sessions are excluded from live flow).
      ids.forEach(function (id) {
        var n = nodeById[id];
        if (n.kind !== "session" || !isOpenSession(n)) return;
        var d = n.detail || {};
        var st = n.status || "";
        var devId = idx.sessionDevice[id] || (d.device_id ? "device:" + d.device_id : null);
        var devNode = devId && nodeById[devId];
        var devUnavailable = !!(devNode && (
          devNode.status === "offline" || devNode.status === "stopped" || devNode.status === "unknown"
          || (devNode.detail && devNode.detail.paused === true)
        ));
        var om = nodeMemberId(id); // canonical BARE member id — same key as member/device/rails
        var flow = baseFlow("session", memberDisplayColorOf(om));
        if (st === "blocked") {
          flow.stateKind = "blocked"; flow.statusText = "受阻"; flow.statusCls = "is-blocked";
        } else if (st === "stale") {
          flow.stateKind = "stale"; flow.statusText = "静默"; flow.statusCls = "is-muted";
        } else if (st === "completed") {
          flow.stateKind = "completed";
        } else if (st === "active" && n.confidence === "observed" && !devUnavailable) {
          // Exact backend graph.rs runs.active predicate: status_open && fresh,
          // additionally guarded against offline/stopped/paused/unknown device.
          flow.stateKind = "executing"; flow.executing = true;
          flow.statusText = "执行中"; flow.statusCls = "is-live";
          sessionExec[id] = true;
        } else if (st === "active") {
          flow.stateKind = "recent"; flow.statusText = "近期活跃"; flow.statusCls = "is-recent";
        } else {
          flow.stateKind = "recent";
        }
        nodeFlow[id] = flow;
      });

      // Pass 2 — devices (working presence + non-paused + at least one executing session).
      ids.forEach(function (id) {
        var n = nodeById[id];
        if (n.kind !== "device") return;
        var d = n.detail || {};
        var st = n.status || "";
        var om = nodeMemberId(id); // canonical BARE member id
        var flow = baseFlow("device", memberDisplayColorOf(om));
        if (st === "offline") { flow.stateKind = "offline"; flow.statusText = "离线"; flow.statusCls = "is-muted"; }
        else if (st === "idle") { flow.stateKind = "idle"; flow.statusText = "在线"; flow.statusCls = "is-muted"; }
        else if (st === "stopped" || d.paused === true) { flow.stateKind = "paused"; flow.statusText = "已暂停"; flow.statusCls = "is-muted"; }
        else if (st === "unknown") { flow.stateKind = "stale"; flow.statusText = "静默"; flow.statusCls = "is-muted"; }
        else if (st === "working") {
          var hasExec = false;
          for (var sid in sessionExec) {
            if (sessionExec.hasOwnProperty(sid) && sessionExec[sid] && idx.sessionDevice[sid] === id) { hasExec = true; break; }
          }
          if (hasExec) { flow.executing = true; flow.stateKind = "executing"; flow.statusText = "工作中"; flow.statusCls = "is-live"; }
          else { flow.stateKind = "recent"; flow.statusText = "近期活跃"; flow.statusCls = "is-recent"; }
        }
        nodeFlow[id] = flow;
      });

      // Pass 3 — members (working presence + at least one executing device).
      ids.forEach(function (id) {
        var n = nodeById[id];
        if (n.kind !== "member") return;
        var st = n.status || "";
        var mid = nodeMemberId(id);
        var flow = baseFlow("member", memberDisplayColorOf(mid));
        if (st === "offline") { flow.stateKind = "offline"; flow.statusText = "离线"; flow.statusCls = "is-muted"; }
        else if (st === "idle") { flow.stateKind = "idle"; flow.statusText = "在线"; flow.statusCls = "is-muted"; }
        else if (st === "stopped") { flow.stateKind = "paused"; flow.statusText = "已暂停"; flow.statusCls = "is-muted"; }
        else if (st === "unknown") { flow.stateKind = "stale"; flow.statusText = "静默"; flow.statusCls = "is-muted"; }
        else if (st === "working") {
          var hasExec = false;
          Object.keys(idx.memberDevices[id] || {}).forEach(function (did) {
            if (nodeFlow[did] && nodeFlow[did].executing) hasExec = true;
          });
          if (hasExec) { flow.executing = true; flow.stateKind = "executing"; flow.statusText = "工作中"; flow.statusCls = "is-live"; }
          else { flow.stateKind = "recent"; flow.statusText = "近期活跃"; flow.statusCls = "is-recent"; }
        }
        nodeFlow[id] = flow;
      });

      // Pass 4 — repositories: executing iff >=1 executing session runs in this repo.
      // Shared repositories with multiple executing members use TM's multi-band
      // has-tool-gradient; single member uses single-color sweep; colors ordered by
      // sorted memberId so refresh never shuffles band order.
      ids.forEach(function (id) {
        var n = nodeById[id];
        if (n.kind !== "repository") return;
        var memberIds = {};
        Object.keys(sessionExec).forEach(function (sid) {
          if (!sessionExec[sid]) return;
          if (idx.sessionRepo[sid] !== id) return;
          var om = nodeMemberId(sid);
          if (om) memberIds[om] = true;
        });
        var mids = Object.keys(memberIds).sort();
        var flow = baseFlow("repository", "rgba(var(--overlay-rgb), 0.45)");
        var colors = [];
        mids.forEach(function (m) { var c = memberDisplayColorOf(m); if (colors.indexOf(c) < 0) colors.push(c); });
        flow.activeColors = colors;
        if (colors.length > 0) {
          flow.executing = true;
          flow.stateKind = "executing";
          flow.accent = colors[0];
          flow.multi = colors.length > 1;
        }
        nodeFlow[id] = flow;
      });
    }

    function sessionMatchesWorkspaceEdge(sid, e) {
      var sd = (nodeById[sid] && nodeById[sid].detail) || {};
      var ews = (e.detail && e.detail.workspace_id) || null;
      if (sd.workspace_id && ews) return sd.workspace_id === ews;
      return idx.sessionDevice[sid] === e.from && idx.sessionRepo[sid] === e.to;
    }

    // Structural weights (independent of active state) for TM width formula sw = 1.15 + share*0.85.
    // Counted over real OPEN sessions only, so thousands of historical sessions
    // never dilute live connection widths.
    function computeEdgeFlows() {
      function edgeWeight(e) {
        if (e.kind === "runs") return 1;
        if (e.kind === "owns") return openSessByDev[e.to] || 0;
        if (e.kind === "workspace") return openSessByDevRepo[e.from + "|" + e.to] || 0;
        return 1;
      }

      var denomByKey = {};
      allEdges.forEach(function (e) {
        if (e.kind !== "owns" && e.kind !== "workspace" && e.kind !== "runs") return;
        var gk = e.kind + "|" + e.from;
        denomByKey[gk] = (denomByKey[gk] || 0) + edgeWeight(e);
      });

      // Reset per-side port liveness, then derive from active live edges below.
      Object.keys(nodeFlow).forEach(function (id) { nodeFlow[id].inLive = false; nodeFlow[id].outLive = false; });

      edgeFlow = {};
      allEdges.forEach(function (e) {
        if (!visEdgeIdsMap[e.id] && !edgeById[e.id]) return;
        var om = edgeMemberId(e);
        var color = memberDisplayColorOf(om);
        var active = false;
        if (e.kind === "owns") {
          active = !!(nodeFlow[e.from] && nodeFlow[e.from].executing && nodeFlow[e.to] && nodeFlow[e.to].executing);
        } else if (e.kind === "workspace") {
          if (nodeFlow[e.from] && nodeFlow[e.from].executing && nodeFlow[e.to] && nodeFlow[e.to].executing) {
            for (var sid in sessionExec) {
              if (sessionExec.hasOwnProperty(sid) && sessionExec[sid] && sessionMatchesWorkspaceEdge(sid, e)) { active = true; break; }
            }
          }
        } else if (e.kind === "runs") {
          active = !!sessionExec[e.to] && (!idx.sessionRepo[e.to] || idx.sessionRepo[e.to] === e.from);
        }
        var w = edgeWeight(e);
        var gk = e.kind + "|" + e.from;
        var denom = denomByKey[gk] || 0;
        var share = denom > 0 ? Math.max(0, Math.min(1, w / denom)) : 0;
        var swNum = Math.round((1.15 + share * 0.85) * 100) / 100; // TM layoutTopologyLinks exact formula
        edgeFlow[e.id] = { active: active, swNum: swNum, swAttr: swNum.toFixed(2), color: color, share: share };

        var drawn = !!visEdgeIdsMap[e.id];
        if (active && drawn) {
          if (nodeFlow[e.from]) nodeFlow[e.from].outLive = true;
          if (nodeFlow[e.to]) nodeFlow[e.to].inLive = true;
        }
      });
    }

    function buildColumns() {
      computeFlowStates();
      liveSessionSet = {};
      openSessByDev = {};
      openSessByDevRepo = {};
      Object.keys(nodeById).forEach(function (id) {
        var n = nodeById[id];
        if (n.kind !== "session" || !isOpenSession(n)) return;
        liveSessionSet[id] = true;
        var sd = idx.sessionDevice[id];
        var sr = idx.sessionRepo[id];
        if (sd) {
          openSessByDev[sd] = (openSessByDev[sd] || 0) + 1;
          if (sr) {
            var k = sd + "|" + sr;
            openSessByDevRepo[k] = (openSessByDevRepo[k] || 0) + 1;
          }
        }
      });

      var keep = computeVisibleSet();
      function ok(id) { return !keep || keep.has(id); }

      var members = [], devices = [], repos = [], sessions = [];
      Object.keys(nodeById).forEach(function (id) {
        var n = nodeById[id];
        if (!ok(id)) return;
        if (n.kind === "member") members.push(id);
        else if (n.kind === "device") devices.push(id);
        else if (n.kind === "repository") repos.push(id);
        else if (n.kind === "session" && isOpenSession(n)) sessions.push(id); // exclude ended/history only
      });
      members.sort(function (a, b) { return cmp(nodeById[a].label, nodeById[b].label) || cmp(a, b); });
      lastOrder.member = members.slice();
      var mPos = {};
      members.forEach(function (m, i) { mPos[m] = i; });

      // Devices: no hard count limit, no fold; grouped under their member so owns lines don't cross.
      var devicesOrdered = sortStable("device", devices, devices.slice().sort(function (a, b) {
        var ma = mPos[idx.deviceMember[a]] !== undefined ? mPos[idx.deviceMember[a]] : 999;
        var mb = mPos[idx.deviceMember[b]] !== undefined ? mPos[idx.deviceMember[b]] : 999;
        if (ma !== mb) return ma - mb;
        return cmp(nodeById[a].label, nodeById[b].label) || cmp(a, b);
      }));

      // Repositories: barycenter of connected members -> fewer crossings. No count limit.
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
      var reposOrdered = sortStable("repository", repos, repos.slice().sort(function (a, b) {
        var ba = repoBary(a), bb = repoBary(b);
        if (ba !== bb) return ba - bb;
        return cmp(nodeById[a].label, nodeById[b].label) || cmp(a, b);
      }));
      var rPos = {};
      reposOrdered.forEach(function (r, i) { rPos[r] = i; });

      var dPos = {};
      devicesOrdered.forEach(function (d, i) { dPos[d] = i; });
      function sessionRank(s) {
        var r = idx.sessionRepo[s];
        var rp = r && rPos[r] !== undefined ? rPos[r] : 999;
        var om = idx.sessionMember[s] || "";
        var mp = om && mPos[om] !== undefined ? mPos[om] : 999;
        var d = idx.sessionDevice[s];
        var dp = d && dPos[d] !== undefined ? dPos[d] : 9999;
        return [rp, mp, dp];
      }
      // Strict display priority (deterministic, never overrides priority via previous order):
      //   0: 正在执行 -> 1: 近期活跃且仍开放 (open active) -> 2: 其他开放会话 (blocked).
      // Ties use barycenter (repo -> member -> device) and label so geometry stays clean.
      var sessionsOrdered = sessions.slice().sort(function (a, b) {
        var sa = sessionPriorityRank(nodeById[a], sessionExec, a);
        var sb = sessionPriorityRank(nodeById[b], sessionExec, b);
        if (sa !== sb) return sa - sb;
        var ra = sessionRank(a), rb = sessionRank(b);
        for (var i = 0; i < 3; i++) if (ra[i] !== rb[i]) return ra[i] - rb[i];
        return cmp(nodeById[a].label, nodeById[b].label) || cmp(a, b);
      });
      lastOrder.session = sessionsOrdered.slice();

      colItems = {
        member: members.map(function (id) { return { id: id }; }),
        device: devicesOrdered.map(function (id) { return { id: id }; }),
        repository: reposOrdered.map(function (id) { return { id: id }; }),
        session: sessionsOrdered.map(function (id) { return { id: id }; }),
      };

      visibleIds = [];
      liveVisibleSet = {};
      COLS.forEach(function (kind) {
        colItems[kind].forEach(function (it) {
          visibleIds.push(it.id);
          liveVisibleSet[it.id] = true;
        });
      });

      var visibleSet = {};
      visibleIds.forEach(function (id) { visibleSet[id] = true; });
      var visEdgeIds = [];
      allEdges.forEach(function (e) {
        if (visibleSet[e.from] && visibleSet[e.to]) visEdgeIds.push(e.id);
      });
      visEdgeIdsMap = {};
      visEdgeIds.forEach(function (id) { visEdgeIdsMap[id] = true; });

      computeEdgeFlows();
    }
    var visEdgeIdsMap = {};

    // ---- DOM -----------------------------------------------------------
    // Node-level shared ports (Token Monitor `.topo-port` model): member has a
    // single right (out) port; device and repository have one port on each
    // side; a session has a single left (in) port. All in-edges share the left
    // anchor and all out-edges share the right anchor, both at the vertical
    // center of the card edge — no per-edge port fan-out.
    function portsHtml(kind, id) {
      var flow = nodeFlow[id] || {};
      var inCls = "fg-port fg-port-in" + (flow.inLive ? " is-live" : "");
      var outCls = "fg-port fg-port-out" + (flow.outLive ? " is-live" : "");
      var inSpan = '<span class="' + inCls + '" data-port="in:' + esc(id) + '" aria-hidden="true"></span>';
      var outSpan = '<span class="' + outCls + '" data-port="out:' + esc(id) + '" aria-hidden="true"></span>';
      if (kind === "member") return outSpan;
      if (kind === "device" || kind === "repository") return inSpan + outSpan;
      if (kind === "session") return inSpan;
      return "";
    }

    function kindIconHtml(kind) {
      if (kind === "member") return '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><circle cx="12" cy="8" r="3.3"/><path d="M5.2 19.4c.7-3.3 3.4-5.3 6.8-5.3s6.1 2 6.8 5.3"/></svg>';
      if (kind === "device") return '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><rect x="4" y="5" width="16" height="10.5" rx="1.8"/><path d="M2.5 18.5h19"/></svg>';
      if (kind === "repository") return '<svg viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round"><path d="M3.5 7.2A1.7 1.7 0 0 1 5.2 5.5h4l2 2.2h7.6a1.7 1.7 0 0 1 1.7 1.7v7.4a1.7 1.7 0 0 1-1.7 1.7H5.2a1.7 1.7 0 0 1-1.7-1.7z"/></svg>';
      return "";
    }

    function nodeAccentOf(n) {
      var flow = nodeFlow[n.id];
      if (flow && flow.accent) return flow.accent;
      return memberDisplayColorOf(nodeMemberId(n.id));
    }

    function workspaceGradientOf(n) {
      var flow = nodeFlow[n.id];
      if (flow && flow.multi && flow.activeColors.length > 1) {
        // Exact Token Monitor hub multi-tool gradient syntax (dashboard.js hubsHtml).
        return "linear-gradient(115deg, " + flow.activeColors.map(function (c) {
          return "color-mix(in srgb, " + c + " 54%, transparent)";
        }).join(", ") + ")";
      }
      return "";
    }

    function applyNodeVars(el, n) {
      var accent = nodeAccentOf(n);
      el.style.setProperty("--node-accent", accent);
      el.style.setProperty("--node-color", accent);
      if (accent.charAt(0) === "#") el.style.setProperty("--node-rgb", hexToRgbTuple(accent));
      else el.style.setProperty("--node-rgb", "236,235,232");
      var wg = workspaceGradientOf(n);
      if (wg) {
        el.style.setProperty("--workspace-gradient", wg);
        el.setAttribute("data-workspace-gradient", wg);
      } else {
        el.style.removeProperty("--workspace-gradient");
        el.removeAttribute("data-workspace-gradient");
      }
      el.setAttribute("data-state-kind", (nodeFlow[n.id] && nodeFlow[n.id].stateKind) || "idle");
    }

    function cardInnerHtml(n) {
      var kind = n.kind;
      var id = n.id;
      var flow = nodeFlow[id];
      var iconHtml = "";
      if (kind === "session") {
        iconHtml = '<span class="fg-tool">' + toolIconHtml(n.source || (n.detail && n.detail.source)) + "</span>";
      } else {
        iconHtml = '<span class="fg-tool fg-kind-icon" aria-hidden="true">' + kindIconHtml(kind) + "</span>";
      }
      var rightHtml = "";
      if (flow && flow.statusText) rightHtml = '<span class="fg-state ' + flow.statusCls + '">' + esc(flow.statusText) + "</span>";
      else if (kind === "repository" && n.detail && n.detail.open_sessions) rightHtml = '<span class="fg-num">' + n.detail.open_sessions + "</span>";
      var sweep = flow && flow.executing
        ? (flow.multi ? '<span class="fg-workspace-border" aria-hidden="true"></span>' : SWEEP_HTML)
        : "";
      return portsHtml(kind, id) +
        '<div class="fg-line1">' + iconHtml +
        '<span class="fg-title">' + esc(n.label || "") + "</span>" + rightHtml +
        "</div>" + sweep;
    }

    function nodeClass(data, id) {
      var cls = "fg-node fg-" + data.kind;
      var flow = nodeFlow[id];
      var active = flow ? flow.executing : (data.status === "working" || data.status === "active");
      if (active) cls += " is-active";
      if (flow && flow.multi) cls += " has-tool-gradient";
      if (data.status) cls += " fg-status-" + data.status;
      if (selectedId === id) cls += " fg-selected";
      if (data.confidence === "stale") cls += " fg-stale";
      return cls;
    }

    function nodeHtml(n) {
      var el = document.createElement("div");
      el.className = nodeClass(n, n.id);
      el.setAttribute("data-node-id", n.id);
      el.setAttribute("data-kind", n.kind);
      applyNodeVars(el, n);
      el.setAttribute("role", "listitem");
      el.tabIndex = 0;
      el.setAttribute("aria-label", (n.label || n.id) + "，" + (nodeFlow[n.id] && nodeFlow[n.id].statusText ? nodeFlow[n.id].statusText : statusLabel(n.status || "")));
      el.innerHTML = cardInnerHtml(n);
      return el;
    }

    var selectedId = null;

    function syncNode(id, force) {
      var data = nodeById[id];
      if (!data) return null;
      var cur = nodeEls[id];
      var flow = nodeFlow[id] || {};
      var sig = (data.label || "") + "|" + (data.status || "")
        + "|" + (data.source || "") + "|" + (data.kind || "")
        + "|" + (data.detail && data.detail.open_sessions || 0)
        + "|" + (flow.executing ? 1 : 0) + "|" + (flow.stateKind || "")
        + "|" + (flow.statusText || "") + "|" + (flow.inLive ? 1 : 0) + "|" + (flow.outLive ? 1 : 0)
        + "|" + (flow.multi ? 1 : 0) + "|" + (flow.activeColors || []).join(",");
      if (!cur) {
        cur = nodeHtml(data);
        cur._sig = sig;
        nodeEls[id] = cur;
      } else if (cur._sig !== sig) {
        cur.className = nodeClass(data, id);
        cur.innerHTML = cardInnerHtml(data);
        applyNodeVars(cur, data);
        cur._sig = sig;
        cur.setAttribute("aria-label", (data.label || id) + "，" + (flow.statusText || statusLabel(data.status || "")));
        needClockSync = true;
      }
      applyNodeVars(cur, data);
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

    // Windowed slice for one column inside the single shared .fg-scroll container.
    // Top/bottom spacer heights include exact flex row-gap compensation so the
    // browser's own layout places every mounted card at its exact logical offset
    // and total scroll height equals the unwindowed height to the pixel.
    function sliceForColumn(kind) {
      var total = colItems[kind].length;
      if (total <= VIRT_THRESHOLD) return { start: 0, end: total };
      var viewH = Math.max(200, scrollEl.clientHeight || 410);
      var top = scrollEl.scrollTop || 0;
      var start = Math.max(0, Math.floor(top / CARD_STRIDE) - VIRT_OVERSCAN);
      var end = Math.min(total, Math.ceil((top + viewH) / CARD_STRIDE) + VIRT_OVERSCAN);
      return { start: start, end: end };
    }

    function updateColumnWindow(kind, force) {
      var col = colEls[kind];
      var items = colItems[kind];
      var s = sliceForColumn(kind);
      if (!force && s.start === col.sliceStart && s.end === col.sliceEnd) return false;
      col.sliceStart = s.start;
      col.sliceEnd = s.end;
      var total = items.length;
      var wanted = [];
      if (s.start > 0) {
        col.topSpacer.style.height = (s.start * CARD_STRIDE - CARD_GAP) + "px";
        col.topSpacer.style.display = "block";
        wanted.push(col.topSpacer);
      } else {
        col.topSpacer.style.display = "none";
      }
      for (var i = s.start; i < s.end; i++) {
        var el = syncNode(items[i].id, false);
        if (el) wanted.push(el);
      }
      if (s.end < total) {
        col.bottomSpacer.style.height = ((total - s.end) * CARD_STRIDE - CARD_GAP) + "px";
        col.bottomSpacer.style.display = "block";
        wanted.push(col.bottomSpacer);
      } else {
        col.bottomSpacer.style.display = "none";
      }
      col.nEl.textContent = String(total);
      reconcileList(col.list, wanted);
      return true;
    }

    function renderColumnsDom() {
      // Preserve user's scroll position across SSE/live refreshes (never jump to top).
      var savedTop = scrollEl.scrollTop || 0;
      var savedLeft = scrollEl.scrollLeft || 0;
      if (graph) buildColumns();
      var prevPos = captureRects();
      var leaving = [];
      COLS.forEach(function (kind) { updateColumnWindow(kind, true); });

      Object.keys(nodeEls).forEach(function (id) {
        var el = nodeEls[id];
        if (!el || el.parentNode || liveVisibleSet[id]) return;
        if (!reduceMotion() && !document.hidden) leaving.push(el);
        delete nodeEls[id];
      });

      emptyEl.hidden = visibleIds.length > 0;
      gridEl.style.minHeight = Math.max(scrollEl.clientHeight, 260) + "px";
      scrollEl.scrollTop = savedTop;
      scrollEl.scrollLeft = savedLeft;
      restoreScrollTop = savedTop;
      if (focusState) applyFocus(focusState);
      needClockSync = true;
      scheduleMeasure();
      syncFlowAnimationClock();
      playFlip(prevPos, leaving);
    }

    function scheduleScrollSync() {
      if (scrollSyncQueued) return;
      scrollSyncQueued = true;
      requestAnimationFrame(function () {
        scrollSyncQueued = false;
        if (!graph) return;
        var changed = false;
        COLS.forEach(function (kind) { if (updateColumnWindow(kind, false)) changed = true; });
        if (changed) syncFlowAnimationClock();
        measureAndDraw();
      });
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
          Array.prototype.forEach.call(ghost.querySelectorAll("[data-port]"), function (pt) { pt.removeAttribute("data-port"); });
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
      return out;
    }

    // Token Monitor topologyDurationMs (verbatim logic, parsed from --topo-dur).
    function topologyDurationMs() {
      var m = /^\s*([\d.]+)(ms|s)\s*$/.exec(getComputedStyle(stageEl).getPropertyValue("--topo-dur"));
      return m ? Number(m[1]) * (m[2] === "s" ? 1000 : 1) : TOPO_DUR;
    }

    // Token Monitor syncTopologyAnimationClock: join the document clock even when
    // a card or link appears mid-cycle, so CSS sweeps and canvas beams hand over.
    function syncFlowAnimationClock() {
      needClockSync = false;
      var anims = stageEl.getAnimations ? stageEl.getAnimations({ subtree: true }) : [];
      for (var i = 0; i < anims.length; i++) {
        var a = anims[i];
        if (a.animationName && a.animationName.indexOf("fg") === 0 && a.startTime !== 0) {
          try { a.startTime = 0; } catch (e) { /* ignore detached animation */ }
        }
      }
    }

    function measurePositions() {
      var svgRect = svg.getBoundingClientRect();
      positions = {};
      visibleIds.forEach(function (id) {
        var el = nodeEls[id];
        if (!el || !el.isConnected || !el.parentNode) return;
        var r = el.getBoundingClientRect();
        // SVG content coordinates — scroll offsets cancel because both rects move together.
        positions[id] = { x: r.left - svgRect.left, y: r.top - svgRect.top, w: r.width, h: r.height };
      });
    }

    function updateBeamCanvas(layoutH, scrollH) {
      if (layoutH <= BEAM_FULL_MAX_H) {
        beamBaseY = 0;
        beamWindowH = layoutH;
        canvas.style.top = "";
        canvas.style.height = "";
        canvas.style.bottom = "";
        return;
      }
      var winH = Math.min(layoutH, Math.min(2400, Math.max(800, scrollH * 2)));
      var maxBase = Math.max(0, layoutH - winH);
      beamBaseY = Math.max(0, Math.min(maxBase, (scrollEl.scrollTop || 0) - Math.round((winH - scrollH) / 2)));
      beamWindowH = winH;
      canvas.style.top = Math.round(beamBaseY) + "px";
      canvas.style.height = winH + "px";
      canvas.style.bottom = "auto";
    }

    function measureAndDraw() {
      if (!graph) return;
      var scrollH = scrollEl.clientHeight;
      gridEl.style.minHeight = Math.max(scrollH, 260) + "px";
      if (restoreScrollTop !== null) {
        var target = restoreScrollTop;
        restoreScrollTop = null;
        if (Math.abs((scrollEl.scrollTop || 0) - target) > 0.5) scrollEl.scrollTop = target;
      }
      var svgRect = svg.getBoundingClientRect();
      layoutW = Math.max(1, Math.round(svgRect.width || spaceEl.clientWidth));
      layoutH = Math.max(1, Math.round(svgRect.height || Math.max(spaceEl.offsetHeight, scrollH, 260)));
      var vb = "0 0 " + layoutW + " " + layoutH;
      if (svg.getAttribute("viewBox") !== vb) svg.setAttribute("viewBox", vb);
      svg.removeAttribute("width");
      svg.removeAttribute("height");

      updateBeamCanvas(layoutH, scrollH);
      measurePositions();
      drawLinks();
      refreshBeams();

      if (performance.now() < followUntil) {
        scheduleMeasureFollow();
      }
    }
    var layoutW = 900, layoutH = 400;
    var measureFollowQueued = false;
    function scheduleMeasureFollow() {
      if (measureFollowQueued) return;
      measureFollowQueued = true;
      requestAnimationFrame(function () {
        measureFollowQueued = false;
        if (graph) {
          var svgRect = svg.getBoundingClientRect();
          layoutW = Math.max(1, Math.round(svgRect.width || layoutW));
          layoutH = Math.max(1, Math.round(svgRect.height || layoutH));
          var vb = "0 0 " + layoutW + " " + layoutH;
          if (svg.getAttribute("viewBox") !== vb) svg.setAttribute("viewBox", vb);
          updateBeamCanvas(layoutH, scrollEl.clientHeight);
          measurePositions();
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

    // Token Monitor anchor model: measure real DOM [data-port] rect centers relative
    // to the SVG rect. One shared port per node side — all links on that side start
    // or end at the exact port center (verified identical in WebKit and Chromium).
    function computePorts(edges) {
      ports = {};
      var svgRect = svg.getBoundingClientRect();
      var sxScale = svgRect.width > 0 ? layoutW / svgRect.width : 1;
      var syScale = svgRect.height > 0 ? layoutH / svgRect.height : 1;
      var portAnchors = {};
      var els = gridEl.querySelectorAll("[data-port]");
      for (var i = 0; i < els.length; i++) {
        var pr = els[i].getBoundingClientRect();
        if (pr.width <= 0 && pr.height <= 0) continue;
        portAnchors[els[i].getAttribute("data-port")] = {
          x: (pr.left + pr.width / 2 - svgRect.left) * sxScale,
          y: (pr.top + pr.height / 2 - svgRect.top) * syScale,
        };
      }
      edges.forEach(function (e) {
        var a = positions[e.from], b = positions[e.to];
        var p1 = portAnchors["out:" + e.from];
        var p2 = portAnchors["in:" + e.to];
        if (!p1 && a) p1 = { x: (a.x + a.w + 0.25) * sxScale, y: (a.y + a.h / 2) * syScale };
        if (!p2 && b) p2 = { x: (b.x - 0.25) * sxScale, y: (b.y + b.h / 2) * syScale };
        if (p1 && p2) ports[e.id] = { p1: p1, p2: p2 };
      });
    }

    function pathD(p1, p2) {
      // Exact Token Monitor control point formula (dashboard.js layoutTopologyLinks
      // and topologyBeams.js buildPathLut): dx = max(24, (p2.x - p1.x) * 0.48).
      var dx = Math.max(24, (p2.x - p1.x) * 0.48);
      return "M" + p1.x.toFixed(1) + "," + p1.y.toFixed(1) + " C" + (p1.x + dx).toFixed(1) + "," + p1.y.toFixed(1) + " " + (p2.x - dx).toFixed(1) + "," + p2.y.toFixed(1) + " " + p2.x.toFixed(1) + "," + p2.y.toFixed(1);
    }

    function linkHtml(e) {
      var NS = "http://www.w3.org/2000/svg";
      var g = document.createElementNS(NS, "g");
      g.setAttribute("class", "fg-link");
      g.setAttribute("data-edge-id", e.id);
      g.setAttribute("data-from", e.from);
      g.setAttribute("data-to", e.to);
      var rail = document.createElementNS(NS, "path");
      rail.setAttribute("class", "fg-rail");
      rail.setAttribute("fill", "none");
      g.appendChild(rail);
      return g;
    }

    function drawLinks() {
      computeEdgeFlowsSafe();
      var edges = visibleEdges();
      computePorts(edges);
      var seen = {};
      edges.forEach(function (e) {
        var pp = ports[e.id];
        if (!pp) return;
        seen[e.id] = true;
        var g = linkEls[e.id];
        if (!g) {
          g = linkHtml(e);
          svg.appendChild(g);
          linkEls[e.id] = g;
          needClockSync = true;
        }
        var ef = edgeFlow[e.id] || { active: false, swAttr: "1.30", color: memberDisplayColorOf(null) };
        var path = g.children[0];
        var d = pathD(pp.p1, pp.p2);
        if (path.getAttribute("d") !== d) { path.setAttribute("d", d); needClockSync = true; }
        if (path.getAttribute("stroke") !== ef.color) path.setAttribute("stroke", ef.color);
        if (path.getAttribute("stroke-width") !== ef.swAttr) path.setAttribute("stroke-width", ef.swAttr);
        var cls = "fg-rail" + (ef.active ? " is-active" : "");
        if (path.getAttribute("class") !== cls) { path.setAttribute("class", cls); needClockSync = true; }
      });
      Object.keys(linkEls).forEach(function (id) {
        if (!seen[id]) { linkEls[id].remove(); delete linkEls[id]; needClockSync = true; }
      });
      if (focusState) applyFocus(focusState);
      if (needClockSync) syncFlowAnimationClock();
    }

    function computeEdgeFlowsSafe() {
      if (graph && idx) computeEdgeFlows();
    }

    function refreshBeams() {
      if (!beams) return;
      var dur = topologyDurationMs();
      var dark = isDark();
      if (reduceMotion()) {
        beams.update([], { width: layoutW, height: beamWindowH || layoutH, durationMs: dur, dark: dark, dpr: window.devicePixelRatio || 1 });
        return;
      }
      var by = beamBaseY || 0;
      var list = [];
      visibleEdges().forEach(function (e) {
        var ef = edgeFlow[e.id];
        if (!ef || !ef.active) return;
        var pp = ports[e.id];
        if (!pp) return;
        var dly = HOP_DELAY[e.kind];
        if (dly === undefined) dly = e.kind === "owns" ? 0.16 : 0.62;
        list.push({
          id: e.id, p1: { x: pp.p1.x, y: pp.p1.y - by }, p2: { x: pp.p2.x, y: pp.p2.y - by },
          color: ef.color,
          width: ef.swNum, // exact rail width like TM spec.swNum (not a hardcoded constant)
          rate: 0, // protocol has no live tok/s on edges: rate=0 -> TM baseline length 0.85, energy 0.82
          delay: dly, // Token Monitor TOPOLOGY_HOP_DELAY (sync clock, phase offset 0)
        });
      });
      beams.update(list, { width: layoutW, height: beamWindowH || layoutH, durationMs: dur, dark: dark, dpr: window.devicePixelRatio || 1 });
    }

    // ---- tooltip --------------------------------------------------------
    function tooltipHtml(n) {
      var kind = n.kind;
      var d = n.detail || {};
      var om = nodeMemberId(n.id);
      var color = memberDisplayColorOf(om);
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
            var c = memberDisplayColorOf(nodeMemberId(m.id));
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
      var n = nodeById[id];
      var el = nodeEls[id];
      if (!n || !el || !el.isConnected) return hideTooltip();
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

    // ---- interaction (Token Monitor previewTopologyNode / leaveTopologyNode) ----
    function onNodeEnter(id) {
      if (!nodeById[id] || !liveVisibleSet[id]) return;
      var lf = lineageForNode(id);
      // Lineage highlight is immediate on hover (no debounce).
      applyFocus({ nodes: lf.nodes, edges: lf.edges, hoverNodeId: id });
      // Tooltip: 350ms cold delay, instant when warm (500ms warm window after close).
      var warm = (!tipEl.hidden) || performance.now() < tipWarmUntil;
      if (tooltipTimer) { clearTimeout(tooltipTimer); tooltipTimer = null; }
      if (warm) {
        showTooltipFor(id);
      } else {
        tooltipTimer = setTimeout(function () {
          tooltipTimer = null;
          if (focusState && focusState.hoverNodeId === id) showTooltipFor(id);
        }, 350);
      }
    }
    function onNodeLeave() {
      applyFocus(null);
      if (!tipEl.hidden) tipWarmUntil = performance.now() + 500;
      if (tooltipTimer) { clearTimeout(tooltipTimer); tooltipTimer = null; }
      hideTooltip();
    }

    root.addEventListener("pointerover", function (ev) {
      var n = ev.target.closest ? ev.target.closest(".fg-node") : null;
      if (!n) return;
      if (ev.relatedTarget && ev.relatedTarget.closest && ev.relatedTarget.closest(".fg-node") === n) return;
      var id = n.getAttribute("data-node-id");
      onNodeEnter(id);
    });

    root.addEventListener("pointerout", function (ev) {
      var fromNode = ev.target.closest ? ev.target.closest(".fg-node") : null;
      if (!fromNode) return;
      var toNode = ev.relatedTarget && ev.relatedTarget.closest ? ev.relatedTarget.closest(".fg-node") : null;
      // Exact Token Monitor leaveTopologyNode: only clear when leaving to non-card.
      // Moving directly between two cards keeps focus uninterrupted (pointerover
      // of the next card immediately re-targets lineage).
      if (!toNode) onNodeLeave();
    });
    root.addEventListener("pointerleave", function () {
      onNodeLeave();
    });

    scrollEl.addEventListener("scroll", function () {
      if (!tipEl.hidden) {
        var f = focusState && focusState.hoverNodeId;
        if (f && nodeEls[f] && nodeEls[f].isConnected) positionTooltip(nodeEls[f]);
        else hideTooltip();
      }
      scheduleScrollSync();
    }, { passive: true });

    function activateNode(id) {
      if (!liveVisibleSet[id]) return;
      selectedId = id === selectedId ? null : id;
      renderColumnsDom();
      onSelect(selectedId ? nodeById[selectedId] : null);
    }

    root.addEventListener("click", function (ev) {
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
      resizeObserver = new ResizeObserver(function () { scheduleScrollSync(); scheduleMeasure(); });
      resizeObserver.observe(scrollEl);
    }
    // Theme / color-scheme switches (Web or Tauri) update member display colors,
    // beams composite mode ('lighter' vs 'source-over') and port accents automatically.
    var lastDarkMode = isDark();
    if (window.MutationObserver) {
      themeObserver = new MutationObserver(function () {
        var d = isDark();
        var rm = document.documentElement.getAttribute("data-reduce-motion") || "";
        if (d !== lastDarkMode || themeObserver._lastRm !== rm) {
          lastDarkMode = d;
          themeObserver._lastRm = rm;
          if (graph) { renderColumnsDom(); scheduleMeasure(); }
        }
      });
      themeObserver._lastRm = document.documentElement.getAttribute("data-reduce-motion") || "";
      themeObserver.observe(document.documentElement, {
        attributes: true,
        attributeFilter: ["data-theme", "data-reduce-motion", "style", "class"],
      });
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
      // Reconcile collision-free member palette over the FULL graph membership
      // (independent of column filters / visible subset / array order).
      var memberUniverse = [];
      (graph.nodes || []).forEach(function (n) {
        if (n.kind === "member") memberUniverse.push(n.id);
        if (n.detail && n.detail.member_id) memberUniverse.push(n.detail.member_id);
      });
      Object.keys(idx.deviceMember).forEach(function (dk) { memberUniverse.push(idx.deviceMember[dk]); });
      Object.keys(idx.sessionMember).forEach(function (sk) { memberUniverse.push(idx.sessionMember[sk]); });
      paletteAllocator.reconcile(memberUniverse);
      if (selectedId && !nodeById[selectedId]) { selectedId = null; onSelect(null); }
      if (focusState) {
        var hid = focusState.hoverNodeId;
        focusState = null;
        onNodeLeave();
        if (hid && nodeEls[hid] && nodeEls[hid].isConnected) onNodeEnter(hid);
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
      if (themeObserver) themeObserver.disconnect();
      if (beams) beams.destroy();
      clearTimeout(layoutTimer);
      if (tooltipTimer) clearTimeout(tooltipTimer);
      tipEl.remove();
      root.remove();
    }

    return {
      update: update,
      setFilters: setFilters,
      refreshTheme: function () { lastDarkMode = isDark(); if (graph) renderColumnsDom(); scheduleMeasure(); },
      memberColor: function (mid) { return paletteAllocator.canonicalColor(mid); },
      memberDisplayColor: memberDisplayColorOf,
      inspect: function () { return { nodeFlow: nodeFlow, edgeFlow: edgeFlow, sessionExec: sessionExec, ports: ports, positions: positions, beams: beams, colItems: colItems, liveSessionSet: liveSessionSet, paletteSize: paletteAllocator.size() }; },
      destroy: destroy,
    };
  }

  window.MyPulseFlowGraph = {
    create: createFlowGraph,
    isOpenSession: isOpenSession,
    sessionPriorityRank: sessionPriorityRank,
    normalizeMemberId: normalizeMemberId,
    createMemberPaletteAllocator: createMemberPaletteAllocator,
    memberColor: memberColor,
    memberDisplayColor: memberDisplayColor,
    effectiveColor: effectiveColor,
    displayColor: displayColor,
    PALETTE: PALETTE,
    HOP_DELAY: HOP_DELAY,
  };
})();
