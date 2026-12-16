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

  function csrfHeaders(csrf, extra) {
    var hdrs = Object.assign({}, extra || {});
    hdrs["X-Autocrank-Csrf"] = csrf != null ? csrf : (window.AUTOCRANK_CSRF || "");
    return hdrs;
  }

  function parseJsonResponse(r) {
    return r.text().then(function (txt) {
      try {
        return { ok: r.ok, status: r.status, body: txt ? JSON.parse(txt) : null };
      } catch (_) {
        var msg = (txt || "").trim();
        if (r.status === 403 && /csrf/i.test(msg)) {
          msg = "Session expired after server restart. Reload the page and try again.";
        }
        return { ok: r.ok, status: r.status, body: { error: msg || ("HTTP " + r.status) } };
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
        return { ok: resp.ok, status: resp.status, data: data, text: txt };
      });
    });
  }

  window.autocrankDom = {
    esc: esc,
    byId: byId,
    el: el,
    csrfHeaders: csrfHeaders,
    parseJsonResponse: parseJsonResponse,
    getJson: getJson,
    postJson: postJson,
    postForm: postForm,
  };
})();
