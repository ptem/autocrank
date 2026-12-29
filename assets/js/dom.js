(function () {
  "use strict";

  function esc(s) {
    return String(s == null ? "" : s)
      .replace(/&/g, "&amp;")
      .replace(/</g, "&lt;")
      .replace(/>/g, "&gt;")
      .replace(/"/g, "&quot;")
      .replace(/'/g, "&#39;");
  }

  function byId(id) {
    return document.getElementById(id);
  }

  function appendChild(parent, child) {
    if (child == null || child === false) return;
    if (Array.isArray(child)) {
      for (var i = 0; i < child.length; i++) appendChild(parent, child[i]);
    } else if (typeof child === "string" || typeof child === "number") {
      parent.appendChild(document.createTextNode(String(child)));
    } else {
      parent.appendChild(child);
    }
  }

  function el(tag, attrs, children) {
    var node = document.createElement(tag);
    if (attrs) {
      Object.keys(attrs).forEach(function (k) {
        var v = attrs[k];
        if (v == null || v === false) return;
        if (k === "class" || k === "className") node.className = v;
        else if (k === "text") node.textContent = String(v);
        else if (k === "html") node.innerHTML = String(v);
        else if (k === "style" && typeof v === "object") Object.assign(node.style, v);
        else if (k === "on" && typeof v === "object") {
          Object.keys(v).forEach(function (ev) {
            if (v[ev]) node.addEventListener(ev, v[ev]);
          });
        } else if (k === "type" || k === "id" || k === "title" || k === "value" || k === "disabled" || k === "hidden" || k === "selected") {
          node[k] = v;
        } else {
          node.setAttribute(k, v === true ? "" : String(v));
        }
      });
    }
    appendChild(node, children);
    return node;
  }

  function csrf() {
    return window.Autocrank.csrf || "";
  }

  function csrfHeaders(token, extra) {
    var hdrs = Object.assign({}, extra || {});
    hdrs["X-Autocrank-Csrf"] = token != null ? token : csrf();
    return hdrs;
  }

  function extractHttpError(status, parsed, rawText) {
    var msg = "";
    if (parsed && typeof parsed === "object" && typeof parsed.error === "string" && parsed.error.trim()) {
      msg = parsed.error.trim();
    } else if (typeof rawText === "string" && rawText.trim()) {
      msg = rawText.trim();
    }
    if (status === 403 && /csrf/i.test(msg)) {
      return "Session expired after server restart. Reload the page and try again.";
    }
    return msg || ("HTTP " + status);
  }

  function parseJsonResponse(r) {
    return r.text().then(function (txt) {
      try {
        var parsed = txt ? JSON.parse(txt) : null;
        if (!r.ok) {
          var errMsg = extractHttpError(r.status, parsed, txt);
          if (parsed && typeof parsed === "object") parsed.error = errMsg;
          else parsed = { error: errMsg };
        }
        return { ok: r.ok, status: r.status, body: parsed };
      } catch (_) {
        var msg = extractHttpError(r.status, null, txt);
        return { ok: r.ok, status: r.status, body: { error: msg } };
      }
    });
  }

  function getJson(url, opts) {
    return fetch(url, opts).then(parseJsonResponse);
  }

  function postJson(url, payload, opts) {
    var o = opts || {};
    var headers = csrfHeaders(o.csrf, o.headers);
    var req = { method: "POST", headers: headers };
    if (payload !== undefined) {
      headers["Content-Type"] = "application/json";
      req.body = JSON.stringify(payload);
    }
    if (o.signal) req.signal = o.signal;
    return fetch(url, req).then(parseJsonResponse);
  }

  function postForm(url, params, opts) {
    var o = opts || {};
    var body = new URLSearchParams();
    var isSearchParams = typeof URLSearchParams !== "undefined" && params instanceof URLSearchParams;
    var isFormData = typeof FormData !== "undefined" && params instanceof FormData;
    if (isSearchParams) {
      params.forEach(function (v, k) {
        if (v !== undefined && v !== null) body.append(k, String(v));
      });
    } else if (isFormData) {
      params.forEach(function (v, k) {
        if (v !== undefined && v !== null) body.append(k, String(v));
      });
    } else {
      Object.keys(params || {}).forEach(function (k) {
        if (params[k] !== undefined && params[k] !== null) body.set(k, String(params[k]));
      });
    }
    var paramCsrf = (isSearchParams || isFormData)
      ? params.get("csrf")
      : (params && params.csrf != null ? params.csrf : null);
    var csrf = o.csrf != null ? o.csrf : (paramCsrf != null ? paramCsrf : undefined);
    var headers = csrfHeaders(csrf, Object.assign({ "Content-Type": "application/x-www-form-urlencoded" }, o.headers));
    return fetch(url, { method: "POST", headers: headers, body: body.toString(), signal: o.signal }).then(function (resp) {
      return resp.text().then(function (txt) {
        var data = null;
        try { data = JSON.parse(txt); } catch (_) {}
        var error = resp.ok ? null : extractHttpError(resp.status, data, txt);
        return { ok: resp.ok, status: resp.status, data: data, text: txt, error: error, headers: resp.headers };
      });
    });
  }

  function createLogAppender(preEl, opts) {
    var o = opts || {};
    var stickToBottom = !!o.stickToBottom;
    var clearOnFirst = !!o.clearOnFirst;
    var cleared = false;
    var pending = [];
    var rafId = 0;

    function flushNow() {
      if (rafId) {
        cancelAnimationFrame(rafId);
        rafId = 0;
      }
      if (!pending.length || !preEl) return;
      var atBottom = !stickToBottom || (preEl.scrollHeight - preEl.scrollTop - preEl.clientHeight) < 36;
      if (clearOnFirst && !cleared) {
        preEl.textContent = "";
        cleared = true;
      }
      var chunk = pending.join("\n") + "\n";
      pending.length = 0;
      preEl.appendChild(document.createTextNode(chunk));
      if (atBottom) preEl.scrollTop = preEl.scrollHeight;
    }

    function push(line) {
      pending.push(line == null ? "" : String(line));
      if (!rafId) {
        rafId = requestAnimationFrame(flushNow);
      }
    }

    function cancel() {
      if (rafId) {
        cancelAnimationFrame(rafId);
        rafId = 0;
      }
      pending.length = 0;
    }

    return { push: push, flushNow: flushNow, cancel: cancel };
  }

  function isTypingInput(el) {
    if (!el) return false;
    var tag = el.tagName ? el.tagName.toUpperCase() : "";
    return tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT" || !!el.isContentEditable;
  }

  function ackVersion() {
    if (typeof window.Autocrank.ackWorkspaceVersion === "function") {
      window.Autocrank.ackWorkspaceVersion();
    }
  }

  function substituteArgBullets(tex) {
    return String(tex || "").replace(/(\\[#\\]|##)|#[1-9]/g, function (m, keep) {
      return keep || "{\\bullet}";
    });
  }

  function fallbackCopyText(text) {
    return new Promise(function (resolve, reject) {
      var ta = document.createElement("textarea");
      ta.value = String(text == null ? "" : text);
      ta.setAttribute("readonly", "");
      ta.style.position = "fixed";
      ta.style.opacity = "0";
      document.body.appendChild(ta);
      ta.select();
      var ok = false;
      try { ok = document.execCommand("copy"); } catch (_) {}
      document.body.removeChild(ta);
      if (ok) resolve();
      else reject(new Error("copy failed"));
    });
  }

  function copyText(text) {
    var str = String(text == null ? "" : text);
    if (navigator.clipboard && typeof navigator.clipboard.writeText === "function") {
      return navigator.clipboard.writeText(str).catch(function () {
        return fallbackCopyText(str);
      });
    }
    return fallbackCopyText(str);
  }

  function bindDialog(dlg, opts) {
    if (!dlg || dlg.dataset.acDialogBound === "1") return;
    dlg.dataset.acDialogBound = "1";
    var o = opts || {};
    var backdropDown = false;
    dlg.addEventListener("pointerdown", function (ev) {
      backdropDown = ev.target === dlg;
    });
    dlg.addEventListener("click", function (ev) {
      if (!backdropDown || ev.target !== dlg) {
        backdropDown = false;
        return;
      }
      backdropDown = false;
      if (typeof o.onBackdropClose === "function") {
        o.onBackdropClose(ev);
      } else if (dlg.open) {
        dlg.close();
      }
    });
    if (typeof o.onClose === "function") {
      dlg.addEventListener("close", o.onClose);
    }
  }

  function createLruCache(maxEntries) {
    var cap = typeof maxEntries === "number" && maxEntries > 0 ? maxEntries : 32;
    var map = new Map();
    return {
      has: function (key) { return map.has(key); },
      get: function (key) {
        if (!map.has(key)) return undefined;
        var val = map.get(key);
        map.delete(key);
        map.set(key, val);
        return val;
      },
      set: function (key, val) {
        if (map.has(key)) map.delete(key);
        else if (map.size >= cap) {
          var oldest = map.keys().next().value;
          if (oldest !== undefined) map.delete(oldest);
        }
        map.set(key, val);
      },
      delete: function (key) { return map.delete(key); },
      clear: function () { map.clear(); }
    };
  }

  function bindDragHandle(target, opts) {
    if (!target || !opts) return;
    var activeHandle = null;
    var activePointerId = null;
    var dragClass = opts.draggingClass || "is-dragging";
    var sel = opts.selector || null;

    function resolveHandle(ev) {
      if (!sel) return target;
      return ev.target && ev.target.closest ? ev.target.closest(sel) : null;
    }

    target.addEventListener("pointerdown", function (ev) {
      if (ev.button !== 0) return;
      var handle = resolveHandle(ev);
      if (!handle) return;
      if (typeof opts.canStart === "function" && !opts.canStart(ev, handle)) return;
      activeHandle = handle;
      activePointerId = ev.pointerId != null ? ev.pointerId : null;
      handle.classList.add(dragClass);
      try { if (handle.setPointerCapture) handle.setPointerCapture(ev.pointerId); } catch (_) {}
      ev.preventDefault();
      if (typeof opts.onStart === "function") opts.onStart(ev, handle);
    });
    window.addEventListener("pointermove", function (ev) {
      if (!activeHandle) return;
      if (activePointerId !== null && ev.pointerId != null && ev.pointerId !== activePointerId) return;
      if (ev.isTrusted && ev.pointerType === "mouse" && ev.buttons === 0) { finish(ev); return; }
      if (typeof opts.onMove === "function") opts.onMove(ev, activeHandle);
    });
    function finish(ev) {
      if (!activeHandle) return;
      if (ev && activePointerId !== null && ev.pointerId != null && ev.pointerId !== activePointerId) return;
      var handle = activeHandle;
      activeHandle = null;
      activePointerId = null;
      handle.classList.remove(dragClass);
      try { if (handle.releasePointerCapture && ev && ev.pointerId != null) handle.releasePointerCapture(ev.pointerId); } catch (_) {}
      if (typeof opts.onEnd === "function") opts.onEnd(ev, handle);
    }
    window.addEventListener("pointerup", finish);
    window.addEventListener("pointercancel", finish);
    target.addEventListener("lostpointercapture", function (ev) {
      if (!activeHandle || ev.target !== activeHandle) return;
      if (ev.pointerType === "mouse" && (ev.buttons & 1)) return;
      finish(ev);
    });
    window.addEventListener("blur", function () { finish(null); });
    if (typeof opts.onReset === "function") {
      target.addEventListener("dblclick", function (ev) {
        var handle = resolveHandle(ev);
        if (!handle) return;
        if (typeof opts.canReset === "function" && !opts.canReset(ev, handle)) return;
        opts.onReset(ev, handle);
      });
    }
  }

  function streamJob(preEl, opts) {
    var cfg = opts || {};
    var url = cfg.streamUrl || (preEl && preEl.getAttribute("data-job-stream-url")) || "";
    if (!url || typeof EventSource !== "function") return null;
    var appender = preEl
      ? createLogAppender(preEl, {
          clearOnFirst: !!cfg.clearOnFirst,
          stickToBottom: cfg.stickToBottom !== false,
        })
      : null;
    var es = new EventSource(url);
    if (!cfg.localOnly) window.Autocrank.jobES = es;
    var closed = false;
    var firstMsg = true;

    function close() {
      if (closed) return;
      closed = true;
      if (appender) appender.flushNow();
      try { es.close(); } catch (_) {}
      if (!cfg.localOnly && window.Autocrank.jobES === es) window.Autocrank.jobES = null;
    }

    es.onmessage = function (ev) {
      if (closed) return;
      firstMsg = false;
      var line = ev.data == null ? "" : String(ev.data);
      if (appender) appender.push(line);
      if (typeof cfg.onLine === "function") cfg.onLine(line);
      if (line.indexOf("[done]") === 0) {
        close();
        var wasCancelled = line.indexOf("[done] cancelled") === 0;
        if (typeof cfg.onDone === "function") cfg.onDone(line, wasCancelled);
      } else if (line.indexOf("[error]") === 0) {
        close();
        if (typeof cfg.onError === "function") cfg.onError(line, false);
      }
    };
    es.onerror = function () {
      if (closed) return;
      var hadNoMsg = firstMsg;
      close();
      if (typeof cfg.onError === "function") cfg.onError("[error] stream closed", hadNoMsg);
    };

    return { es: es, close: close, appender: appender };
  }

  function diffLines(oldText, newText) {
    var a = String(oldText || "").replace(/\r\n/g, "\n").split("\n");
    var b = String(newText || "").replace(/\r\n/g, "\n").split("\n");
    var n = a.length;
    var m = b.length;
    var pre = 0;
    while (pre < n && pre < m && a[pre] === b[pre]) pre++;
    var suf = 0;
    while (suf < (n - pre) && suf < (m - pre) && a[n - 1 - suf] === b[m - 1 - suf]) suf++;
    var out = [];
    for (var p = 0; p < pre; p++) out.push({ kind: "eq", text: a[p] });
    var am = a.slice(pre, n - suf);
    var bm = b.slice(pre, m - suf);
    var an = am.length;
    var bn = bm.length;
    if (an === 0) {
      for (var j0 = 0; j0 < bn; j0++) out.push({ kind: "add", text: bm[j0] });
    } else if (bn === 0) {
      for (var i0 = 0; i0 < an; i0++) out.push({ kind: "del", text: am[i0] });
    } else if (an * bn > 400000) {
      for (var ix = 0; ix < an; ix++) out.push({ kind: "del", text: am[ix] });
      for (var jx = 0; jx < bn; jx++) out.push({ kind: "add", text: bm[jx] });
    } else {
      var w = bn + 1;
      var dp = new Int32Array((an + 1) * w);
      for (var i = an - 1; i >= 0; i--) {
        var row = i * w;
        var nextRow = (i + 1) * w;
        for (var j = bn - 1; j >= 0; j--) {
          if (am[i] === bm[j]) {
            dp[row + j] = dp[nextRow + j + 1] + 1;
          } else {
            var d1 = dp[nextRow + j];
            var d2 = dp[row + j + 1];
            dp[row + j] = d1 >= d2 ? d1 : d2;
          }
        }
      }
      var ci = 0;
      var cj = 0;
      while (ci < an && cj < bn) {
        if (am[ci] === bm[cj]) {
          out.push({ kind: "eq", text: am[ci] });
          ci++;
          cj++;
        } else if (dp[(ci + 1) * w + cj] >= dp[ci * w + cj + 1]) {
          out.push({ kind: "del", text: am[ci] });
          ci++;
        } else {
          out.push({ kind: "add", text: bm[cj] });
          cj++;
        }
      }
      while (ci < an) out.push({ kind: "del", text: am[ci++] });
      while (cj < bn) out.push({ kind: "add", text: bm[cj++] });
    }
    for (var s = n - suf; s < n; s++) out.push({ kind: "eq", text: a[s] });
    return out;
  }

  function bindPanZoom(opts) {
    var vp = opts.vp;
    var stage = opts.stage;
    var minScale = opts.minScale != null ? opts.minScale : 0.1;
    var maxScale = opts.maxScale != null ? opts.maxScale : 2.2;
    var dragging = false, startX = 0, startY = 0, origTx = 0, origTy = 0, moved = false, resetTimer = 0;

    function apply() {
      var st = opts.getState();
      stage.style.transform =
        "translate(" + st.tx.toFixed(1) + "px," + st.ty.toFixed(1) + "px) scale(" + st.scale.toFixed(4) + ")";
      var pct = typeof opts.getZoomPctEl === "function" ? opts.getZoomPctEl() : opts.zoomPctEl;
      if (pct) pct.textContent = Math.round(st.scale * 100) + "%";
    }

    function zoomAt(factor, cx, cy) {
      var st = opts.getState();
      var next = Math.min(maxScale, Math.max(minScale, st.scale * factor));
      var ratio = next / st.scale;
      opts.setState({
        tx: cx - (cx - st.tx) * ratio,
        ty: cy - (cy - st.ty) * ratio,
        scale: next
      });
      apply();
    }

    vp.addEventListener("mousedown", function (ev) {
      if (resetTimer) {
        clearTimeout(resetTimer);
        resetTimer = 0;
      }
      moved = false;
      if (ev.button !== 0) return;
      if (opts.isPanIgnored && opts.isPanIgnored(ev)) return;
      var st = opts.getState();
      dragging = true;
      startX = ev.clientX;
      startY = ev.clientY;
      origTx = st.tx;
      origTy = st.ty;
      if (opts.panClass) vp.classList.add(opts.panClass);
    });
    function endDrag() {
      if (!dragging) return;
      dragging = false;
      if (opts.panClass) vp.classList.remove(opts.panClass);
      if (moved) {
        resetTimer = setTimeout(function () {
          moved = false;
          resetTimer = 0;
        }, 0);
      }
    }
    window.addEventListener("mousemove", function (ev) {
      if (!dragging) return;
      if (ev.isTrusted && ev.buttons === 0) { endDrag(); return; }
      var dx = ev.clientX - startX;
      var dy = ev.clientY - startY;
      if (Math.abs(dx) > 3 || Math.abs(dy) > 3) moved = true;
      var st = opts.getState();
      opts.setState({ tx: origTx + dx, ty: origTy + dy, scale: st.scale });
      apply();
    });
    window.addEventListener("mouseup", endDrag);
    window.addEventListener("blur", endDrag);
    window.addEventListener("contextmenu", endDrag);
    window.addEventListener("pointercancel", endDrag);
    vp.addEventListener(
      "wheel",
      function (ev) {
        if (opts.isWheelIgnored && opts.isWheelIgnored(ev)) return;
        if (opts.isWheelScrollBox && opts.isWheelScrollBox(ev)) return;
        ev.preventDefault();
        if (ev.ctrlKey || ev.metaKey) {
          if (!ev.deltaY) return;
          var r = vp.getBoundingClientRect();
          var factor = ev.deltaMode !== 0
            ? (ev.deltaY < 0 ? 1.12 : 0.89)
            : Math.exp(-Math.max(-60, Math.min(60, ev.deltaY)) * 0.01);
          zoomAt(factor, ev.clientX - r.left, ev.clientY - r.top);
        } else {
          var mult = ev.deltaMode === 1 ? 28 : (ev.deltaMode === 2 ? 240 : 1);
          var st = opts.getState();
          opts.setState({ tx: st.tx - ev.deltaX * mult, ty: st.ty - ev.deltaY * mult, scale: st.scale });
          apply();
        }
      },
      { passive: false }
    );

    return {
      apply: apply,
      zoomAt: zoomAt,
      wasDragged: function () { return moved; }
    };
  }

  window.Autocrank.dom = {
    esc: esc,
    byId: byId,
    el: el,
    isTypingInput: isTypingInput,
    ackVersion: ackVersion,
    substituteArgBullets: substituteArgBullets,
    copyText: copyText,
    bindDialog: bindDialog,
    bindDragHandle: bindDragHandle,
    bindPanZoom: bindPanZoom,
    createLruCache: createLruCache,
    diffLines: diffLines,
    csrf: csrf,
    csrfHeaders: csrfHeaders,
    extractHttpError: extractHttpError,
    parseJsonResponse: parseJsonResponse,
    getJson: getJson,
    postJson: postJson,
    postForm: postForm,
    createLogAppender: createLogAppender,
    streamJob: streamJob,
  };

  window.Autocrank.renderMathLazy = function (scroller, blocks, opts) {
    if (typeof window.renderMathInElement !== "function") return;
    var list = blocks ? Array.prototype.slice.call(blocks) : [];
    if (scroller && scroller.__acMathObs) {
      try { scroller.__acMathObs.disconnect(); } catch (_) {}
      scroller.__acMathObs = null;
    }
    if (!list.length) return;
    var o = opts || {};
    var onTypeset = typeof o.onTypeset === "function" ? o.onTypeset : null;
    var eagerMargin = typeof o.eagerMargin === "number" ? o.eagerMargin : 450;
    var rootMargin = typeof o.rootMargin === "string" ? o.rootMargin : "450px 0px";
    var eager = [];
    var pending = [];

    function typesetOne(el) {
      if (!el || el.dataset.acMathDone === "1") return;
      el.dataset.acMathDone = "1";
      window.Autocrank.renderMath(el);
      if (onTypeset) onTypeset(el);
    }

    if (o.atTop) {
      // Zero forced synchronous layout on initial paint: typeset top N math blocks directly,
      // and let IntersectionObserver handle everything else after first layout.
      var eagerCap = typeof o.eagerCount === "number" ? o.eagerCount : 12;
      for (var i = 0; i < list.length; i++) {
        var blk = list[i];
        if (!blk || blk.dataset.acMathDone === "1") continue;
        var bt = blk.textContent || "";
        if (bt.indexOf("$") === -1 && bt.indexOf("\\") === -1) {
          blk.dataset.acMathDone = "1";
          continue;
        }
        if (eager.length < eagerCap) eager.push(blk);
        else pending.push(blk);
      }
    } else {
      var winH = window.innerHeight || 1080;
      var scRect = (scroller && scroller.clientHeight > 0) ? scroller.getBoundingClientRect() : null;
      var eagerTop = scRect ? Math.max(scRect.top, 0) - 250 : -250;
      var eagerBottom = (scRect ? Math.min(scRect.bottom, winH) : winH) + eagerMargin;
      var pastViewport = false;
      var fallbackCap = scRect ? list.length : (typeof o.eagerCount === "number" ? o.eagerCount : 12);

      // Batch all geometry reads before any KaTeX DOM writes to avoid interleaved layout thrashing.
      for (var j = 0; j < list.length; j++) {
        var blk2 = list[j];
        if (!blk2 || blk2.dataset.acMathDone === "1") continue;
        var bt2 = blk2.textContent || "";
        if (bt2.indexOf("$") === -1 && bt2.indexOf("\\") === -1) {
          blk2.dataset.acMathDone = "1";
          continue;
        }
        if (!pastViewport && scRect) {
          var br = blk2.getBoundingClientRect();
          if (br.height > 0 && br.bottom >= eagerTop && br.top <= eagerBottom) {
            eager.push(blk2);
            continue;
          }
          if (br.height > 0 && br.top > eagerBottom) pastViewport = true;
        } else if (!scRect && eager.length < fallbackCap) {
          eager.push(blk2);
          continue;
        }
        pending.push(blk2);
      }
    }

    for (var e = 0; e < eager.length; e++) typesetOne(eager[e]);

    if (!pending.length) return;
    if (typeof IntersectionObserver !== "function") {
      pending.forEach(typesetOne);
      return;
    }
    var obsRoot = o.atTop
      ? (scroller || null)
      : ((scroller && scroller.clientHeight > 0 && scroller.scrollHeight > scroller.clientHeight + 2) ? scroller : null);
    var obs = new IntersectionObserver(function (entries) {
      for (var n = 0; n < entries.length; n++) {
        if (!entries[n].isIntersecting) continue;
        var t = entries[n].target;
        obs.unobserve(t);
        typesetOne(t);
      }
    }, { root: obsRoot, rootMargin: rootMargin });
    for (var k = 0; k < pending.length; k++) obs.observe(pending[k]);
    if (scroller) scroller.__acMathObs = obs;
  };
})();
