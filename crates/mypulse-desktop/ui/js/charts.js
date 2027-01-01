/* MyPulse Desktop — SVG charts (activity skyline, sparkline).
 * Pure rendering: every bar comes from real DashboardState activity. */
(function () {
  "use strict";

  var NS = "http://www.w3.org/2000/svg";

  function el(name, attrs) {
    var node = document.createElementNS(NS, name);
    if (attrs) {
      Object.keys(attrs).forEach(function (k) {
        if (attrs[k] !== null && attrs[k] !== undefined) node.setAttribute(k, String(attrs[k]));
      });
    }
    return node;
  }

  function topRoundedBar(x, y, w, h, r) {
    var radius = Math.min(r, w / 2, h);
    return (
      "M" + x + "," + (y + h) +
      " L" + x + "," + (y + radius) +
      " Q" + x + "," + y + " " + (x + radius) + "," + y +
      " L" + (x + w - radius) + "," + y +
      " Q" + (x + w) + "," + y + " " + (x + w) + "," + (y + radius) +
      " L" + (x + w) + "," + (y + h) + " Z"
    );
  }

  function renderSkyline(container, model, opts) {
    opts = opts || {};
    var mode = opts.mode || "24h";
    var width = Math.max(240, Math.floor(container.clientWidth || 0));
    var height = Math.max(140, Math.floor(container.clientHeight || 0));
    if (!container.clientWidth) return;
    var buckets = (model && model.buckets) || [];
    var peak = (model && model.peak) || 0;
    var total = (model && model.total) || 0;

    var pad = { top: 18, right: 4, bottom: 20, left: 4 };
    var plotW = width - pad.left - pad.right;
    var plotH = height - pad.top - pad.bottom;
    var baseY = pad.top + plotH;
    var n = buckets.length || 1;
    var gap = mode === "14d" ? 7 : 3;
    var barW = Math.max(2, Math.min(mode === "14d" ? 22 : 14, (plotW - gap * (n - 1)) / n));
    var used = barW * n + gap * (n - 1);
    var offsetX = pad.left + (plotW - used) / 2;

    var svg = el("svg", {
      class: "skyline-svg",
      viewBox: "0 0 " + width + " " + height,
      width: width,
      height: height,
      role: "img",
      "aria-label": "活动天际线",
    });

    var defs = el("defs");
    var grad = el("linearGradient", { id: "skyBar", x1: "0", y1: "0", x2: "0", y2: "1" });
    grad.appendChild(el("stop", { offset: "0", "stop-color": "rgba(115,189,245,0.95)" }));
    grad.appendChild(el("stop", { offset: "1", "stop-color": "rgba(115,189,245,0.28)" }));
    var gradNow = el("linearGradient", { id: "skyBarNow", x1: "0", y1: "0", x2: "0", y2: "1" });
    gradNow.appendChild(el("stop", { offset: "0", "stop-color": "rgba(183,234,212,0.96)" }));
    gradNow.appendChild(el("stop", { offset: "1", "stop-color": "rgba(183,234,212,0.24)" }));
    defs.appendChild(grad);
    defs.appendChild(gradNow);
    svg.appendChild(defs);

    // Grid lines at 50% and 100% of the peak, plus baseline.
    [0.5, 1].forEach(function (ratio) {
      if (peak <= 0) return;
      var y = Math.round(baseY - plotH * ratio) + 0.5;
      svg.appendChild(el("line", { class: "axis-line", x1: pad.left, x2: width - pad.right, y1: y, y2: y, "stroke-dasharray": ratio === 1 ? "0" : "2 4" }));
    });
    svg.appendChild(el("line", { class: "axis-line", x1: pad.left, x2: width - pad.right, y1: baseY + 0.5, y2: baseY + 0.5 }));

    if (peak > 0) {
      var peakLabel = el("text", { class: "axis-text", x: pad.left + 1, y: pad.top - 6 });
      peakLabel.textContent = "峰值 " + peak;
      svg.appendChild(peakLabel);
    }

    buckets.forEach(function (bucket, i) {
      var x = offsetX + i * (barW + gap);
      var ratio = peak > 0 ? bucket.count / peak : 0;
      var h = bucket.count > 0 ? Math.max(3, ratio * plotH) : 2;
      var y = baseY - h;
      var isNow = mode === "24h" && i === buckets.length - 1;
      var group = el("g", { class: "bar-group" + (bucket.count === peak && peak > 0 ? " is-peak" : "") + (isNow ? " is-now" : "") });

      if (bucket.count > 0) {
        group.appendChild(el("path", {
          class: "bar-fill",
          d: topRoundedBar(x, y, barW, h, 3),
          fill: isNow ? "url(#skyBarNow)" : "url(#skyBar)",
        }));
        // Specular cap: a 1.5px light strip along the top edge.
        if (h > 6) {
          group.appendChild(el("rect", {
            class: "bar-cap",
            x: x + Math.min(2.5, barW / 4),
            y: y + 1,
            width: Math.max(0.5, barW - Math.min(5, barW / 2)),
            height: 1.4,
            rx: 0.7,
          }));
        }
      } else {
        group.appendChild(el("rect", {
          x: x,
          y: baseY - 2,
          width: barW,
          height: 2,
          rx: 1,
          fill: "rgba(255,255,255,0.08)",
        }));
      }

      // Full-height hit target for hover details.
      group.appendChild(el("rect", {
        x: x - gap / 2,
        y: pad.top,
        width: barW + gap,
        height: plotH,
        fill: "transparent",
      }));
      svg.appendChild(group);

      // X labels: sparse enough to breathe.
      var showLabel = false;
      if (mode === "14d") showLabel = i === 0 || i === n - 1 || i % 3 === 0;
      else showLabel = i % 4 === 0 || i === n - 1;
      if (showLabel) {
        var label = el("text", {
          class: "axis-text",
          x: x + barW / 2,
          y: height - 5,
          "text-anchor": "middle",
        });
        label.textContent = mode === "14d" ? bucket.label : bucket.label;
        svg.appendChild(label);
      }
    });

    container.replaceChildren(svg);

    if (total === 0 && !container.querySelector(".skyline-empty")) {
      var empty = document.createElement("div");
      empty.className = "skyline-empty";
      empty.innerHTML = "<b>暂无已同步的活动</b><span>新的 Git 提交、分支切换或会话事件会实时出现在这里</span>";
      container.appendChild(empty);
    } else if (total > 0) {
      var old = container.querySelector(".skyline-empty");
      if (old) old.remove();
    }

    // Hover tooltip.
    var tip = container.querySelector(".sky-tip");
    if (!tip) {
      tip = document.createElement("div");
      tip.className = "sky-tip";
      container.appendChild(tip);
    }
    Array.prototype.forEach.call(svg.querySelectorAll(".bar-group"), function (group, i) {
      var bucket = buckets[i];
      group.addEventListener("mouseenter", function () {
        if (!bucket) return;
        tip.innerHTML = "";
        var strong = document.createElement("b");
        strong.textContent = String(bucket.count);
        tip.appendChild(strong);
        tip.appendChild(document.createTextNode(" 件活动 · " + (mode === "14d" ? bucket.label : bucket.label)));
        var rect = group.getBoundingClientRect();
        var host = container.getBoundingClientRect();
        tip.style.left = Math.min(host.width - 46, Math.max(46, rect.left - host.left + rect.width / 2)) + "px";
        tip.style.top = Math.max(18, rect.top - host.top + 2) + "px";
        tip.classList.add("is-visible");
      });
      group.addEventListener("mouseleave", function () {
        tip.classList.remove("is-visible");
      });
    });
  }

  function smoothPath(points) {
    if (points.length < 2) return "";
    var d = "M" + points[0][0] + "," + points[0][1];
    for (var i = 1; i < points.length; i++) {
      var prev = points[i - 1];
      var cur = points[i];
      var cx = (prev[0] + cur[0]) / 2;
      d += " C" + cx + "," + prev[1] + " " + cx + "," + cur[1] + " " + cur[0] + "," + cur[1];
    }
    return d;
  }

  /** Sparkline for the velocity card. Returns an SVG element (or null). */
  function renderSpark(model) {
    var buckets = (model && model.buckets) || [];
    var peak = (model && model.peak) || 0;
    var W = 220, H = 42, pad = 3;
    if (!buckets.length) return null;
    var svg = el("svg", { class: "spark-svg", viewBox: "0 0 " + W + " " + H, preserveAspectRatio: "none", role: "img", "aria-label": "过去 24 小时活动趋势" });
    if (peak <= 0) {
      svg.appendChild(el("line", { x1: pad, x2: W - pad, y1: H - pad, y2: H - pad, stroke: "rgba(255,255,255,0.14)", "stroke-width": 1, "stroke-dasharray": "2 4", "vector-effect": "non-scaling-stroke" }));
      return svg;
    }
    var step = (W - pad * 2) / Math.max(1, buckets.length - 1);
    var points = buckets.map(function (b, i) {
      var y = pad + (1 - b.count / peak) * (H - pad * 2);
      return [pad + i * step, y];
    });
    var line = smoothPath(points);
    var area = line + " L" + (W - pad) + "," + (H - pad) + " L" + pad + "," + (H - pad) + " Z";
    var defs = el("defs");
    var g = el("linearGradient", { id: "sparkFill", x1: "0", y1: "0", x2: "0", y2: "1" });
    g.appendChild(el("stop", { offset: "0", "stop-color": "rgba(115,189,245,0.22)" }));
    g.appendChild(el("stop", { offset: "1", "stop-color": "rgba(115,189,245,0)" }));
    defs.appendChild(g);
    svg.appendChild(defs);
    svg.appendChild(el("path", { class: "spark-area", d: area, fill: "url(#sparkFill)", "vector-effect": "non-scaling-stroke" }));
    svg.appendChild(el("path", { class: "spark-line", d: line, "vector-effect": "non-scaling-stroke" }));
    var last = points[points.length - 1];
    svg.appendChild(el("circle", { class: "spark-dot", cx: last[0], cy: last[1], r: 2.4 }));
    return svg;
  }

  window.MyPulseCharts = { renderSkyline: renderSkyline, renderSpark: renderSpark };
})();
