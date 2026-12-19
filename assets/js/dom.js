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
    return window.AUTOCRANK_CSRF || "";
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
    Object.keys(params || {}).forEach(function (k) {
      if (params[k] !== undefined && params[k] !== null) body.set(k, String(params[k]));
    });
    var csrf = o.csrf != null ? o.csrf : (params && params.csrf != null ? params.csrf : undefined);
    var headers = csrfHeaders(csrf, Object.assign({ "Content-Type": "application/x-www-form-urlencoded" }, o.headers));
    return fetch(url, { method: "POST", headers: headers, body: body.toString(), signal: o.signal }).then(function (resp) {
      return resp.text().then(function (txt) {
        var data = null;
        try { data = JSON.parse(txt); } catch (_) {}
        var error = resp.ok ? null : extractHttpError(resp.status, data, txt);
        return { ok: resp.ok, status: resp.status, data: data, text: txt, error: error };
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

  window.autocrankDom = {
    esc: esc,
    byId: byId,
    el: el,
    csrf: csrf,
    csrfHeaders: csrfHeaders,
    extractHttpError: extractHttpError,
    parseJsonResponse: parseJsonResponse,
    getJson: getJson,
    postJson: postJson,
    postForm: postForm,
    createLogAppender: createLogAppender,
  };
})();
