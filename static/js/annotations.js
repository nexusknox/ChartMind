// Draws the analysis findings on top of the uploaded chart image.
//
// The server puts the markers in the `data-annotations` attribute of
// `.chart-canvas` as JSON. Positions are fractions of the image (0..1, from
// the top-left corner), so they are independent of the image's size.
//
// Alignment: an <svg> is laid exactly over the <img>, and its viewBox is set
// to the image's natural size in pixels. Because the image always keeps its
// aspect ratio, a point at (x * naturalWidth, y * naturalHeight) in the
// overlay lands on the same spot of the picture at any display size. Only
// text size and line widths depend on the display size, so the overlay is
// redrawn when the image is resized.
//
// Labels are inserted with textContent, never as HTML.
(function () {
  "use strict";

  var SVG = "http://www.w3.org/2000/svg";

  function el(name, attrs) {
    var node = document.createElementNS(SVG, name);
    for (var key in attrs) {
      if (Object.prototype.hasOwnProperty.call(attrs, key)) {
        node.setAttribute(key, attrs[key]);
      }
    }
    return node;
  }

  function markerText(m) {
    return m.n ? m.n + " " + m.label : m.label;
  }

  // Draws one marker into a <g>. `w`/`h` are the image's natural size and
  // `px` is how many image pixels one screen pixel covers.
  function drawMarker(m, w, h, px) {
    var g = el("g", {
      "class": "ann cat-" + m.category + (m.confirmed ? "" : " possible"),
      "data-category": m.category
    });
    if (m.n) {
      g.setAttribute("data-marker", String(m.n));
    }

    var x1 = m.x1 * w;
    var y1 = m.y1 * h;
    var x2 = m.x2 === null ? null : m.x2 * w;
    var y2 = m.y2 === null ? null : m.y2 * h;
    var stroke = { "stroke-width": 2 * px };
    if (!m.confirmed) {
      stroke["stroke-dasharray"] = 6 * px + " " + 4 * px;
    }
    var labelX = x1;
    var labelY = y1 - 6 * px;
    var anchor = "start";

    function shape(name, attrs) {
      for (var key in stroke) {
        attrs[key] = stroke[key];
      }
      g.appendChild(el(name, attrs));
    }

    switch (m.shape) {
      case "point":
        shape("circle", { cx: x1, cy: y1, r: 5 * px, "class": "ann-point" });
        labelY = y1 - 9 * px;
        anchor = "middle";
        break;
      case "level":
        shape("line", { x1: x1, y1: y1, x2: x2, y2: y1, "class": "ann-line" });
        labelX = x2;
        anchor = "end";
        break;
      case "zone":
        shape("rect", {
          x: x1, y: y1, width: x2 - x1, height: y2 - y1, "class": "ann-zone"
        });
        break;
      case "segment":
        shape("line", { x1: x1, y1: y1, x2: x2, y2: y2, "class": "ann-line" });
        labelX = (x1 + x2) / 2;
        labelY = Math.min(y1, y2) - 6 * px;
        anchor = "middle";
        break;
      case "box":
        shape("rect", {
          x: x1, y: y1, width: x2 - x1, height: y2 - y1, "class": "ann-box"
        });
        break;
      default:
        return null;
    }

    // Keep labels inside the image: flip left-aligned labels near the right
    // edge, and keep them below the top edge.
    if (anchor === "start" && labelX > w * 0.7) {
      anchor = "end";
      labelX = x2 === null ? x1 : x2;
    }
    var fontSize = 12 * px;
    labelY = Math.max(labelY, fontSize);
    var text = el("text", {
      x: labelX, y: labelY, "font-size": fontSize, "text-anchor": anchor,
      "stroke-width": 3 * px, "class": "ann-label"
    });
    text.textContent = markerText(m);
    g.appendChild(text);
    return g;
  }

  function setup(canvas) {
    var markers;
    try {
      markers = JSON.parse(canvas.getAttribute("data-annotations") || "[]");
    } catch (err) {
      return;
    }
    var img = canvas.querySelector("img");
    if (!img || !Array.isArray(markers) || markers.length === 0) {
      return;
    }

    var svg = el("svg", {
      "class": "chart-overlay",
      "preserveAspectRatio": "none",
      "aria-hidden": "true",
      "focusable": "false"
    });
    canvas.appendChild(svg);

    var hidden = {};      // category -> true when switched off
    var active = null;    // highlighted marker number

    function draw() {
      var w = img.naturalWidth;
      var h = img.naturalHeight;
      var shown = img.clientWidth;
      if (!w || !h || !shown) {
        return;
      }
      var px = w / shown;
      svg.setAttribute("viewBox", "0 0 " + w + " " + h);
      while (svg.firstChild) {
        svg.removeChild(svg.firstChild);
      }
      markers.forEach(function (m) {
        if (hidden[m.category]) {
          return;
        }
        var g = drawMarker(m, w, h, px);
        if (g) {
          if (active !== null && m.n === active) {
            g.classList.add("active");
          }
          svg.appendChild(g);
        }
      });
    }

    function highlight(n) {
      active = n;
      var groups = svg.querySelectorAll("g[data-marker]");
      for (var i = 0; i < groups.length; i++) {
        groups[i].classList.toggle(
          "active", n !== null && groups[i].getAttribute("data-marker") === String(n)
        );
      }
    }

    // Show/hide toggles, one per category present.
    var controls = canvas.parentNode.querySelector(".annotation-controls");
    if (controls) {
      var seen = {};
      var all = document.createElement("label");
      var allBox = document.createElement("input");
      allBox.type = "checkbox";
      allBox.checked = true;
      all.appendChild(allBox);
      all.appendChild(document.createTextNode(" Show annotations"));
      all.className = "toggle toggle-all";
      controls.appendChild(all);

      var boxes = [];
      markers.forEach(function (m) {
        if (seen[m.category]) {
          return;
        }
        seen[m.category] = true;
        var label = document.createElement("label");
        label.className = "toggle cat-" + m.category;
        var box = document.createElement("input");
        box.type = "checkbox";
        box.checked = true;
        box.addEventListener("change", function () {
          hidden[m.category] = !box.checked;
          draw();
        });
        var swatch = document.createElement("span");
        swatch.className = "swatch";
        label.appendChild(box);
        label.appendChild(swatch);
        label.appendChild(document.createTextNode(m.group));
        controls.appendChild(label);
        boxes.push(label);
      });

      allBox.addEventListener("change", function () {
        svg.style.display = allBox.checked ? "" : "none";
        boxes.forEach(function (label) {
          label.querySelector("input").disabled = !allBox.checked;
        });
      });
      controls.hidden = false;
    }

    // Hovering or focusing a finding in the list highlights its marker.
    var items = document.querySelectorAll("li[data-marker]");
    for (var i = 0; i < items.length; i++) {
      (function (item) {
        var n = Number(item.getAttribute("data-marker"));
        item.addEventListener("mouseenter", function () { highlight(n); });
        item.addEventListener("mouseleave", function () { highlight(null); });
        item.addEventListener("focusin", function () { highlight(n); });
        item.addEventListener("focusout", function () { highlight(null); });
      })(items[i]);
    }

    if (img.complete) {
      draw();
    } else {
      img.addEventListener("load", draw);
    }
    if (window.ResizeObserver) {
      new ResizeObserver(draw).observe(img);
    } else {
      window.addEventListener("resize", draw);
    }
  }

  document.addEventListener("DOMContentLoaded", function () {
    var canvases = document.querySelectorAll(".chart-canvas[data-annotations]");
    for (var i = 0; i < canvases.length; i++) {
      setup(canvases[i]);
    }
  });
})();
