// Offline commutative diagram renderer for ```xymatrix and ```tikzcd blocks.
// Parses grid nodes, 1-cells, and xy-pic 2-cells, renders formulas with vendored KaTeX,
// measures real node boxes, and draws crisp SVG arrows + positioned labels with a TeX source toggle.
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

  function skipXyMatrixModifiers(s, idx) {
    var n = s.length;
    while (idx < n) {
      idx = skipWs(s, idx);
      if (idx >= n || s[idx] === "{") break;
      if (s[idx] === "@") {
        idx++;
        if (idx >= n) break;
        if (s[idx] === "{") {
          var b = readBalanced(s, idx, "{", "}");
          idx = b ? b.end : idx + 1;
        } else if (s[idx] === "(") {
          var p = readBalanced(s, idx, "(", ")");
          idx = p ? p.end : idx + 1;
        } else if (s[idx] === "[") {
          var br = readBalanced(s, idx, "[", "]");
          idx = br ? br.end : idx + 1;
        } else if (s[idx] === "<") {
          var an = readBalanced(s, idx, "<", ">");
          idx = an ? an.end : idx + 1;
        } else {
          // Handle @C=..., @R=..., @M=..., @*{...}, @1, @! etc.
          idx++;
          if (idx < n && s[idx] === "=") {
            idx++;
            if (idx < n && s[idx] === "{") {
              var b2 = readBalanced(s, idx, "{", "}");
              idx = b2 ? b2.end : idx + 1;
            } else {
              while (idx < n && !/[\s@{]/.test(s[idx])) idx++;
            }
          } else if (idx < n && s[idx] === "{") {
            var b3 = readBalanced(s, idx, "{", "}");
            idx = b3 ? b3.end : idx + 1;
          }
        }
        continue;
      }
      if (s[idx] === "\\") idx += 2;
      else idx++;
    }
    return idx;
  }

  function stripOuterMatrix(src, kind) {
    var s = String(src || "").trim();
    if (kind === "xymatrix") {
      var bx = s.match(/\\begin\s*\{xymatrix\}/);
      if (bx) {
        var xp = skipWs(s, bx.index + bx[0].length);
        var xend = s.lastIndexOf("\\end{xymatrix}");
        return { body: xend > xp ? s.slice(xp, xend) : s.slice(xp), ampEscaped: false };
      }
      var m = s.match(/\\xymatrix\b/);
      if (m) {
        var idx = skipXyMatrixModifiers(s, m.index + m[0].length);
        var b = readBalanced(s, idx, "{", "}");
        if (b) return { body: b.text, ampEscaped: false };
      }
      return { body: s, ampEscaped: false };
    }
    var bm = s.match(/\\begin\s*\{tikzcd\}/);
    if (bm) {
      var p = skipWs(s, bm.index + bm[0].length);
      var ampEscaped = false;
      if (s[p] === "[") {
        var opt = readBalanced(s, p, "[", "]");
        if (opt) {
          if (/ampersand\s+replacement\s*=\s*\\&/.test(opt.text)) ampEscaped = true;
          p = opt.end;
        }
      }
      var endIdx = s.lastIndexOf("\\end{tikzcd}");
      return { body: endIdx > p ? s.slice(p, endIdx) : s.slice(p), ampEscaped: ampEscaped };
    }
    return { body: s, ampEscaped: /ampersand\s+replacement\s*=\s*\\&/.test(s) };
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
        while (i < body.length && (body[i] === " " || body[i] === "\t")) i++;
        if (body[i] === "*") {
          i++;
          while (i < body.length && (body[i] === " " || body[i] === "\t")) i++;
        }
        // Only consume same-line `\\[dim]` spacing arguments (never row-initial `[X/G]`, `[E]`, `[0,1]`).
        if (body[i] === "[") {
          var sp = readBalanced(body, i, "[", "]");
          if (sp && /^[+-]?(?:\d+(?:\.\d*)?|\.\d+)\s*(?:pt|pc|in|bp|cm|mm|dd|cc|sp|em|ex|mu)$/i.test(sp.text.trim())) {
            i = sp.end;
          }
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

  function splitTopLevelCols(row, ampEscaped) {
    var cols = [];
    var cur = "";
    var depth = 0;
    var envDepth = 0;
    var i = 0;
    while (i < row.length) {
      if (row.slice(i, i + 7) === "\\begin{") {
        envDepth++;
        cur += "\\begin{";
        i += 7;
        continue;
      }
      if (row.slice(i, i + 5) === "\\end{") {
        if (envDepth > 0) envDepth--;
        cur += "\\end{";
        i += 5;
        continue;
      }
      if (ampEscaped && depth === 0 && envDepth === 0 && row[i] === "\\" && row[i + 1] === "&") {
        cols.push(cur);
        cur = "";
        i += 2;
        continue;
      }
      if (row[i] === "\\" && i + 1 < row.length) {
        cur += row[i] + row[i + 1];
        i += 2;
        continue;
      }
      if (row[i] === "{") depth++;
      else if (row[i] === "}" && depth > 0) depth--;
      else if (!ampEscaped && row[i] === "&" && depth === 0 && envDepth === 0) {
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
    var s = String(spec == null ? "" : spec).trim();
    if (!s) return { style: "none", reversed: false };
    var hasLeft = s.indexOf("<-") !== -1 || s.indexOf("<=") !== -1 || s.indexOf("<<-") !== -1 || s.indexOf("<..") !== -1 || s.indexOf("<~") !== -1;
    var hasRight = s.indexOf("->") !== -1 || s.indexOf("=>") !== -1 || s.indexOf("->>") !== -1 || s.indexOf("..>") !== -1 || s.indexOf("~>") !== -1;
    var reversed = hasLeft && !hasRight;
    if (s === "=" || s === "==" || (/^=+$/.test(s))) return { style: "equal", reversed: false };
    if (s.indexOf("<=>") !== -1) return { style: "double", reversed: false };
    if (s.indexOf("=>") !== -1 || s.indexOf("<=") !== -1) return { style: "double", reversed: reversed };
    if (hasLeft && hasRight) return { style: "bidir", reversed: false };
    if (s.indexOf("->>") !== -1 || s.indexOf("<<-") !== -1 || s.indexOf(">>") !== -1) return { style: "epi", reversed: reversed };
    if ((s.indexOf("(") !== -1 || s.indexOf(")") !== -1) && (hasRight || hasLeft)) return { style: "hook", reversed: reversed };
    if (s.indexOf("|->") !== -1 || s.indexOf("<-|") !== -1 || s.indexOf("|>") !== -1) return { style: "mapsto", reversed: reversed };
    if (s.indexOf("..") !== -1) return { style: "dotted", reversed: reversed };
    if (s.indexOf("--") !== -1 || s.indexOf("~>") !== -1 || s.indexOf("<~") !== -1) return { style: "dashed", reversed: reversed };
    if (s === "-" || (!hasRight && !hasLeft)) return { style: "dash", reversed: false };
    return { style: "normal", reversed: reversed };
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
      // Support xy-pic [2cell] macros: \rtwocell, \rrtwocell, \dtwocell, \ruppertwocell, \rlowertwocell, etc.
      if (cellStr[i] === "\\") {
        var twM = cellStr.slice(i).match(/^\\([rlud]+)(upper|lower)?twocell\b/);
        if (twM) {
          var twDir = twM[1];
          var twKind = twM[2] || "both";
          var tp = i + twM[0].length;
          // Skip optional <bend> or @modifiers
          while (tp < n) {
            tp = skipWs(cellStr, tp);
            if (cellStr[tp] === "<") {
              var tb = readBalanced(cellStr, tp, "<", ">");
              if (tb) { tp = tb.end; continue; }
            }
            if (cellStr[tp] === "@") {
              tp = skipXyMatrixModifiers(cellStr, tp);
              continue;
            }
            break;
          }
          var upLbl = "";
          var loLbl = "";
          while (tp < n) {
            var tq = skipWs(cellStr, tp);
            if (tq < n && (cellStr[tq] === "^" || cellStr[tq] === "_")) {
              var sgn = cellStr[tq];
              var atm = readTexAtom(cellStr, tq + 1);
              if (!atm) break;
              if (sgn === "^") upLbl = atm.text.trim();
              else loLbl = atm.text.trim();
              tp = atm.end;
              continue;
            }
            break;
          }
          var cellLbl = "";
          var lq = skipWs(cellStr, tp);
          if (lq < n && cellStr[lq] === "{") {
            var cb = readBalanced(cellStr, lq, "{", "}");
            if (cb) {
              cellLbl = cb.text.trim();
              tp = cb.end;
            }
          }
          var twDelta = parseDirDelta(twDir);
          if (twDelta) {
            if (twKind === "both" || twKind === "upper") {
              arrows.push({
                r1: r, c1: c, r2: r + twDelta.dr, c2: c + twDelta.dc,
                style: "normal", reversed: false, shift: 0, curve: 18,
                labels: upLbl ? [{ side: "^", text: upLbl, t: 0.5 }] : []
              });
            }
            if (twKind === "both" || twKind === "lower") {
              arrows.push({
                r1: r, c1: c, r2: r + twDelta.dr, c2: c + twDelta.dc,
                style: "normal", reversed: false, shift: 0, curve: -18,
                labels: loLbl ? [{ side: "_", text: loLbl, t: 0.5 }] : []
              });
            }
            arrows.push({
              r1: r, c1: c, r2: r + twDelta.dr, c2: c + twDelta.dc,
              style: "twocell", reversed: false, shift: 0, curve: 0,
              labels: cellLbl ? [{ side: "|", text: cellLbl, t: 0.5 }] : []
            });
            i = tp;
            continue;
          }
        }
      }

      if (cellStr.slice(i, i + 3) === "\\ar" && (i + 3 >= n || !/[A-Za-z]/.test(cellStr[i + 3]))) {
        var p = i + 3;
        var style = "normal";
        var reversed = false;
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
                var parsedSt = parseXyStyle(st.text);
                style = parsedSt.style;
                reversed = parsedSt.reversed;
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
            } else if (cellStr[p] === "2") {
              style = "double";
              p++;
              continue;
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
              if (cellStr[q] === "-") { q++; continue; }
              if (cellStr[q] === "<") { posT = 0.28; q++; continue; }
              if (cellStr[q] === ">") { posT = 0.72; q++; continue; }
              if (cellStr[q] === "!") {
                q++;
                if (q < n && cellStr[q] === "{") {
                  var exclB = readBalanced(cellStr, q, "{", "}");
                  if (exclB) { q = exclB.end; continue; }
                }
                continue;
              }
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
              style: style, reversed: reversed, shift: shift, curve: curve, labels: labels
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
          // Classic tikzcd 0.9 syntax: \ar[opts]{dir}[lblOpts]{label}...
          var braceDir = null;
          var braceLabels = [];
          while (p < n) {
            var bp = skipWs(cellStr, p);
            if (cellStr[bp] === "{") {
              var bArg = readBalanced(cellStr, bp, "{", "}");
              if (!bArg) break;
              var bTxt = bArg.text.trim();
              if (!braceDir && !defaultDir && /^[rlud]+$/.test(bTxt)) {
                braceDir = bTxt;
              } else if (bTxt) {
                braceLabels.push({ side: "^", text: bTxt, t: 0.5 });
              }
              p = bArg.end;
              continue;
            }
            if (cellStr[bp] === "[" && braceDir) {
              var lo = readBalanced(cellStr, bp, "[", "]");
              if (!lo) break;
              var loLow = lo.text.toLowerCase();
              var lSide = loLow.indexOf("description") !== -1 || loLow.indexOf("marking") !== -1
                ? "|"
                : (loLow.indexOf("swap") !== -1 || lo.text.trim() === "'" ? "_" : "^");
              var bp2 = skipWs(cellStr, lo.end);
              if (cellStr[bp2] === "{") {
                var lbArg = readBalanced(cellStr, bp2, "{", "}");
                if (lbArg) {
                  if (lbArg.text.trim()) braceLabels.push({ side: lSide, text: lbArg.text.trim(), t: 0.5 });
                  p = lbArg.end;
                  continue;
                }
              }
              p = lo.end;
              continue;
            }
            break;
          }
          var dir = defaultDir || braceDir;
          var fromCoord = null;
          var targetCoord = null;
          var fromName = null;
          var toName = null;
          var arrowName = null;
          var isLoop = false;
          var style = "normal";
          var reversed = false;
          var shift = 0;
          var curve = 0;
          var globalSwap = false;
          var labels = braceLabels;
          opts.forEach(function (tok) {
            if (!tok) return;
            var nm = tok.match(/\bname\s*=\s*([A-Za-z0-9_.:-]+)/);
            if (nm) arrowName = nm[1];
            var qm = tok.match(/^"([\s\S]*)"(.*)$/);
            if (qm) {
              var lblTxt = qm[1].trim();
              var tail = qm[2].trim();
              if (lblTxt) {
                var side = (tail.indexOf("description") !== -1 || tail.indexOf("marking") !== -1) ? "|" : (tail.indexOf("'") !== -1 ? "_" : "^");
                labels.push({ side: side, text: lblTxt, t: 0.5 });
              }
              return;
            }
            if (!dir && /^[rlud]+$/.test(tok)) { dir = tok; return; }
            var fromM = tok.match(/^from\s*=\s*(\d+)\s*-\s*(\d+)$/);
            if (fromM) { fromCoord = { r1: parseInt(fromM[1], 10) - 1, c1: parseInt(fromM[2], 10) - 1 }; return; }
            var toM = tok.match(/^to\s*=\s*(\d+)\s*-\s*(\d+)$/);
            if (toM) { targetCoord = { r2: parseInt(toM[1], 10) - 1, c2: parseInt(toM[2], 10) - 1 }; return; }
            var fromN = tok.match(/^from\s*=\s*([A-Za-z0-9_.:-]+)$/);
            if (fromN) { fromName = fromN[1]; return; }
            var toN = tok.match(/^to\s*=\s*([A-Za-z0-9_.:-]+)$/);
            if (toN) { toName = toN[1]; return; }
            var low = tok.toLowerCase();
            if (low === "loop" || low.indexOf("loop ") === 0) isLoop = true;
            else if (low === "swap" || tok === "'") globalSwap = true;
            else if (low === "phantom") style = "none";
            else if (low === "dashed" || tok === "-->" || tok === "<--") { style = "dashed"; if (tok === "<--") reversed = true; }
            else if (low === "dotted" || tok === "..>") style = "dotted";
            else if (low === "hook" || low === "hook'" || low === "hookrightarrow" || tok === "hook->") style = "hook";
            else if (low === "hookleftarrow" || tok === "<-hook") { style = "hook"; reversed = true; }
            else if (low === "two heads" || low === "twoheadrightarrow" || tok === "->>") style = "epi";
            else if (low === "twoheadleftarrow" || tok === "<<-") { style = "epi"; reversed = true; }
            else if (low === "mapsto" || tok === "|->") style = "mapsto";
            else if (low === "mapsfrom" || tok === "<-|") { style = "mapsto"; reversed = true; }
            else if (low === "equal" || low === "equals" || tok === "=" || tok === "==") style = "equal";
            else if (tok === "Rightarrow" || tok === "=>") style = "double";
            else if (tok === "Leftarrow" || tok === "<=") { style = "double"; reversed = true; }
            else if (low === "leftarrow" || tok === "<-") reversed = true;
            else if (low === "dash" || low === "no head" || tok === "-") style = "dash";
            else if (low === "leftrightarrow" || tok === "<->") style = "bidir";
            else if (low.indexOf("curve") === 0) {
              var hm = tok.match(/height\s*=\s*([+-]?(?:\d+(?:\.\d*)?|\.\d+))\s*(pt|em|ex|px|mm|cm)?/i);
              if (hm) {
                var hNum = parseFloat(hm[1]);
                var unit = (hm[2] || "pt").toLowerCase();
                var scale = unit === "em" ? 12 : (unit === "ex" ? 6 : (unit === "mm" ? 3.5 : (unit === "cm" ? 35 : 1.33)));
                if (!isNaN(hNum)) curve = Math.max(-64, Math.min(64, -hNum * scale));
              }
            }
            else if (low.indexOf("bend left") === 0) {
              var blm = tok.match(/=\s*([+-]?\d+(?:\.\d+)?)/);
              var bld = blm ? parseFloat(blm[1]) : 30;
              curve = isNaN(bld) ? 24 : Math.max(-64, Math.min(64, bld * 0.8));
            }
            else if (low.indexOf("bend right") === 0) {
              var brm = tok.match(/=\s*([+-]?\d+(?:\.\d+)?)/);
              var brd = brm ? parseFloat(brm[1]) : 30;
              curve = isNaN(brd) ? -24 : Math.max(-64, Math.min(64, -brd * 0.8));
            }
            else if (low.indexOf("shift left") === 0) {
              var slm = tok.match(/=\s*([+-]?\d+(?:\.\d+)?)/);
              var slv = slm ? parseFloat(slm[1]) : 1;
              shift = isNaN(slv) ? 5 : Math.max(-30, Math.min(30, slv * 5));
            }
            else if (low.indexOf("shift right") === 0) {
              var srm = tok.match(/=\s*([+-]?\d+(?:\.\d+)?)/);
              var srv = srm ? parseFloat(srm[1]) : 1;
              shift = isNaN(srv) ? -5 : Math.max(-30, Math.min(30, -srv * 5));
            }
          });
          if (globalSwap) {
            labels.forEach(function (lb) {
              if (lb.side === "^") lb.side = "_";
              else if (lb.side === "_") lb.side = "^";
            });
          }
          if (isLoop || (fromCoord && targetCoord && fromCoord.r1 === targetCoord.r2 && fromCoord.c1 === targetCoord.c2)) {
            i = p;
            continue;
          }
          var sr = fromCoord ? fromCoord.r1 : r;
          var sc = fromCoord ? fromCoord.c1 : c;
          var dest = targetCoord;
          if (!dest && dir) {
            var dlt = parseDirDelta(dir);
            if (dlt) dest = { r2: sr + dlt.dr, c2: sc + dlt.dc };
          }
          if (dest || (fromName || toName)) {
            arrows.push({
              r1: sr, c1: sc,
              r2: dest ? dest.r2 : sr,
              c2: dest ? dest.c2 : sc,
              fromName: fromName,
              toName: toName,
              name: arrowName,
              style: style, reversed: reversed, shift: shift, curve: curve, labels: labels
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
    var outer = stripOuterMatrix(src, kind);
    var body = outer.body;
    var ampEscaped = outer.ampEscaped;
    var rawRows = splitTopLevelRows(body);
    if (!rawRows.length) return null;
    var grid = [];
    var arrows = [];
    var maxCols = 0;
    for (var r = 0; r < rawRows.length; r++) {
      var rawCols = splitTopLevelCols(rawRows[r], ampEscaped);
      if (rawCols.length > maxCols) maxCols = rawCols.length;
      var rowNodes = [];
      for (var c = 0; c < rawCols.length; c++) {
        var parsed = kind === "tikzcd" ? parseTikzCell(rawCols[c], r, c) : parseXyCell(rawCols[c], r, c);
        if (/\\(?:[rlud]+(?:upper|lower)?twocell|ar\b|arrow\b)/.test(parsed.tex)) {
          return null;
        }
        rowNodes.push(parsed.tex);
        for (var k = 0; k < parsed.arrows.length; k++) arrows.push(parsed.arrows[k]);
      }
      grid.push(rowNodes);
    }
    var nRows = grid.length;
    if (nRows === 0 || maxCols === 0) return null;
    // Bound grid cells and arrows to prevent main-thread layout stalls on adversarial inputs.
    if (nRows * maxCols > 400 || arrows.length > 250) return null;
    // Resolve quiver.app named arrow targets (`name=0`, `from=0, to=1`) preserving curve/shift metadata
    var namedMap = Object.create(null);
    arrows.forEach(function (a) {
      if (a.name && !a.fromName && !a.toName) {
        namedMap[a.name] = {
          name: a.name,
          r1: a.r1,
          c1: a.c1,
          r2: a.r2,
          c2: a.c2,
          curve: a.curve || 0,
          shift: a.shift || 0
        };
      }
    });
    arrows.forEach(function (a) {
      if (a.fromName && namedMap[a.fromName]) {
        a.fromEdge = namedMap[a.fromName];
      }
      if (a.toName && namedMap[a.toName]) {
        a.toEdge = namedMap[a.toName];
      }
    });
    var validArrows = arrows.filter(function (a) {
      if ((a.fromName && !a.fromEdge) || (a.toName && !a.toEdge)) return false;
      var ok1 = a.fromEdge ? true : (a.r1 >= 0 && a.r1 < nRows && a.c1 >= 0 && a.c1 < maxCols);
      var ok2 = a.toEdge ? true : (a.r2 >= 0 && a.r2 < nRows && a.c2 >= 0 && a.c2 < maxCols);
      if (!ok1 || !ok2) return false;
      return !!(a.fromEdge || a.toEdge || a.r1 !== a.r2 || a.c1 !== a.c2);
    });
    // Fail closed to raw TeX if zero valid arrows were parsed (avoids arrowless red-error boxes).
    if (!validArrows.length) return null;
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

  function drawHookTail(svg, sx, sy, ux, uy, lnx, lny) {
    var hcx = sx + lnx * 3.2;
    var hcy = sy + lny * 3.2;
    var hx1 = sx + lnx * 6.4;
    var hy1 = sy + lny * 6.4;
    var hbx = hcx - ux * 3.2;
    var hby = hcy - uy * 3.2;
    svg.appendChild(svgEl("path", {
      d: "M " + hx1.toFixed(2) + " " + hy1.toFixed(2)
        + " Q " + (hbx + lnx * 3.2).toFixed(2) + " " + (hby + lny * 3.2).toFixed(2) + " " + hbx.toFixed(2) + " " + hby.toFixed(2)
        + " Q " + (hbx - lnx * 3.2).toFixed(2) + " " + (hby - lny * 3.2).toFixed(2) + " " + sx.toFixed(2) + " " + sy.toFixed(2),
      fill: "none", stroke: "currentColor", "stroke-width": "1.15"
    }));
  }

  function renderTexHtml(tex, macros, extraOrigins) {
    if (!tex) return "";
    // Clean xcolor rgb,255 and \scalebox{...}{$...$} inside diagram node/arrow labels
    var cleanTex = String(tex)
      .replace(/\\scalebox\{[^}]*\}\{\s*\$([\s\S]*?)\$\s*\}/g, "$1")
      .replace(/\\scalebox\{[^}]*\}\{([^{}]*)\}/g, "$1")
      .replace(/\\mbox\{([^{}]*)\}/g, "\\text{$1}")
      .replace(/\\textcolor\{rgb,255:red,(\d+);green,(\d+);blue,(\d+)\}/g, function (_, r, g, b) {
        var hx = function (n) { return Math.max(0, Math.min(255, parseInt(n, 10) || 0)).toString(16).padStart(2, "0"); };
        return "\\textcolor{#" + hx(r) + hx(g) + hx(b) + "}";
      });
    if (window.katex && typeof window.katex.renderToString === "function") {
      var buildCfg = window.Autocrank && window.Autocrank.buildKatexConfig;
      if (typeof buildCfg === "function") {
        try {
          var cfg = buildCfg(macros || {}, extraOrigins || null, { wrap: true });
          return window.katex.renderToString(cleanTex, {
            macros: cfg.macros,
            displayMode: false,
            throwOnError: true,
            trust: cfg.trust,
            strict: cfg.strict,
            maxSize: 20,
            maxExpand: 500
          });
        } catch (_) {
          try {
            var plain = buildCfg(macros || {}, extraOrigins || null, { wrap: false });
            return window.katex.renderToString(cleanTex, {
              macros: plain.macros,
              displayMode: false,
              throwOnError: false,
              trust: false,
              maxSize: 20,
              maxExpand: 500
            });
          } catch (_) {}
        }
      }
      try {
        return window.katex.renderToString(cleanTex, {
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
    sp.textContent = cleanTex;
    return sp.innerHTML;
  }

  function applyDynamicGridTracks(canvas, model, macros, extraOrigins) {
    var grid = canvas.querySelector(".ac-cd-grid");
    var labelLayer = canvas.querySelector(".ac-cd-labels");
    if (!grid || !labelLayer) return;
    var colGaps = [];
    for (var c = 0; c < Math.max(0, model.cols - 1); c++) colGaps.push(54);
    var rowGaps = [];
    for (var r = 0; r < Math.max(0, model.rows - 1); r++) rowGaps.push(46);

    // Batch all label probes into one DOM write followed by one read pass (avoids O(A^2) layout thrashing).
    labelLayer.innerHTML = "";
    var frag = document.createDocumentFragment();
    var pending = [];
    model.arrows.forEach(function (a) {
      if (!a.labels || !a.labels.length || a.style === "twocell") return;
      var arrowProbes = [];
      a.labels.forEach(function (lb) {
        if (!lb.text) return;
        var probe = document.createElement("div");
        probe.className = "ac-cd-label";
        probe.style.visibility = "hidden";
        probe.style.left = "0px";
        probe.style.top = "0px";
        probe.innerHTML = renderTexHtml(lb.text, macros, extraOrigins);
        frag.appendChild(probe);
        arrowProbes.push(probe);
      });
      if (arrowProbes.length) pending.push({ a: a, probes: arrowProbes });
    });
    if (pending.length) {
      labelLayer.appendChild(frag);
      pending.forEach(function (entry) {
        var maxW = 0, maxH = 0;
        entry.probes.forEach(function (probe) {
          var pr = probe.getBoundingClientRect();
          if (pr.width > maxW) maxW = pr.width;
          if (pr.height > maxH) maxH = pr.height;
        });
        var a = entry.a;
        var dc = Math.abs((a.c2 || 0) - (a.c1 || 0));
        var dr = Math.abs((a.r2 || 0) - (a.r1 || 0));
        if (dc > 0 && maxW > 0) {
          var minC = Math.min(a.c1, a.c2);
          var needC = Math.min(440, Math.ceil((maxW + 36) / dc));
          for (var ci = minC; ci < minC + dc && ci < colGaps.length; ci++) {
            if (needC > colGaps[ci]) colGaps[ci] = needC;
          }
        }
        if (dr > 0 && maxH > 0) {
          var minR = Math.min(a.r1, a.r2);
          var needR = Math.min(220, Math.ceil((maxH + 30) / dr));
          for (var ri = minR; ri < minR + dr && ri < rowGaps.length; ri++) {
            if (needR > rowGaps[ri]) rowGaps[ri] = needR;
          }
        }
      });
      labelLayer.innerHTML = "";
    }

    var colTracks = [];
    for (var ct = 0; ct < model.cols; ct++) {
      colTracks.push("auto");
      if (ct < colGaps.length) colTracks.push(colGaps[ct] + "px");
    }
    var rowTracks = [];
    for (var rt = 0; rt < model.rows; rt++) {
      rowTracks.push("auto");
      if (rt < rowGaps.length) rowTracks.push(rowGaps[rt] + "px");
    }
    grid.style.columnGap = "0px";
    grid.style.rowGap = "0px";
    grid.style.gridTemplateColumns = colTracks.join(" ");
    grid.style.gridTemplateRows = rowTracks.join(" ");
  }

  function layoutDiagram(canvas, model, macros, extraOrigins, isRepass) {
    if (!isRepass) {
      canvas.style.paddingTop = "";
      canvas.style.paddingBottom = "";
    }
    var initRect = canvas.getBoundingClientRect();
    if (!initRect.width || !initRect.height) return false;
    var svg = canvas.querySelector(".ac-cd-svg");
    var labelLayer = canvas.querySelector(".ac-cd-labels");
    if (!svg || !labelLayer) return false;
    if (!isRepass) {
      applyDynamicGridTracks(canvas, model, macros, extraOrigins);
    }
    var cRect = canvas.getBoundingClientRect();
    if (!cRect.width || !cRect.height) return false;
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

    var pairCounts = {};
    model.arrows.forEach(function (a) {
      if (a.style === "none" || a.style === "twocell" || a.fromEdge || a.toEdge) return;
      var k = a.r1 + "," + a.c1 + "->" + a.r2 + "," + a.c2;
      pairCounts[k] = (pairCounts[k] || 0) + 1;
    });
    var pairSeen = {};

    var namedMidpoints = Object.create(null);
    var labelFrag = document.createDocumentFragment();
    var deferredLabels = [];

    function resolveEndpointBox(r, c, edge) {
      if (edge) {
        if (edge.name && namedMidpoints[edge.name]) {
          return namedMidpoints[edge.name];
        }
        var e1 = boxes[edge.r1 + "," + edge.c1];
        var e2 = boxes[edge.r2 + "," + edge.c2];
        if (e1 && e2) {
          var edx = e2.cx - e1.cx;
          var edy = e2.cy - e1.cy;
          var edist = Math.hypot(edx, edy) || 1;
          var elnx = edy / edist;
          var elny = -edx / edist;
          var off = (edge.shift || 0) + (edge.curve || 0) * 0.5;
          return {
            cx: (e1.cx + e2.cx) * 0.5 + elnx * off,
            cy: (e1.cy + e2.cy) * 0.5 + elny * off,
            hw: 8,
            hh: 8
          };
        }
      }
      return boxes[r + "," + c];
    }

    // Draw base 1-cells before named-target 2-cells so `namedMidpoints` has exact curved coordinates.
    var orderedArrows = model.arrows.filter(function (a) { return !(a.fromEdge || a.toEdge); })
      .concat(model.arrows.filter(function (a) { return !!(a.fromEdge || a.toEdge); }));

    orderedArrows.forEach(function (a) {
      var b1 = resolveEndpointBox(a.r1, a.c1, a.fromEdge);
      var b2 = resolveEndpointBox(a.r2, a.c2, a.toEdge);
      if (!b1 || !b2) return;
      var dx = b2.cx - b1.cx;
      var dy = b2.cy - b1.cy;
      var dist = Math.hypot(dx, dy);
      if (dist < 4) return;
      var ux = dx / dist;
      var uy = dy / dist;
      var lnx = uy;
      var lny = -ux;

      if (a.style === "twocell") {
        // Render centered perpendicular double arrow pointing from upper 1-cell toward lower 1-cell
        var tmx = (b1.cx + b2.cx) / 2;
        var tmy = (b1.cy + b2.cy) / 2;
        var dnx = -lnx;
        var dny = -lny;
        var halfLen = 6.5;
        var s2x = tmx - dnx * halfLen;
        var s2y = tmy - dny * halfLen;
        var e2x = tmx + dnx * halfLen;
        var e2y = tmy + dny * halfLen;
        [-1.6, 1.6].forEach(function (off) {
          svg.appendChild(svgEl("line", {
            x1: (s2x + ux * off).toFixed(2), y1: (s2y + uy * off).toFixed(2),
            x2: (e2x - dnx * 2.5 + ux * off).toFixed(2), y2: (e2y - dny * 2.5 + uy * off).toFixed(2),
            stroke: "currentColor", "stroke-width": "1.1"
          }));
        });
        drawChevron(svg, e2x, e2y, dnx, dny, 5);
        (a.labels || []).forEach(function (lb) {
          if (!lb.text) return;
          var el = document.createElement("div");
          el.className = "ac-cd-label";
          el.innerHTML = renderTexHtml(lb.text, macros, extraOrigins);
          el.style.left = (tmx + ux * 12).toFixed(1) + "px";
          el.style.top = (tmy + uy * 12).toFixed(1) + "px";
          labelFrag.appendChild(el);
          deferredLabels.push({ kind: "twocell", el: el, tmx: tmx, tmy: tmy, ux: ux, uy: uy });
        });
        return;
      }

      var isNamedEdgeArrow = !!(a.fromEdge || a.toEdge);
      var shift = a.shift || 0;
      var fwdK = a.r1 + "," + a.c1 + "->" + a.r2 + "," + a.c2;
      var revK = a.r2 + "," + a.c2 + "->" + a.r1 + "," + a.c1;
      if (!isNamedEdgeArrow && a.style !== "none" && shift === 0 && a.curve === 0) {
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
      if (isNamedEdgeArrow) {
        var maxHalfTrim = Math.max(0, (dist - 8) * 0.5);
        var rawT1 = Math.hypot(p1.x - b1.cx, p1.y - b1.cy);
        var rawT2 = Math.hypot(p2.x - b2.cx, p2.y - b2.cy);
        var t1 = Math.min(rawT1, maxHalfTrim);
        var t2 = Math.min(rawT2, maxHalfTrim);
        p1 = { x: b1.cx + ux * t1, y: b1.cy + uy * t1 };
        p2 = { x: b2.cx - ux * t2, y: b2.cy - uy * t2 };
      }
      var sx = p1.x + lnx * shift;
      var sy = p1.y + lny * shift;
      var ex = p2.x + lnx * shift;
      var ey = p2.y + lny * shift;
      var segLen = Math.hypot(ex - sx, ey - sy);
      if (segLen < 4 || ((ex - sx) * ux + (ey - sy) * uy) <= 0) return;

      var curve = a.curve || 0;
      var mx = (sx + ex) / 2 + lnx * curve;
      var my = (sy + ey) / 2 + lny * curve;
      if (a.name && !a.fromEdge && !a.toEdge) {
        namedMidpoints[a.name] = {
          cx: 0.25 * sx + 0.5 * mx + 0.25 * ex,
          cy: 0.25 * sy + 0.5 * my + 0.25 * ey,
          hw: 4,
          hh: 4
        };
      }
      var makePath = function (off, trimStart, trimEnd) {
        var ts = trimStart || 0;
        var te = trimEnd || 0;
        var x1 = sx + lnx * off + ux * ts;
        var y1 = sy + lny * off + uy * ts;
        var x2 = ex + lnx * off - ux * te;
        var y2 = ey + lny * off - uy * te;
        if (Math.abs(curve) < 0.5) {
          return "M " + x1.toFixed(2) + " " + y1.toFixed(2) + " L " + x2.toFixed(2) + " " + y2.toFixed(2);
        }
        var cxp = mx + lnx * off;
        var cyp = my + lny * off;
        return "M " + x1.toFixed(2) + " " + y1.toFixed(2) + " Q " + cxp.toFixed(2) + " " + cyp.toFixed(2) + " " + x2.toFixed(2) + " " + y2.toFixed(2);
      };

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

      if (a.style !== "none") {
        var rev = !!a.reversed;
        var headX = rev ? sx : ex;
        var headY = rev ? sy : ey;
        var headUx = rev ? -sux : tux;
        var headUy = rev ? -suy : tuy;
        var tailX = rev ? ex : sx;
        var tailY = rev ? ey : sy;
        var tailUx = rev ? -tux : sux;
        var tailUy = rev ? -tuy : suy;

        if (a.style === "equal" || a.style === "double") {
          var gap = segLen < 11 ? 1.5 : 2.0;
          var dblTrim = Math.min(3.5, segLen * 0.35);
          var stTrim = (a.style === "double" && rev) ? dblTrim : 0;
          var enTrim = (a.style === "double" && !rev) ? dblTrim : 0;
          var dblHead = Math.min(7.5, Math.max(4.5, segLen * 0.6));
          [-gap, gap].forEach(function (off) {
            svg.appendChild(svgEl("path", {
              d: makePath(off, stTrim, enTrim), fill: "none", stroke: "currentColor", "stroke-width": "1.15"
            }));
          });
          if (a.style === "double") drawChevron(svg, headX, headY, headUx, headUy, dblHead);
        } else {
          var dashAttr = a.style === "dashed" ? "5 4" : (a.style === "dotted" ? "2 3" : null);
          var pathAttrs = { d: makePath(0, 0, 0), fill: "none", stroke: "currentColor", "stroke-width": "1.2" };
          if (dashAttr) pathAttrs["stroke-dasharray"] = dashAttr;
          svg.appendChild(svgEl("path", pathAttrs));

          if (a.style !== "dash") {
            drawChevron(svg, headX, headY, headUx, headUy, 6);
            if (a.style === "epi") {
              drawChevron(svg, headX - headUx * 4.5, headY - headUy * 4.5, headUx, headUy, 6);
            } else if (a.style === "bidir") {
              drawChevron(svg, sx, sy, -sux, -suy, 6);
            }
          }
          if (a.style === "mapsto") {
            svg.appendChild(svgEl("line", {
              x1: (tailX + lnx * 4).toFixed(2), y1: (tailY + lny * 4).toFixed(2),
              x2: (tailX - lnx * 4).toFixed(2), y2: (tailY - lny * 4).toFixed(2),
              stroke: "currentColor", "stroke-width": "1.25"
            }));
          } else if (a.style === "hook") {
            drawHookTail(svg, tailX, tailY, tailUx, tailUy, lnx, lny);
          }
        }
      }

      (a.labels || []).forEach(function (lb) {
        if (!lb.text) return;
        var t = lb.t || 0.5;
        var omt = 1 - t;
        var px = omt * omt * sx + 2 * omt * t * mx + t * t * ex;
        var py = omt * omt * sy + 2 * omt * t * my + t * t * ey;
        var el = document.createElement("div");
        el.className = lb.side === "|" ? "ac-cd-label ac-cd-label-mid" : "ac-cd-label";
        el.innerHTML = renderTexHtml(lb.text, macros, extraOrigins);
        el.style.left = px.toFixed(1) + "px";
        el.style.top = py.toFixed(1) + "px";
        labelFrag.appendChild(el);
        deferredLabels.push({
          kind: "arrow",
          el: el,
          side: lb.side,
          px: px,
          py: py,
          lnx: lnx,
          lny: lny,
          shaftLen: Math.hypot(ex - sx, ey - sy),
          maxHh: Math.max(b1.hh, b2.hh)
        });
      });
    });

    // Single write -> single read -> single write pass for all arrow labels (eliminates O(A^2) reflows).
    var topOver = 0, botOver = 0;
    if (deferredLabels.length) {
      labelLayer.appendChild(labelFrag);
      var measured = deferredLabels.map(function (item) {
        return { item: item, rect: item.el.getBoundingClientRect() };
      });
      measured.forEach(function (m) {
        var it = m.item;
        var lr = m.rect;
        var finalY = it.kind === "twocell" ? (it.tmy + it.uy * (lr.height / 2 + 5)) : it.py;
        if (it.kind === "twocell") {
          it.el.style.left = (it.tmx + it.ux * (lr.width / 2 + 7)).toFixed(1) + "px";
          it.el.style.top = finalY.toFixed(1) + "px";
        } else if (it.side !== "|") {
          var dirSign = it.side === "^" ? 1 : -1;
          var nx = it.lnx * dirSign;
          var ny = it.lny * dirSign;
          var pad = (Math.abs(nx) * (lr.width / 2) + Math.abs(ny) * (lr.height / 2)) + 6;
          if (Math.abs(ny) > 0.5 && lr.width > it.shaftLen - 8) {
            var minClear = it.maxHh + (lr.height / 2) + 4;
            if (pad * Math.abs(ny) < minClear) pad = minClear / Math.abs(ny);
          }
          it.el.style.left = (it.px + nx * pad).toFixed(1) + "px";
          finalY = it.py + ny * pad;
          it.el.style.top = finalY.toFixed(1) + "px";
        }
        var topEdge = cRect.top + finalY - lr.height / 2;
        var botEdge = cRect.top + finalY + lr.height / 2;
        if (topEdge < cRect.top + 4) topOver = Math.max(topOver, Math.ceil(cRect.top + 4 - topEdge));
        if (botEdge > cRect.bottom - 4) botOver = Math.max(botOver, Math.ceil(botEdge - (cRect.bottom - 4)));
      });
    }
    if (!isRepass && (topOver > 0 || botOver > 0)) {
      var cs = window.getComputedStyle(canvas);
      var curTop = parseFloat(cs.paddingTop) || 20;
      var curBot = parseFloat(cs.paddingBottom) || 20;
      if (topOver > 0) canvas.style.paddingTop = Math.ceil(curTop + topOver + 4) + "px";
      if (botOver > 0) canvas.style.paddingBottom = Math.ceil(curBot + botOver + 4) + "px";
      return layoutDiagram(canvas, model, macros, extraOrigins, true);
    }
    return true;
  }

  function renderDiagramCells(grid, model, macros, extraOrigins) {
    var cells = grid.querySelectorAll(".ac-cd-node");
    for (var i = 0; i < cells.length; i++) {
      var cell = cells[i];
      var r = parseInt(cell.getAttribute("data-r") || "0", 10);
      var c = parseInt(cell.getAttribute("data-c") || "0", 10);
      var tex = (model.grid[r] && model.grid[r][c]) || "";
      cell.innerHTML = tex ? renderTexHtml(tex, macros, extraOrigins) : "";
    }
  }

  function relayoutWrap(wrap) {
    var st = wrap && wrap._acCdState;
    if (!st) return;
    renderDiagramCells(st.grid, st.model, st.baseMacros, st.extraOrigins);
    if (!layoutDiagram(st.canvas, st.model, st.baseMacros, st.extraOrigins)) {
      wrap.setAttribute("data-cd-needs-layout", "1");
    } else {
      wrap.removeAttribute("data-cd-needs-layout");
    }
  }

  function upgradeBlock(pre, kind, macros, extraOrigins) {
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
        cell.style.gridRow = String(2 * r + 1);
        cell.style.gridColumn = String(2 * c + 1);
        var tex = (model.grid[r] && model.grid[r][c]) || "";
        if (tex) cell.innerHTML = renderTexHtml(tex, macros, extraOrigins);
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

    wrap._acCdState = {
      model: model,
      baseMacros: Object.assign({}, macros || {}),
      extraOrigins: extraOrigins || null,
      canvas: canvas,
      grid: grid
    };

    var laidOut = layoutDiagram(canvas, model, macros, extraOrigins);
    if (!laidOut) {
      wrap.setAttribute("data-cd-needs-layout", "1");
      requestAnimationFrame(function () {
        if (layoutDiagram(canvas, model, macros, extraOrigins)) {
          wrap.removeAttribute("data-cd-needs-layout");
        }
      });
    }

    toggle.addEventListener("click", function () {
      var showingSrc = !pre.hidden;
      pre.hidden = showingSrc;
      stage.hidden = !showingSrc;
      toggle.textContent = showingSrc ? "TeX" : "Diagram";
      if (showingSrc) relayoutWrap(wrap);
    });
  }

  function renderAutocrankDiagrams(root, macros, extraOrigins) {
    var target = root || document.body;
    if (!target || !target.querySelectorAll) return;
    var codes = target.querySelectorAll("pre > code.language-xymatrix, pre > code.language-tikzcd");
    for (var i = 0; i < codes.length; i++) {
      var code = codes[i];
      var pre = code.parentElement;
      if (!pre || pre.getAttribute("data-cd-done") === "1") continue;
      var closedDet = pre.closest && pre.closest("details:not([open])");
      if (closedDet && closedDet !== target) continue;
      pre.setAttribute("data-cd-done", "1");
      var kind = code.classList.contains("language-tikzcd") ? "tikzcd" : "xymatrix";
      try {
        upgradeBlock(pre, kind, macros || window.Autocrank.macros || {}, extraOrigins || null);
      } catch (_) {
        pre.removeAttribute("data-cd-done");
      }
    }
  }

  function relayoutAutocrankDiagrams(root) {
    var target = root || document.body;
    if (!target || !target.querySelectorAll) return;
    var wraps = target.querySelectorAll(".ac-cd-wrap");
    for (var i = 0; i < wraps.length; i++) {
      relayoutWrap(wraps[i]);
    }
  }

  window.Autocrank.renderDiagrams = renderAutocrankDiagrams;
  window.Autocrank.relayoutDiagrams = relayoutAutocrankDiagrams;
})();
