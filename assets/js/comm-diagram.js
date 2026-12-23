// Offline commutative diagram renderer for ```xymatrix and ```tikzcd blocks.
// Parses grid nodes and arrows, renders formulas with vendored KaTeX, measures real
// node boxes, and draws crisp SVG arrows + positioned labels with a TeX source toggle.
(function () {
  "use strict";
  if (typeof document === "undefined" || typeof window === "undefined") return;
  window.Autocrank = window.Autocrank || {};

  var SVG_NS = "http://www.w3.org/2000/svg";

  function svgEl(tag, attrs) {
    var el = document.createElementNS(SVG_NS, tag);
    if (attrs) {
      Object.keys(attrs).forEach(function (k) {
        el.setAttribute(k, String(attrs[k]));
      });
    }
    return el;
  }

  function skipWs(s, i) {
    while (i < s.length && /\s/.test(s[i])) i++;
    return i;
  }

  function readBalanced(s, i, openCh, closeCh) {
    if (i >= s.length || s[i] !== openCh) return null;
    var depth = 0;
    var start = i;
    while (i < s.length) {
      if (s[i] === "\\" && i + 1 < s.length) {
        i += 2;
        continue;
      }
      if (s[i] === openCh) depth++;
      else if (s[i] === closeCh) {
        depth--;
        if (depth === 0) {
          return { text: s.slice(start + 1, i), end: i + 1 };
        }
      }
      i++;
    }
    return null;
  }

  function readTexAtom(s, i) {
    i = skipWs(s, i);
    if (i >= s.length) return null;
    if (s[i] === "{") return readBalanced(s, i, "{", "}");
    if (s[i] === "\\") {
      var j = i + 1;
      if (j < s.length && /[A-Za-z@]/.test(s[j])) {
        while (j < s.length && /[A-Za-z@]/.test(s[j])) j++;
      } else if (j < s.length) {
        j++;
      }
      return { text: s.slice(i, j), end: j };
    }
    return { text: s[i], end: i + 1 };
  }

  function stripOuterMatrix(src, kind) {
    var s = String(src || "").trim();
    if (kind === "xymatrix") {
      var m = s.match(/\\xymatrix\b/);
      if (m) {
        var idx = m.index + m[0].length;
        // Skip optional @modifiers (@C=..., @R=..., @1, @!, etc.) up to first `{`
        while (idx < s.length && s[idx] !== "{") {
          if (s[idx] === "\\") idx += 2;
          else idx++;
        }
        var b = readBalanced(s, idx, "{", "}");
        if (b) return b.text;
      }
      return s;
    }
    // tikzcd
    var bm = s.match(/\\begin\s*\{tikzcd\}/);
    if (bm) {
      var p = bm.index + bm[0].length;
      p = skipWs(s, p);
      if (s[p] === "[") {
        var opt = readBalanced(s, p, "[", "]");
        if (opt) p = opt.end;
      }
      var endIdx = s.lastIndexOf("\\end{tikzcd}");
      if (endIdx > p) return s.slice(p, endIdx);
      return s.slice(p);
    }
    return s;
  }

  function splitTopLevelRows(body) {
    var rows = [];
    var cur = "";
    var depth = 0;
    var envDepth = 0;
    var i = 0;
    while (i < body.length) {
      if (body[i] === "%") {
        while (i < body.length && body[i] !== "\n") i++;
        continue;
      }
      if (body.slice(i, i + 7) === "\\begin{") {
        envDepth++;
        cur += "\\begin{";
        i += 7;
        continue;
      }
      if (body.slice(i, i + 5) === "\\end{") {
        if (envDepth > 0) envDepth--;
        cur += "\\end{";
        i += 5;
        continue;
      }
      if (depth === 0 && envDepth === 0 && body[i] === "\\" && body[i + 1] === "\\") {
        rows.push(cur);
        cur = "";
        i += 2;
        i = skipWs(body, i);
        if (body[i] === "*") i++;
        i = skipWs(body, i);
        if (body[i] === "[") {
          var sp = readBalanced(body, i, "[", "]");
          if (sp) i = sp.end;
        }
        continue;
      }
      if (body[i] === "\\" && i + 1 < body.length) {
        cur += body[i] + body[i + 1];
        i += 2;
        continue;
      }
      if (body[i] === "{") depth++;
      else if (body[i] === "}" && depth > 0) depth--;
      cur += body[i];
      i++;
    }
    if (cur.trim()) rows.push(cur);
    return rows;
  }

  function splitTopLevelCols(row) {
    var cols = [];
    var cur = "";
    var depth = 0;
    var i = 0;
    while (i < row.length) {
      if (row[i] === "\\" && i + 1 < row.length) {
        cur += row[i] + row[i + 1];
        i += 2;
        continue;
      }
      if (row[i] === "{") depth++;
      else if (row[i] === "}" && depth > 0) depth--;
      else if (row[i] === "&" && depth === 0) {
        cols.push(cur);
        cur = "";
        i++;
        continue;
      }
      cur += row[i];
      i++;
    }
    cols.push(cur);
    return cols;
  }

  function parseDirDelta(dir) {
    var dr = 0;
    var dc = 0;
    var s = String(dir || "").trim();
    if (!s || !/^[rlud]+$/.test(s)) return null;
    for (var i = 0; i < s.length; i++) {
      var ch = s[i];
      if (ch === "r") dc += 1;
      else if (ch === "l") dc -= 1;
      else if (ch === "d") dr += 1;
      else if (ch === "u") dr -= 1;
    }
    if (dr === 0 && dc === 0) return null;
    return { dr: dr, dc: dc };
  }

  function parseXyStyle(spec) {
    var s = String(spec || "").trim();
    if (!s) return "normal";
    if (s === "=" || s === "==" || /^=+/.test(s) && s.indexOf(">") === -1) return "equal";
    if (s.indexOf("=>") !== -1) return "double";
    if (s.indexOf("->") !== -1 && s.indexOf("<-") !== -1) return "bidir";
    if (s.indexOf("->>") !== -1 || s.indexOf(">>") !== -1) return "epi";
    if (s.indexOf("(") !== -1 && s.indexOf(">") !== -1) return "hook";
    if (s.indexOf("|->") !== -1 || s.indexOf("|>") !== -1) return "mapsto";
    if (s.indexOf("..") !== -1) return "dotted";
    if (s.indexOf("--") !== -1 || s.indexOf("~>") !== -1) return "dashed";
    if (s === "-" || s === "--" || (s.indexOf(">") === -1 && s.indexOf("<") === -1)) return "dash";
    return "normal";
  }

  function parseDimPx(raw, defVal) {
    var m = String(raw || "").match(/(-?\d+(?:\.\d+)?)\s*(ex|em|pt|pc|px|mm|cm)?/i);
    if (!m) return defVal;
    var v = parseFloat(m[1]);
    if (isNaN(v)) return defVal;
    var u = (m[2] || "ex").toLowerCase();
    var scale = u === "px" ? 1 : u === "pt" ? 1.33 : u === "pc" ? 14 : u === "em" ? 13 : u === "mm" ? 3.8 : u === "cm" ? 38 : 8;
    return Math.max(-40, Math.min(40, v * scale));
  }

  function parseXyCell(cellStr, r, c) {
    var arrows = [];
    var nodeOut = "";
    var i = 0;
    var n = cellStr.length;
    while (i < n) {
      if (cellStr.slice(i, i + 3) === "\\ar" && (i + 3 >= n || !/[A-Za-z]/.test(cellStr[i + 3]))) {
        var p = i + 3;
        var style = "normal";
        var shift = 0;
        var curve = 0;
        var dir = null;
        while (p < n) {
          p = skipWs(cellStr, p);
          if (cellStr[p] === "@") {
            p++;
            if (p >= n) break;
            if (cellStr[p] === "{") {
              var st = readBalanced(cellStr, p, "{", "}");
              if (st) {
                style = parseXyStyle(st.text);
                p = st.end;
                continue;
              }
            } else if (cellStr[p] === "<") {
              var sh = readBalanced(cellStr, p, "<", ">");
              if (sh) {
                shift = parseDimPx(sh.text, 5);
                p = sh.end;
                continue;
              }
            } else if (cellStr[p] === "/") {
              var slashEnd = cellStr.indexOf("/", p + 1);
              if (slashEnd !== -1) {
                var cspec = cellStr.slice(p + 1, slashEnd);
                var mag = parseDimPx(cspec.slice(1), 22);
                if (cspec[0] === "^") curve = Math.abs(mag || 22);
                else if (cspec[0] === "_") curve = -Math.abs(mag || 22);
                p = slashEnd + 1;
                continue;
              }
            } else if (cellStr[p] === "(") {
              var par = readBalanced(cellStr, p, "(", ")");
              if (par) { p = par.end; continue; }
            } else if (cellStr[p] === "[") {
              var br = readBalanced(cellStr, p, "[", "]");
              if (br) { p = br.end; continue; }
            } else {
              p++;
              continue;
            }
          }
          if (cellStr[p] === "[") {
            var db = readBalanced(cellStr, p, "[", "]");
            if (db) {
              dir = db.text.trim();
              p = db.end;
              break;
            }
          }
          break;
        }
        if (dir) {
          var labels = [];
          while (p < n) {
            var q = skipWs(cellStr, p);
            if (q >= n || (cellStr[q] !== "^" && cellStr[q] !== "_" && cellStr[q] !== "|")) break;
            var side = cellStr[q];
            q++;
            var posT = 0.5;
            while (q < n) {
              if (cellStr[q] === "-" || cellStr[q] === "!") { q++; continue; }
              if (cellStr[q] === "(") {
                var pb = readBalanced(cellStr, q, "(", ")");
                if (pb) {
                  var fv = parseFloat(pb.text);
                  if (!isNaN(fv) && fv > 0.1 && fv < 0.9) posT = fv;
                  q = pb.end;
                  continue;
                }
              }
              break;
            }
            var atom = readTexAtom(cellStr, q);
            if (!atom) break;
            var ltxt = atom.text.trim();
            if (ltxt && ltxt !== "\\hole") {
              labels.push({ side: side, text: ltxt, t: posT });
            }
            p = atom.end;
          }
          var delta = parseDirDelta(dir);
          if (delta) {
            arrows.push({
              r1: r, c1: c, r2: r + delta.dr, c2: c + delta.dc,
              style: style, shift: shift, curve: curve, labels: labels
            });
          }
          i = p;
          continue;
        }
      }
      nodeOut += cellStr[i];
      i++;
    }
    return { tex: nodeOut.trim(), arrows: arrows };
  }

  var TIKZ_SHORTHANDS = {
    "\\rar": "r", "\\lar": "l", "\\uar": "u", "\\dar": "d",
    "\\drar": "dr", "\\dlar": "dl", "\\urar": "ur", "\\ular": "ul"
  };

  function splitCommaOpts(str) {
    var out = [];
    var cur = "";
    var depth = 0;
    var inQ = false;
    for (var i = 0; i < str.length; i++) {
      var ch = str[i];
      if (ch === "\\" && i + 1 < str.length) { cur += ch + str[i + 1]; i++; continue; }
      if (ch === '"') inQ = !inQ;
      else if (!inQ && ch === "{") depth++;
      else if (!inQ && ch === "}" && depth > 0) depth--;
      else if (!inQ && depth === 0 && ch === ",") {
        out.push(cur.trim());
        cur = "";
        continue;
      }
      cur += ch;
    }
    if (cur.trim()) out.push(cur.trim());
    return out;
  }

  function parseTikzCell(cellStr, r, c) {
    var arrows = [];
    var nodeOut = "";
    var i = 0;
    var n = cellStr.length;
    while (i < n) {
      if (cellStr[i] === "\\") {
        var j = i + 1;
        while (j < n && /[A-Za-z]/.test(cellStr[j])) j++;
        var cmd = cellStr.slice(i, j);
        var defaultDir = TIKZ_SHORTHANDS[cmd] || null;
        if (cmd === "\\arrow" || cmd === "\\ar" || defaultDir) {
          var p = skipWs(cellStr, j);
          var optsStr = "";
          if (cellStr[p] === "[") {
            var ob = readBalanced(cellStr, p, "[", "]");
            if (ob) {
              optsStr = ob.text;
              p = ob.end;
            }
          }
          var opts = splitCommaOpts(optsStr);
          var dir = defaultDir;
          var targetCoord = null;
          var style = "normal";
          var shift = 0;
          var curve = 0;
          var globalSwap = false;
          var labels = [];
          opts.forEach(function (tok) {
            if (!tok) return;
            var qm = tok.match(/^"([\s\S]*)"(.*)$/);
            if (qm) {
              var tail = qm[2].trim();
              var side = tail.indexOf("description") !== -1 ? "|" : (tail.indexOf("'") !== -1 ? "_" : "^");
              labels.push({ side: side, text: qm[1].trim(), t: 0.5 });
              return;
            }
            if (!dir && /^[rlud]+$/.test(tok)) { dir = tok; return; }
            var toM = tok.match(/^to\s*=\s*(\d+)\s*-\s*(\d+)$/);
            if (toM) { targetCoord = { r2: parseInt(toM[1], 10) - 1, c2: parseInt(toM[2], 10) - 1 }; return; }
            var low = tok.toLowerCase();
            if (low === "swap" || tok === "'") globalSwap = true;
            else if (low === "dashed") style = "dashed";
            else if (low === "dotted") style = "dotted";
            else if (low === "hook" || low === "hook'" || low === "hookrightarrow") style = "hook";
            else if (low === "two heads" || low === "twoheadrightarrow") style = "epi";
            else if (low === "mapsto") style = "mapsto";
            else if (low === "equal" || low === "equals") style = "equal";
            else if (low === "rightarrow" && tok[0] === "R") style = "double";
            else if (low === "dash" || low === "no head") style = "dash";
            else if (low === "leftrightarrow") style = "bidir";
            else if (low.indexOf("bend left") === 0) curve = 24;
            else if (low.indexOf("bend right") === 0) curve = -24;
            else if (low.indexOf("shift left") === 0) shift = 5;
            else if (low.indexOf("shift right") === 0) shift = -5;
          });
          if (globalSwap) {
            labels.forEach(function (lb) {
              if (lb.side === "^") lb.side = "_";
              else if (lb.side === "_") lb.side = "^";
            });
          }
          var dest = targetCoord;
          if (!dest && dir) {
            var dlt = parseDirDelta(dir);
            if (dlt) dest = { r2: r + dlt.dr, c2: c + dlt.dc };
          }
          if (dest) {
            arrows.push({
              r1: r, c1: c, r2: dest.r2, c2: dest.c2,
              style: style, shift: shift, curve: curve, labels: labels
            });
            i = p;
            continue;
          }
        }
      }
      nodeOut += cellStr[i];
      i++;
    }
    return { tex: nodeOut.trim(), arrows: arrows };
  }

  function parseDiagram(src, kind) {
    var body = stripOuterMatrix(src, kind);
    var rawRows = splitTopLevelRows(body);
    if (!rawRows.length) return null;
    var grid = [];
    var arrows = [];
    var maxCols = 0;
    for (var r = 0; r < rawRows.length; r++) {
      var rawCols = splitTopLevelCols(rawRows[r]);
      if (rawCols.length > maxCols) maxCols = rawCols.length;
      var rowNodes = [];
      for (var c = 0; c < rawCols.length; c++) {
        var parsed = kind === "tikzcd" ? parseTikzCell(rawCols[c], r, c) : parseXyCell(rawCols[c], r, c);
        rowNodes.push(parsed.tex);
        for (var k = 0; k < parsed.arrows.length; k++) arrows.push(parsed.arrows[k]);
      }
      grid.push(rowNodes);
    }
    var nRows = grid.length;
    if (nRows === 0 || maxCols === 0) return null;
    // Drop arrows whose endpoints fall outside the parsed grid.
    var validArrows = arrows.filter(function (a) {
      return a.r2 >= 0 && a.r2 < nRows && a.c2 >= 0 && a.c2 < maxCols;
    });
    if (!validArrows.length && nRows === 1 && maxCols === 1) return null;
    return { rows: nRows, cols: maxCols, grid: grid, arrows: validArrows };
  }

  function trimToBox(cx, cy, hw, hh, dx, dy) {
    var len = Math.hypot(dx, dy);
    if (len < 1e-4) return { x: cx, y: cy };
    var ux = dx / len;
    var uy = dy / len;
    var tx = Math.abs(ux) > 1e-5 ? (hw / Math.abs(ux)) : 1e9;
    var ty = Math.abs(uy) > 1e-5 ? (hh / Math.abs(uy)) : 1e9;
    var t = Math.min(tx, ty);
    return { x: cx + ux * t, y: cy + uy * t };
  }

  function drawChevron(svg, tipX, tipY, ux, uy, size) {
    var bx = tipX - ux * size;
    var by = tipY - uy * size;
    var nx = -uy;
    var ny = ux;
    var w = size * 0.56;
    var d = "M " + (bx + nx * w).toFixed(2) + " " + (by + ny * w).toFixed(2)
      + " L " + tipX.toFixed(2) + " " + tipY.toFixed(2)
      + " L " + (bx - nx * w).toFixed(2) + " " + (by - ny * w).toFixed(2);
    svg.appendChild(svgEl("path", {
      d: d, fill: "none", stroke: "currentColor",
      "stroke-width": "1.25", "stroke-linecap": "round", "stroke-linejoin": "round"
    }));
  }

  function renderTexHtml(tex, macros) {
    if (!tex) return "";
    if (window.katex && typeof window.katex.renderToString === "function") {
      try {
        return window.katex.renderToString(tex, {
          macros: Object.assign({}, macros || {}),
          displayMode: false,
          throwOnError: false,
          trust: false,
          maxSize: 20,
          maxExpand: 500
        });
      } catch (_) {}
    }
    var sp = document.createElement("span");
    sp.textContent = tex;
    return sp.innerHTML;
  }

  function layoutDiagram(canvas, model, macros) {
    var cRect = canvas.getBoundingClientRect();
    if (!cRect.width || !cRect.height) return false;
    var svg = canvas.querySelector(".ac-cd-svg");
    var labelLayer = canvas.querySelector(".ac-cd-labels");
    if (!svg || !labelLayer) return false;
    svg.setAttribute("width", String(Math.ceil(cRect.width)));
    svg.setAttribute("height", String(Math.ceil(cRect.height)));
    svg.setAttribute("viewBox", "0 0 " + Math.ceil(cRect.width) + " " + Math.ceil(cRect.height));
    svg.innerHTML = "";
    labelLayer.innerHTML = "";

    var boxes = {};
    canvas.querySelectorAll(".ac-cd-node").forEach(function (el) {
      var r = el.getAttribute("data-r");
      var c = el.getAttribute("data-c");
      var b = el.getBoundingClientRect();
      var cx = (b.left - cRect.left) + b.width / 2;
      var cy = (b.top - cRect.top) + b.height / 2;
      var hasText = (el.textContent || "").trim().length > 0;
      boxes[r + "," + c] = {
        cx: cx, cy: cy,
        hw: hasText ? (b.width / 2 + 8) : 3,
        hh: hasText ? (b.height / 2 + 6) : 3
      };
    });

    // Detect opposite parallel arrows so A -> B and B -> A separate cleanly.
    var pairCounts = {};
    model.arrows.forEach(function (a) {
      var k = a.r1 + "," + a.c1 + "->" + a.r2 + "," + a.c2;
      pairCounts[k] = (pairCounts[k] || 0) + 1;
    });
    var pairSeen = {};

    model.arrows.forEach(function (a) {
      var b1 = boxes[a.r1 + "," + a.c1];
      var b2 = boxes[a.r2 + "," + a.c2];
      if (!b1 || !b2) return;
      var dx = b2.cx - b1.cx;
      var dy = b2.cy - b1.cy;
      var dist = Math.hypot(dx, dy);
      if (dist < 4) return;
      var ux = dx / dist;
      var uy = dy / dist;
      // Left normal in screen coordinates (above for rightward arrow): (uy, -ux)
      var lnx = uy;
      var lny = -ux;

      var shift = a.shift || 0;
      var fwdK = a.r1 + "," + a.c1 + "->" + a.r2 + "," + a.c2;
      var revK = a.r2 + "," + a.c2 + "->" + a.r1 + "," + a.c1;
      if (shift === 0 && a.curve === 0) {
        if (pairCounts[revK]) {
          shift = 4.5;
        } else if (pairCounts[fwdK] > 1) {
          var idx = pairSeen[fwdK] || 0;
          pairSeen[fwdK] = idx + 1;
          shift = (idx - (pairCounts[fwdK] - 1) / 2) * 8;
        }
      }

      var p1 = trimToBox(b1.cx, b1.cy, b1.hw, b1.hh, dx, dy);
      var p2 = trimToBox(b2.cx, b2.cy, b2.hw, b2.hh, -dx, -dy);
      var sx = p1.x + lnx * shift;
      var sy = p1.y + lny * shift;
      var ex = p2.x + lnx * shift;
      var ey = p2.y + lny * shift;
      if (Math.hypot(ex - sx, ey - sy) < 4) return;

      var curve = a.curve || 0;
      var mx = (sx + ex) / 2 + lnx * curve;
      var my = (sy + ey) / 2 + lny * curve;
      var makePath = function (off) {
        var x1 = sx + lnx * off;
        var y1 = sy + lny * off;
        var x2 = ex + lnx * off;
        var y2 = ey + lny * off;
        if (Math.abs(curve) < 0.5) {
          return "M " + x1.toFixed(2) + " " + y1.toFixed(2) + " L " + x2.toFixed(2) + " " + y2.toFixed(2);
        }
        var cxp = mx + lnx * off;
        var cyp = my + lny * off;
        return "M " + x1.toFixed(2) + " " + y1.toFixed(2) + " Q " + cxp.toFixed(2) + " " + cyp.toFixed(2) + " " + x2.toFixed(2) + " " + y2.toFixed(2);
      };

      // Tangent at end for arrowhead orientation
      var tux = Math.abs(curve) < 0.5 ? ux : (ex - mx);
      var tuy = Math.abs(curve) < 0.5 ? uy : (ey - my);
      var tlen = Math.hypot(tux, tuy) || 1;
      tux /= tlen;
      tuy /= tlen;

      var sux = Math.abs(curve) < 0.5 ? ux : (mx - sx);
      var suy = Math.abs(curve) < 0.5 ? uy : (my - sy);
      var slen = Math.hypot(sux, suy) || 1;
      sux /= slen;
      suy /= slen;

      if (a.style === "equal" || a.style === "double") {
        var gap = 2.0;
        var endTrim = a.style === "double" ? 3.5 : 0;
        var ex2 = ex - tux * endTrim;
        var ey2 = ey - tuy * endTrim;
        [-gap, gap].forEach(function (off) {
          var d = Math.abs(curve) < 0.5
            ? ("M " + (sx + lnx * off).toFixed(2) + " " + (sy + lny * off).toFixed(2)
              + " L " + (ex2 + lnx * off).toFixed(2) + " " + (ey2 + lny * off).toFixed(2))
            : makePath(off);
          svg.appendChild(svgEl("path", {
            d: d, fill: "none", stroke: "currentColor", "stroke-width": "1.15"
          }));
        });
        if (a.style === "double") drawChevron(svg, ex, ey, tux, tuy, 7.5);
      } else {
        var dashAttr = a.style === "dashed" ? "5 4" : (a.style === "dotted" ? "2 3" : null);
        var pathAttrs = { d: makePath(0), fill: "none", stroke: "currentColor", "stroke-width": "1.2" };
        if (dashAttr) pathAttrs["stroke-dasharray"] = dashAttr;
        svg.appendChild(svgEl("path", pathAttrs));

        if (a.style !== "dash") {
          drawChevron(svg, ex, ey, tux, tuy, 6);
          if (a.style === "epi") {
            drawChevron(svg, ex - tux * 4.5, ey - tuy * 4.5, tux, tuy, 6);
          } else if (a.style === "bidir") {
            drawChevron(svg, sx, sy, -sux, -suy, 6);
          }
        }
        if (a.style === "mapsto") {
          var tx1 = sx + lnx * 4;
          var ty1 = sy + lny * 4;
          var tx2 = sx - lnx * 4;
          var ty2 = sy - lny * 4;
          svg.appendChild(svgEl("line", {
            x1: tx1.toFixed(2), y1: ty1.toFixed(2),
            x2: tx2.toFixed(2), y2: ty2.toFixed(2),
            stroke: "currentColor", "stroke-width": "1.25"
          }));
        } else if (a.style === "hook") {
          // Small open hook arc on the left side of the arrow tail
          var hcx = sx + lnx * 3.2;
          var hcy = sy + lny * 3.2;
          var hx1 = sx + lnx * 6.4;
          var hy1 = sy + lny * 6.4;
          var hbx = hcx - sux * 3.2;
          var hby = hcy - suy * 3.2;
          svg.appendChild(svgEl("path", {
            d: "M " + hx1.toFixed(2) + " " + hy1.toFixed(2)
              + " Q " + (hbx + lnx * 3.2).toFixed(2) + " " + (hby + lny * 3.2).toFixed(2) + " " + hbx.toFixed(2) + " " + hby.toFixed(2)
              + " Q " + (hbx - lnx * 3.2).toFixed(2) + " " + (hby - lny * 3.2).toFixed(2) + " " + sx.toFixed(2) + " " + sy.toFixed(2),
            fill: "none", stroke: "currentColor", "stroke-width": "1.15"
          }));
        }
      }

      // Position KaTeX arrow labels
      (a.labels || []).forEach(function (lb) {
        if (!lb.text) return;
        var t = lb.t || 0.5;
        var omt = 1 - t;
        var px = omt * omt * sx + 2 * omt * t * mx + t * t * ex;
        var py = omt * omt * sy + 2 * omt * t * my + t * t * ey;
        var el = document.createElement("div");
        el.className = lb.side === "|" ? "ac-cd-label ac-cd-label-mid" : "ac-cd-label";
        el.innerHTML = renderTexHtml(lb.text, macros);
        el.style.left = px.toFixed(1) + "px";
        el.style.top = py.toFixed(1) + "px";
        labelLayer.appendChild(el);
        if (lb.side !== "|") {
          var lbRect = el.getBoundingClientRect();
          var dirSign = lb.side === "^" ? 1 : -1;
          var nx = lnx * dirSign;
          var ny = lny * dirSign;
          var pad = (Math.abs(nx) * (lbRect.width / 2) + Math.abs(ny) * (lbRect.height / 2)) + 6;
          el.style.left = (px + nx * pad).toFixed(1) + "px";
          el.style.top = (py + ny * pad).toFixed(1) + "px";
        }
      });
    });
    return true;
  }

  function upgradeBlock(pre, kind, macros) {
    var code = pre.querySelector("code");
    if (!code) return;
    var raw = code.textContent || "";
    var model = parseDiagram(raw, kind);
    if (!model) return;

    var wrap = document.createElement("div");
    wrap.className = "ac-cd-wrap";

    var toggle = document.createElement("button");
    toggle.type = "button";
    toggle.className = "ac-cd-toggle";
    toggle.textContent = "TeX";
    toggle.title = "Toggle raw TeX diagram source";
    wrap.appendChild(toggle);

    var stage = document.createElement("div");
    stage.className = "ac-cd-stage";
    var canvas = document.createElement("div");
    canvas.className = "ac-cd-canvas";

    var svg = svgEl("svg", { class: "ac-cd-svg", "aria-hidden": "true" });
    canvas.appendChild(svg);

    var grid = document.createElement("div");
    grid.className = "ac-cd-grid";
    grid.style.gridTemplateColumns = "repeat(" + model.cols + ", auto)";
    for (var r = 0; r < model.rows; r++) {
      for (var c = 0; c < model.cols; c++) {
        var cell = document.createElement("div");
        cell.className = "ac-cd-node";
        cell.setAttribute("data-r", String(r));
        cell.setAttribute("data-c", String(c));
        var tex = (model.grid[r] && model.grid[r][c]) || "";
        if (tex) cell.innerHTML = renderTexHtml(tex, macros);
        grid.appendChild(cell);
      }
    }
    canvas.appendChild(grid);

    var labels = document.createElement("div");
    labels.className = "ac-cd-labels";
    canvas.appendChild(labels);

    stage.appendChild(canvas);
    wrap.appendChild(stage);

    pre.parentNode.insertBefore(wrap, pre);
    pre.classList.add("ac-cd-src");
    pre.hidden = true;
    wrap.appendChild(pre);

    var laidOut = layoutDiagram(canvas, model, macros);
    if (!laidOut) {
      // Wait one animation frame if inserted into a freshly-opened panel.
      requestAnimationFrame(function () { layoutDiagram(canvas, model, macros); });
    }

    toggle.addEventListener("click", function () {
      var showingSrc = !pre.hidden;
      pre.hidden = showingSrc;
      stage.hidden = !showingSrc;
      toggle.textContent = showingSrc ? "TeX" : "Diagram";
      if (showingSrc) layoutDiagram(canvas, model, macros);
    });
  }

  function renderAutocrankDiagrams(root, macros) {
    var target = root || document.body;
    if (!target || !target.querySelectorAll) return;
    var codes = target.querySelectorAll("pre > code.language-xymatrix, pre > code.language-tikzcd");
    for (var i = 0; i < codes.length; i++) {
      var code = codes[i];
      var pre = code.parentElement;
      if (!pre || pre.getAttribute("data-cd-done") === "1") continue;
      // Skip blocks inside closed <details> until toggled open (so node rects are measurable).
      var closedDet = pre.closest && pre.closest("details:not([open])");
      if (closedDet && closedDet !== target) continue;
      pre.setAttribute("data-cd-done", "1");
      var kind = code.classList.contains("language-tikzcd") ? "tikzcd" : "xymatrix";
      try {
        upgradeBlock(pre, kind, macros || window.Autocrank.macros || {});
      } catch (_) {
        pre.removeAttribute("data-cd-done");
      }
    }
  }

  window.Autocrank.renderDiagrams = renderAutocrankDiagrams;
})();
