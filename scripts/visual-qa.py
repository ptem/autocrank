#!/usr/bin/env python3
"""Zero-Node, stdlib-only Chrome DevTools Protocol (CDP) visual & geometry QA for autocrank.

Run inside `nix develop .#qa`:
    python3 ./scripts/visual-qa.py [--fast] [--views graph,library] [--themes dark] [--viewports 1728x1080]

Viewport presets (realistic browser inner dimensions):
    laptop / 1728x1080      16:10 1920x1200 in browser (primary / --fast default)
    1440p  / 2560x1320      16:9 2560x1440 in browser (included in full default run)
    1440p-2/3 / 1707x1320   2/3-width 1440p in browser (opt-in via --include-narrow or --viewports)
    half   / 1280x1320      half-width 1440p in browser (opt-in)

When `--url` is omitted, seeds a fresh fixture workspace via `scripts/seed-demo.sh`
and spawns `autocrank serve --host 127.0.0.1 --port 0` automatically.
"""

from __future__ import annotations

import argparse
import base64
import hashlib
import json
import os
import re
import shutil
import socket
import struct
import subprocess
import sys
import tempfile
import time
import urllib.parse
import urllib.request
from pathlib import Path
from typing import Any


class SimpleCDPClient:
    """Minimal RFC 6455 WebSocket client over stdlib socket for local Chromium CDP."""

    def __init__(self, ws_url: str, timeout: float = 15.0) -> None:
        parsed = urllib.parse.urlparse(ws_url)
        host = parsed.hostname or "127.0.0.1"
        port = parsed.port or 80
        path = parsed.path or "/"
        if parsed.query:
            path = f"{path}?{parsed.query}"

        self.sock = socket.create_connection((host, port), timeout=timeout)
        self.sock.settimeout(timeout)
        key = base64.b64encode(os.urandom(16)).decode("ascii")
        req = (
            f"GET {path} HTTP/1.1\r\n"
            f"Host: {host}:{port}\r\n"
            f"Upgrade: websocket\r\n"
            f"Connection: Upgrade\r\n"
            f"Sec-WebSocket-Key: {key}\r\n"
            f"Sec-WebSocket-Version: 13\r\n\r\n"
        )
        self.sock.sendall(req.encode("ascii"))

        buf = b""
        while b"\r\n\r\n" not in buf:
            chunk = self.sock.recv(4096)
            if not chunk:
                raise RuntimeError("EOF during WebSocket handshake")
            buf += chunk
        header_bytes, self._extra = buf.split(b"\r\n\r\n", 1)
        if b"101" not in header_bytes.splitlines()[0]:
            raise RuntimeError(f"WebSocket handshake failed: {header_bytes!r}")
        expected = base64.b64encode(
            hashlib.sha1((key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()).digest()
        ).decode("ascii")
        if expected.encode("ascii") not in header_bytes:
            raise RuntimeError("WebSocket accept key mismatch")

        self._next_id = 1
        self.events: list[dict[str, Any]] = []
        self.req_urls: dict[str, str] = {}

    def _record_event(self, msg: dict[str, Any]) -> None:
        if msg.get("method") == "Network.requestWillBeSent":
            params = msg.get("params", {})
            req_id = params.get("requestId")
            url = params.get("request", {}).get("url", "")
            if req_id and url:
                self.req_urls[req_id] = url
        self.events.append(msg)

    def clear_events(self) -> None:
        self.events.clear()
        self.req_urls.clear()

    def _recv_exact(self, n: int) -> bytes:
        out = bytearray()
        if self._extra:
            take = min(n, len(self._extra))
            out.extend(self._extra[:take])
            self._extra = self._extra[take:]
        while len(out) < n:
            chunk = self.sock.recv(n - len(out))
            if not chunk:
                raise RuntimeError("EOF reading WebSocket frame")
            out.extend(chunk)
        return bytes(out)

    def _send_text(self, text: str) -> None:
        payload = text.encode("utf-8")
        mask_key = os.urandom(4)
        header = bytearray([0x81])  # FIN + text frame
        length = len(payload)
        if length < 126:
            header.append(0x80 | length)
        elif length < 65536:
            header.append(0x80 | 126)
            header.extend(struct.pack("!H", length))
        else:
            header.append(0x80 | 127)
            header.extend(struct.pack("!Q", length))
        header.extend(mask_key)
        masked = bytes(b ^ mask_key[i % 4] for i, b in enumerate(payload))
        self.sock.sendall(bytes(header) + masked)

    def _recv_message(self) -> str:
        fragments = bytearray()
        while True:
            b1, b2 = self._recv_exact(2)
            fin = (b1 & 0x80) != 0
            opcode = b1 & 0x0F
            masked = (b2 & 0x80) != 0
            length = b2 & 0x7F
            if length == 126:
                length = struct.unpack("!H", self._recv_exact(2))[0]
            elif length == 127:
                length = struct.unpack("!Q", self._recv_exact(8))[0]
            mask_key = self._recv_exact(4) if masked else b""
            data = self._recv_exact(length)
            if masked:
                data = bytes(b ^ mask_key[i % 4] for i, b in enumerate(data))
            if opcode == 0x8:  # close
                raise RuntimeError("WebSocket closed by Chromium")
            if opcode == 0x9:  # ping -> pong
                self.sock.sendall(bytes([0x8A, 0x80]) + os.urandom(4))
                continue
            if opcode == 0xA:  # pong
                continue
            fragments.extend(data)
            if fin:
                return fragments.decode("utf-8")

    def call(self, method: str, params: dict[str, Any] | None = None) -> dict[str, Any]:
        msg_id = self._next_id
        self._next_id += 1
        self._send_text(json.dumps({"id": msg_id, "method": method, "params": params or {}}))
        while True:
            raw = self._recv_message()
            msg = json.loads(raw)
            if msg.get("id") == msg_id:
                if "error" in msg:
                    raise RuntimeError(f"CDP {method} error: {msg['error']}")
                return msg.get("result", {})
            self._record_event(msg)

    def drain_events(self, wait_s: float = 0.02) -> list[dict[str, Any]]:
        end = time.monotonic() + wait_s
        orig_timeout = self.sock.gettimeout()
        while True:
            rem = end - time.monotonic()
            if rem <= 0:
                break
            self.sock.settimeout(min(rem, 0.02))
            try:
                raw = self._recv_message()
                self._record_event(json.loads(raw))
            except socket.timeout:
                break
        self.sock.settimeout(orig_timeout)
        ev = list(self.events)
        self.events.clear()
        return ev

    def wait_for_event(self, method_name: str, timeout: float = 5.0) -> bool:
        for ev in self.events:
            if ev.get("method") == method_name:
                return True
        end = time.monotonic() + timeout
        orig_timeout = self.sock.gettimeout()
        found = False
        try:
            while time.monotonic() < end:
                rem = end - time.monotonic()
                self.sock.settimeout(min(rem, 0.05))
                try:
                    raw = self._recv_message()
                    msg = json.loads(raw)
                    self._record_event(msg)
                    if msg.get("method") == method_name:
                        found = True
                        break
                except socket.timeout:
                    continue
        finally:
            self.sock.settimeout(orig_timeout)
        return found

    def close(self) -> None:
        try:
            self.sock.close()
        except OSError:
            pass


GEOMETRY_JS = r"""
(() => {
  const vw = window.innerWidth;
  const vh = window.innerHeight;
  const sw = document.documentElement.scrollWidth;
  const sh = document.documentElement.scrollHeight;
  const overflows = [];
  const containers = document.querySelectorAll('.pop-menu, .left-rail, .right-rail');
  for (const c of containers) {
    const cr = c.getBoundingClientRect();
    if (cr.width <= 0 || cr.height <= 0) continue;
    for (const el of c.querySelectorAll('select, input, button, .rail-filters a')) {
      const r = el.getBoundingClientRect();
      if (r.width <= 0 || r.height <= 0) continue;
      if (r.right > cr.right + 1.5 || r.left < cr.left - 1.5) {
        overflows.push({
          container: c.className,
          tag: el.tagName.toLowerCase(),
          name: el.getAttribute('name') || el.textContent.trim().slice(0, 24),
          elRight: Math.round(r.right),
          containerRight: Math.round(cr.right)
        });
      }
    }
  }
  const katexErrors = Array.from(document.querySelectorAll('.katex-error')).map(e => e.textContent.trim());
  const nav = document.querySelector('nav.nav');
  const navOverflow = nav ? (nav.scrollWidth > nav.clientWidth + 1) : false;
  const center = document.querySelector('.center-pane');
  const centerWidth = center ? Math.round(center.getBoundingClientRect().width) : null;
  let inspWrapped = false;
  const inspDetail = document.querySelector('#cb-insp-detail:not([hidden])');
  if (inspDetail && vw > 820) {
    const main = inspDetail.querySelector('.cb-insp-main');
    const acts = inspDetail.querySelector('.cb-insp-actions');
    if (main && acts) {
      const mr = main.getBoundingClientRect();
      const ar = acts.getBoundingClientRect();
      if (ar.top >= mr.bottom - 1 || ar.right > vw + 1.5) inspWrapped = true;
    }
  }
  // Check 0px sibling control height drift across primary bars
  const heightDrifts = [];
  const barSelectors = [
    '.cb-toolbar-right',
    '.cb-insp-actions',
    '.cb-canvas-hud',
    '.stats-actions',
    '.cb-modal-row-actions',
    '.rr-actions-row',
    '.ex-toolbar'
  ];
  for (const sel of barSelectors) {
    for (const bar of document.querySelectorAll(sel)) {
      const br = bar.getBoundingClientRect();
      if (br.width <= 0 || br.height <= 0) continue;
      const hs = [];
      for (const el of bar.querySelectorAll(':scope > button, :scope > .btn, :scope > select, :scope > input:not([type="checkbox"]):not([type="radio"]):not([type="color"]):not([type="hidden"]), :scope > .cb-hud-zoom')) {
        if (el.classList.contains('cb-modal-close') || el.classList.contains('btn-unlink') || el.classList.contains('rr-link-btn')) continue;
        const r = el.getBoundingClientRect();
        if (r.width <= 0 || r.height <= 0) continue;
        hs.push(Math.round(r.height * 10) / 10);
      }
      if (hs.length >= 2) {
        const diff = Math.max(...hs) - Math.min(...hs);
        if (diff > 1.2) heightDrifts.push({ bar: sel, heights: hs });
      }
    }
  }
  // Check side-card height uniformity (86px Workbench, 80px Library source, 66px Library excerpt)
  const cardDrifts = [];
  for (const [sel, expected] of [['.scard.ws-card', 86], ['.lib-src-card', 80], ['.lib-ex-card', 66]]) {
    const els = Array.from(document.querySelectorAll(sel)).filter(el => {
      const r = el.getBoundingClientRect();
      return r.width > 0 && r.height > 0;
    });
    const bad = els.map(el => Math.round(el.getBoundingClientRect().height * 10) / 10).filter(h => Math.abs(h - expected) > 1.5);
    if (bad.length > 0) cardDrifts.push({ sel, expected, actual: bad.slice(0, 5) });
  }
  // Check zero wrapping in 3-slot headers & footers
  let slotWraps = 0;
  for (const sl of document.querySelectorAll('.slot-top, .slot-foot')) {
    const r = sl.getBoundingClientRect();
    if (r.width <= 0 || r.height <= 0) continue;
    if (r.height > 24 || sl.scrollHeight > sl.clientHeight + 3) slotWraps++;
  }
  return {
    vw,
    vh,
    sw,
    sh,
    pageOverflow: sw > vw + 1,
    verticalOverflow: vw > 820 && sh > vh + 1,
    navOverflow,
    inspWrapped,
    centerWidth,
    containerOverflows: overflows,
    heightDrifts,
    cardDrifts,
    slotWraps,
    katexErrors
  };
})()
"""


def find_chromium() -> str:
    for name in ("chromium", "chromium-browser", "google-chrome", "google-chrome-stable"):
        path = shutil.which(name)
        if path:
            return path
    raise SystemExit(
        "No Chromium binary in PATH. Run inside `nix develop .#qa` (e.g. `nix develop .#qa -c python3 ./scripts/visual-qa.py`)."
    )


def wait_cdp_target(debug_port: int, timeout: float = 15.0) -> str:
    deadline = time.monotonic() + timeout
    url = f"http://127.0.0.1:{debug_port}/json/list"
    while time.monotonic() < deadline:
        try:
            with urllib.request.urlopen(url, timeout=1.0) as resp:
                pages = json.loads(resp.read().decode("utf-8"))
                for p in pages:
                    if p.get("type") == "page" and p.get("webSocketDebuggerUrl"):
                        return p["webSocketDebuggerUrl"]
        except Exception:
            time.sleep(0.1)
    raise RuntimeError(f"Chromium CDP endpoint did not become ready on port {debug_port}")


def find_free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def ensure_binary_fresh(repo_root: Path, bin_path: Path) -> None:
    """Rebuild target/debug/autocrank only if missing or older than Cargo/src/assets."""
    needs_build = not (bin_path.exists() and os.access(bin_path, os.X_OK))
    if not needs_build:
        bin_mtime = bin_path.stat().st_mtime
        watch_files = [repo_root / "Cargo.toml", repo_root / "Cargo.lock"]
        for d in (repo_root / "src", repo_root / "assets"):
            if d.is_dir():
                watch_files.append(d)
                watch_files.extend(d.rglob("*"))
        if any(p.exists() and p.stat().st_mtime > bin_mtime for p in watch_files):
            needs_build = True
    if needs_build:
        print("Building target/debug/autocrank (stale or missing)...")
        subprocess.run(
            ["cargo", "build", "--offline", "--bin", "autocrank"],
            cwd=str(repo_root),
            check=True,
        )


VIEWPORT_PRESETS: dict[str, tuple[str, int, int]] = {
    "laptop": ("1728x1080", 1728, 1080),
    "primary": ("1728x1080", 1728, 1080),
    "1728x1080": ("1728x1080", 1728, 1080),
    "1440p": ("2560x1320", 2560, 1320),
    "qhd": ("2560x1320", 2560, 1320),
    "2560x1320": ("2560x1320", 2560, 1320),
    "1440p-2/3": ("1707x1320", 1707, 1320),
    "twothirds": ("1707x1320", 1707, 1320),
    "narrow": ("1707x1320", 1707, 1320),
    "1707x1320": ("1707x1320", 1707, 1320),
    "half": ("1280x1320", 1280, 1320),
    "1280x1320": ("1280x1320", 1280, 1320),
}


def parse_viewports(raw: str | None, fast: bool, include_narrow: bool) -> list[tuple[str, int, int]]:
    if raw:
        out: list[tuple[str, int, int]] = []
        seen: set[str] = set()
        for tok in raw.split(","):
            key = tok.strip().lower()
            if not key:
                continue
            if key in VIEWPORT_PRESETS:
                vp = VIEWPORT_PRESETS[key]
            elif "x" in key:
                parts = key.split("x", 1)
                try:
                    w, h = int(parts[0]), int(parts[1])
                except ValueError as exc:
                    raise SystemExit(f"Invalid viewport `{tok}` (expected preset or WxH)") from exc
                vp = (f"{w}x{h}", w, h)
            else:
                valid = ", ".join(sorted({"laptop", "1440p", "1440p-2/3", "half"}))
                raise SystemExit(f"Unknown viewport `{tok}` (expected {valid}, or WxH)")
            if vp[0] not in seen:
                seen.add(vp[0])
                out.append(vp)
        if not out:
            raise SystemExit("No viewports specified")
        return out
    if fast:
        vps = [VIEWPORT_PRESETS["laptop"]]
    else:
        vps = [VIEWPORT_PRESETS["laptop"], VIEWPORT_PRESETS["1440p"]]
    if include_narrow:
        vps.append(VIEWPORT_PRESETS["1440p-2/3"])
    return vps


class JSEvalError(RuntimeError):
    """Raised when CDP Runtime.evaluate returns exceptionDetails."""


def format_exception_details(details: dict[str, Any]) -> str:
    text = details.get("text") or "JS exception"
    exc_desc = details.get("exception", {}).get("description")
    if exc_desc:
        first_line = str(exc_desc).splitlines()[0]
        if first_line and first_line not in text:
            return f"{text}: {first_line}"
    return str(text)


def eval_js(
    cdp: SimpleCDPClient,
    expression: str,
    *,
    return_by_value: bool = True,
    await_promise: bool = False,
) -> Any:
    res = cdp.call(
        "Runtime.evaluate",
        {
            "expression": expression,
            "returnByValue": return_by_value,
            "awaitPromise": await_promise,
        },
    )
    if "exceptionDetails" in res:
        raise JSEvalError(format_exception_details(res["exceptionDetails"]))
    return res.get("result", {}).get("value")


def drain_cdp_errors(
    cdp: SimpleCDPClient,
    base_url: str,
    wait_s: float = 0.02,
) -> tuple[list[str], list[str]]:
    events = cdp.drain_events(wait_s)
    net_errors: list[str] = []
    js_errors: list[str] = []
    for ev in events:
        method = ev.get("method")
        params = ev.get("params", {})
        if method == "Network.responseReceived":
            resp = params.get("response", {})
            st = resp.get("status", 0)
            u = resp.get("url", "")
            if st >= 400 and u.startswith(base_url):
                net_errors.append(f"HTTP {st} {u}")
        elif method == "Network.loadingFailed":
            if params.get("canceled") is True:
                continue
            req_id = params.get("requestId", "")
            u = cdp.req_urls.get(req_id, "")
            if u.startswith(base_url):
                err_txt = params.get("errorText") or "loadingFailed"
                net_errors.append(f"Network {err_txt} {u}")
        elif method == "Runtime.exceptionThrown":
            js_errors.append(format_exception_details(params.get("exceptionDetails", {})))
    return net_errors, js_errors


def wait_raf_settled(cdp: SimpleCDPClient, frames: int = 2) -> None:
    eval_js(
        cdp,
        (
            f"new Promise(resolve => {{"
            f"  let left = {frames};"
            f"  const step = () => (--left <= 0 ? resolve(true) : requestAnimationFrame(step));"
            f"  requestAnimationFrame(step);"
            f"}})"
        ),
        return_by_value=True,
        await_promise=True,
    )


def navigate_and_wait(cdp: SimpleCDPClient, url: str, timeout: float = 5.0) -> bool:
    cdp.clear_events()
    cdp.call("Page.navigate", {"url": url})
    loaded = cdp.wait_for_event("Page.loadEventFired", timeout=timeout)
    wait_raf_settled(cdp, frames=2)
    return loaded


def wait_until(cdp: SimpleCDPClient, js_expr: str, timeout: float = 3.0) -> bool:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        val = eval_js(cdp, f"Boolean({js_expr})", return_by_value=True)
        if val is True:
            wait_raf_settled(cdp, frames=1)
            return True
        time.sleep(0.025)
    return False


def verify_view(
    cdp: SimpleCDPClient,
    base_url: str,
    url_path: str,
    *,
    after_js: str | None = None,
    ready_js: str | None = None,
    expect_navigation: bool = False,
    load_timeout: float = 5.0,
    ready_timeout: float = 5.0,
    extra_wait_s: float = 0.0,
    drain_wait_s: float = 0.02,
) -> tuple[dict[str, Any], list[str]]:
    """Navigate to `url_path`, run optional `after_js`/`ready_js`, measure geometry, and drain errors."""
    loaded = navigate_and_wait(cdp, f"{base_url}{url_path}", timeout=load_timeout)
    ready_ok = True
    eval_errors: list[str] = []
    if after_js:
        if expect_navigation:
            # Wait for the post-action navigation load event before polling `ready_js`.
            cdp.events.clear()
        try:
            eval_js(cdp, after_js, return_by_value=False)
            if expect_navigation:
                nav_loaded = cdp.wait_for_event("Page.loadEventFired", timeout=load_timeout)
                if not nav_loaded:
                    eval_errors.append("post-action Page.loadEventFired timed out")
                wait_raf_settled(cdp, frames=2)
            if ready_js:
                ready_ok = wait_until(cdp, ready_js, timeout=ready_timeout)
            else:
                wait_raf_settled(cdp, frames=2)
        except JSEvalError as exc:
            eval_errors.append(f"after_js/ready_js {exc}")

    if extra_wait_s > 0:
        time.sleep(extra_wait_s)
        wait_raf_settled(cdp, frames=2)

    geom: dict[str, Any] = {}
    try:
        raw_geom = eval_js(cdp, GEOMETRY_JS, return_by_value=True)
        if isinstance(raw_geom, dict):
            geom = raw_geom
        else:
            eval_errors.append(f"GEOMETRY_JS returned non-dict: {raw_geom!r}")
    except JSEvalError as exc:
        eval_errors.append(f"GEOMETRY_JS {exc}")

    net_errors, js_errors = drain_cdp_errors(cdp, base_url, wait_s=drain_wait_s)

    page_fail: list[str] = []
    if not loaded:
        page_fail.append("Page.loadEventFired timed out")
    if not ready_ok:
        page_fail.append("ready condition timed out")
    page_fail.extend(eval_errors)
    if geom.get("vw") is None or geom.get("vh") is None:
        page_fail.append(f"GEOMETRY_JS missing viewport dimensions: {geom!r}")
    if geom.get("pageOverflow"):
        page_fail.append(f"page overflow scrollWidth={geom.get('sw')} > vw={geom.get('vw')}")
    if geom.get("verticalOverflow"):
        page_fail.append(f"vertical viewport leak scrollHeight={geom.get('sh')} > vh={geom.get('vh')}")
    if geom.get("navOverflow"):
        page_fail.append("topbar nav has horizontal overflow/scrollbar")
    if geom.get("inspWrapped"):
        page_fail.append("Crank Board inspector actions wrapped or clipped")
    if geom.get("centerWidth") is not None and geom["centerWidth"] < 300:
        page_fail.append(f".center-pane collapsed to {geom['centerWidth']}px")
    if geom.get("containerOverflows"):
        page_fail.append(f"container escape: {geom['containerOverflows']}")
    if geom.get("heightDrifts"):
        page_fail.append(f"control height drift: {geom['heightDrifts']}")
    if geom.get("cardDrifts"):
        page_fail.append(f"side card height drift: {geom['cardDrifts']}")
    if geom.get("slotWraps", 0) > 0:
        page_fail.append(f"slot header/footer wrapped ({geom['slotWraps']})")
    if geom.get("katexErrors"):
        page_fail.append(f"katex errors: {geom['katexErrors']}")
    if net_errors:
        page_fail.append(f"network errors: {net_errors}")
    if js_errors:
        page_fail.append(f"js errors: {js_errors}")
    return geom, page_fail


def build_isolated_env(repo_root: Path, tmp_dir: Path) -> dict[str, str]:
    """Isolate an ephemeral autocrank server from host HOME, API keys, and real agent CLIs."""
    qa_home = tmp_dir / "home"
    qa_home.mkdir(parents=True, exist_ok=True)
    qa_bin = tmp_dir / "qa-bin"
    qa_bin.mkdir(parents=True, exist_ok=True)
    for tool in (
        "git", "sh", "bash", "cat", "dirname", "basename", "readlink",
        "sleep", "env", "python3", "pdftoppm", "pdfinfo", "pdftotext",
        "lean", "lake",
    ):
        resolved = shutil.which(tool)
        if resolved and not (qa_bin / tool).exists():
            (qa_bin / tool).symlink_to(resolved)
    shim_dir = repo_root / "tests" / "fixtures" / "cli-shims"
    srv_env = os.environ.copy()
    srv_env["HOME"] = str(qa_home)
    srv_env["XDG_CONFIG_HOME"] = str(tmp_dir / "xdg-config")
    srv_env["PATH"] = f"{shim_dir}{os.pathsep}{qa_bin}"
    for k in (
        "ANTHROPIC_API_KEY", "OPENAI_API_KEY", "GEMINI_API_KEY",
        "CLAUDECODE", "CODEX_CI", "AUTOCRANK_SHIM_SCENARIO", "AUTOCRANK_SHIM_LOG",
    ):
        srv_env.pop(k, None)
    return srv_env


def start_isolated_server(
    ac_bin: str,
    ws_dir: Path,
    repo_root: Path,
    tmp_dir: Path,
) -> tuple[subprocess.Popen[str], str]:
    srv_env = build_isolated_env(repo_root, tmp_dir)
    proc = subprocess.Popen(
        [ac_bin, "--root", str(ws_dir), "serve", "--host", "127.0.0.1", "--port", "0"],
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        text=True,
        env=srv_env,
    )
    assert proc.stdout is not None
    line = proc.stdout.readline()
    m = re.search(r"http://127\.0\.0\.1:\d+", line)
    if not m:
        err = proc.stderr.read() if proc.stderr else ""
        raise RuntimeError(f"Failed to parse autocrank serve URL from: {line!r}\n{err}")
    return proc, m.group(0)


def main() -> int:
    parser = argparse.ArgumentParser(description="Headless Chromium visual & geometry QA for autocrank")
    parser.add_argument("--out-dir", default=".agents/screenshots", help="Directory for captured PNGs")
    parser.add_argument("--url", default=None, help="Existing autocrank base URL (default: seed + spawn ephemeral server)")
    parser.add_argument("--fast", action="store_true", help="Quick iteration pass: 1728x1080 dark only, skipping Balmer and interactive suites unless requested")
    parser.add_argument("--views", default=None, help="Comma-separated view names or prefixes (e.g. graph,workbench,library-excerpt)")
    parser.add_argument("--themes", default=None, help="Comma-separated themes (dark,light)")
    parser.add_argument("--viewports", default=None, help="Comma-separated presets (laptop/1728x1080, 1440p/2560x1320, 1440p-2/3/1707x1320, half/1280x1320) or WxH")
    parser.add_argument("--include-narrow", action="store_true", help="Include 2/3-width 1440p (1707x1320) viewport in the run")
    parser.add_argument("--no-balmer", action="store_true", help="Skip Balmer theme captures")
    parser.add_argument("--no-interactive", action="store_true", help="Skip interactive HUD/sash/zero-reload checks")
    parser.add_argument("--interactive", action="store_true", help="Run interactive checks even with --fast")
    parser.add_argument("--no-build", action="store_true", help="Skip auto-building target/debug/autocrank when sources are newer")
    parser.add_argument("--list-views", action="store_true", help="Print available view names and viewport presets, then exit")
    args = parser.parse_args()

    # Note: Card/dead-end/excerpt previews render `.cb-preview-math-col.prose`, whereas
    # collapsed paper-stack previews (`render_source_preview_drawer`) render `.cb-stack-prev-list`
    # without `.prose` (wait on `#cb-preview-drawer.is-open .cb-stack-prev-list` if ever tested).
    all_checks: list[tuple[str, str, str | None, str | None]] = [
        ("workbench", "/t/spectral-gap/c/mixing-time-corollary", None, None),
        ("workbench-abstain", "/t/spectral-gap/c/small-prime-constant", None, None),
        ("workbench-audited", "/t/spectral-gap/c/flattening-lemma", None, None),
        ("workbench-stale", "/t/spectral-gap/c/quasirandom-multiplicity", None, None),
        ("workbench-lean", "/t/spectral-gap/c/quasirandom-multiplicity", "document.querySelector('[data-mode-btn=\"lean\"]').click()", "document.getElementById('split-ws').getAttribute('data-view-mode') === 'lean'"),
        ("workbench-frontier", "/t/spectral-gap?filter=frontier", None, None),
        ("workbench-dead-end", "/t/spectral-gap/c/dead-naive-girth-trace", None, None),
        ("graph", "/t/spectral-gap/graph", None, None),
        ("graph-sources", "/t/spectral-gap/graph", "document.getElementById('cb-sources-btn').click(); document.getElementById('cb-zoom-fit').click()", "document.getElementById('cb-sources-btn').classList.contains('is-on')"),
        ("graph-sources-unfolded", "/t/spectral-gap/graph", "document.getElementById('cb-sources-btn').click(); document.querySelector('[data-toggle-stack]').click(); document.getElementById('cb-zoom-fit').click()", "document.querySelector('.cb-src-group-frame') !== null"),
        ("graph-dead-ends", "/t/spectral-gap/graph", "document.getElementById('cb-dead-btn').click(); document.querySelector('.cb-dead-skirt-btn').click()", "document.querySelector('.cb-dead-pop .cb-dead-row') !== null"),
        ("graph-dead-preview", "/t/spectral-gap/graph", "document.getElementById('cb-dead-btn').click(); document.querySelector('.cb-dead-skirt-btn').click(); document.querySelector('.cb-dead-pop .cb-dead-row').click()", "document.querySelector('#cb-preview-drawer.is-open .cb-preview-math-col.prose') !== null"),
        ("graph-pinned", "/t/spectral-gap/graph", "document.getElementById('cb-preview-btn').click(); document.querySelector('.cb-node[data-role=\"card\"] .cb-card-title').click()", "document.querySelector('.cb-node.is-selected') !== null && !document.getElementById('cb-preview-drawer').classList.contains('is-open')"),
        ("graph-preview-drawer", "/t/spectral-gap/graph", "document.querySelector('.cb-node[data-role=\"card\"] .cb-card-title').click()", "document.querySelector('#cb-preview-drawer.is-open .cb-preview-math-col.prose') !== null"),
        ("graph-signoff-modal", "/t/spectral-gap/graph", "document.getElementById('cb-signoff-btn').click()", "document.querySelector('#cb-signoff-modal[open] .cb-modal-row') || (document.querySelector('#cb-signoff-modal[open] .cb-modal-empty') && !(document.getElementById('cb-modal-body')?.textContent || '').includes('Loading'))"),
        ("graph-swarm-modal", "/t/spectral-gap/graph", "document.getElementById('cb-swarm-btn').click()", "document.querySelector('#cb-swarm-modal[open]') && !(document.getElementById('cb-swarm-preflight-status')?.textContent || '').includes('Checking')"),
        ("graph-all", "/graph", None, None),
        ("notes-tex", "/t/spectral-gap/notes?file=spectral-gap-draft.tex", None, None),
        ("library-excerpt", "/library/bourgain-gamburd-2008/e/prop-4-1-trace", None, None),
        ("library-verified", "/library/bourgain-gamburd-2008/e/thm-3-4-flattening", None, None),
        ("ledger", "/t/spectral-gap/ledger", None, None),
        ("stats", "/stats?t=spectral-gap&scope=all", None, None),
        ("stats-detailed", "/stats?t=spectral-gap&scope=all&detail=full", None, None),
        ("settings", "/settings?t=spectral-gap&section=local", None, None),
        ("settings-custom-hex", "/settings?t=spectral-gap&section=local", "document.querySelector('input[name=\"theme\"][value=\"custom\"]').click(); document.getElementById('settings-custom-theme').scrollIntoView({block:'center'})", "(() => { const el = document.getElementById('settings-custom-theme'); return !!el && getComputedStyle(el).display !== 'none'; })()"),
        ("settings-workspace", "/settings?t=spectral-gap&section=workspace", None, None),
        ("settings-env", "/settings?t=spectral-gap&section=env", None, None),
        ("sync", "/sync?t=spectral-gap", None, None),
    ]

    if args.list_views:
        print("Views:")
        for name, path, _, _ in all_checks:
            print(f"  {name:26s} {path}")
        print("\nViewport presets:")
        print("  laptop / 1728x1080      16:10 1920x1200 in browser (primary / --fast default)")
        print("  1440p  / 2560x1320      16:9 2560x1440 in browser (full default)")
        print("  1440p-2/3 / 1707x1320   2/3-width 1440p in browser (opt-in)")
        print("  half   / 1280x1320      half-width 1440p in browser (opt-in)")
        return 0

    if args.views:
        wanted = [v.strip().lower() for v in args.views.split(",") if v.strip()]
        checks = [
            c for c in all_checks
            if any(c[0] == w or c[0].startswith(f"{w}-") for w in wanted)
        ]
        if not checks:
            raise SystemExit(f"No views matched --views={args.views!r}. Run with --list-views.")
    else:
        checks = all_checks

    if args.themes:
        themes = [t.strip().lower() for t in args.themes.split(",") if t.strip()]
        for t in themes:
            if t not in ("dark", "light"):
                raise SystemExit(f"Invalid theme `{t}` (expected dark or light)")
    else:
        themes = ["dark"] if args.fast else ["dark", "light"]

    viewports = parse_viewports(args.viewports, args.fast, args.include_narrow)
    run_balmer = not args.no_balmer and not args.fast and not args.views
    run_interactive = (not args.no_interactive) and (args.interactive or (not args.fast and not args.views))
    t_start = time.monotonic()

    repo_root = Path(__file__).resolve().parent.parent
    out_dir = Path(args.out_dir)
    if not out_dir.is_absolute():
        out_dir = repo_root / out_dir
    out_dir.mkdir(parents=True, exist_ok=True)

    chromium_bin = find_chromium()
    tmp_dir = Path(tempfile.mkdtemp(prefix="autocrank-vqa-"))
    server_proc: subprocess.Popen[str] | None = None
    chrome_proc: subprocess.Popen[bytes] | None = None
    ac_bin: str | None = None
    ws_dir: Path | None = None

    try:
        if args.url:
            base_url = args.url.rstrip("/")
        else:
            ac_bin = os.environ.get("AUTOCRANK_BIN", str(repo_root / "target" / "debug" / "autocrank"))
            if "AUTOCRANK_BIN" not in os.environ and not args.no_build:
                ensure_binary_fresh(repo_root, Path(ac_bin))
            ws_dir = tmp_dir / "workspace"
            subprocess.run(
                [str(repo_root / "scripts" / "seed-demo.sh"), str(ws_dir)],
                check=True,
                stdout=subprocess.DEVNULL,
            )
            server_proc, base_url = start_isolated_server(ac_bin, ws_dir, repo_root, tmp_dir)

        cdp_port = find_free_port()
        profile_dir = tmp_dir / "chrome-profile"
        chrome_proc = subprocess.Popen(
            [
                chromium_bin,
                "--headless=new",
                "--disable-gpu",
                "--no-sandbox",
                "--disable-dev-shm-usage",
                f"--user-data-dir={profile_dir}",
                f"--remote-debugging-port={cdp_port}",
                "about:blank",
            ],
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
        )
        ws_url = wait_cdp_target(cdp_port)
        cdp = SimpleCDPClient(ws_url)
        cdp.call("Page.enable")
        cdp.call("Runtime.enable")
        cdp.call("Network.enable")

        failures: list[str] = []
        captured: list[str] = []
        snap_views = {
            "workbench",
            "workbench-abstain",
            "workbench-audited",
            "workbench-stale",
            "workbench-lean",
            "workbench-frontier",
            "workbench-dead-end",
            "graph",
            "graph-sources",
            "graph-sources-unfolded",
            "graph-dead-ends",
            "graph-dead-preview",
            "graph-pinned",
            "graph-preview-drawer",
            "graph-signoff-modal",
            "graph-swarm-modal",
            "graph-all",
            "notes-tex",
            "library-excerpt",
            "library-verified",
            "ledger",
            "stats",
            "stats-detailed",
            "settings",
            "settings-custom-hex",
            "settings-workspace",
            "settings-env",
            "sync",
        }

        for theme in themes:
            cdp.call(
                "Emulation.setEmulatedMedia",
                {"features": [{"name": "prefers-color-scheme", "value": theme}]},
            )
            for vp_name, vw, vh in viewports:
                cdp.call(
                    "Emulation.setDeviceMetricsOverride",
                    {"width": vw, "height": vh, "deviceScaleFactor": 1, "mobile": False},
                )
                for name, path, after_js, ready_js in checks:
                    geom, page_fail = verify_view(
                        cdp,
                        base_url,
                        path,
                        after_js=after_js,
                        ready_js=ready_js,
                    )

                    tag = f"{name}-{vp_name}-{theme}"
                    status_lbl = "PASS" if not page_fail else "FAIL"
                    print(f"[{status_lbl}] {tag:38s} sw={geom.get('sw')}/{geom.get('vw')} sh={geom.get('sh')}/{geom.get('vh')}")
                    if page_fail:
                        for f in page_fail:
                            print(f"       -> {f}")
                            failures.append(f"{tag}: {f}")

                    should_snap = bool(args.views) or (name in snap_views)
                    if should_snap:
                        shot = cdp.call("Page.captureScreenshot", {"format": "png"})
                        png_path = out_dir / f"{tag}.png"
                        png_path.write_bytes(base64.b64decode(shot["data"]))
                        captured.append(str(png_path))

        # Capture Balmer theme screenshots (dark + light at primary 1728x1080) with full verification
        if run_balmer:
            cdp.call(
                "Emulation.setDeviceMetricsOverride",
                {"width": 1728, "height": 1080, "deviceScaleFactor": 1, "mobile": False},
            )
            for theme in themes:
                cdp.call(
                    "Emulation.setEmulatedMedia",
                    {"features": [{"name": "prefers-color-scheme", "value": theme}]},
                )
                for bname, bpath, bjs, bready in [
                    (
                        "balmer-workbench",
                        "/t/spectral-gap/c/mixing-time-corollary",
                        "document.documentElement.setAttribute('data-theme','balmer')",
                        "document.documentElement.getAttribute('data-theme') === 'balmer'",
                    ),
                    (
                        "balmer-graph-sources",
                        "/t/spectral-gap/graph",
                        "document.documentElement.setAttribute('data-theme','balmer'); document.getElementById('cb-sources-btn').click(); document.getElementById('cb-zoom-fit').click()",
                        "document.documentElement.getAttribute('data-theme') === 'balmer' && document.getElementById('cb-sources-btn').classList.contains('is-on')",
                    ),
                ]:
                    geom, page_fail = verify_view(
                        cdp,
                        base_url,
                        bpath,
                        after_js=bjs,
                        ready_js=bready,
                    )
                    tag = f"{bname}-1728x1080-{theme}"
                    status_lbl = "PASS" if not page_fail else "FAIL"
                    print(f"[{status_lbl}] {tag:38s} sw={geom.get('sw')}/{geom.get('vw')} sh={geom.get('sh')}/{geom.get('vh')}")
                    if page_fail:
                        for f in page_fail:
                            print(f"       -> {f}")
                            failures.append(f"{tag}: {f}")
                    shot = cdp.call("Page.captureScreenshot", {"format": "png"})
                    png_path = out_dir / f"{tag}.png"
                    png_path.write_bytes(base64.b64decode(shot["data"]))
                    captured.append(str(png_path))

        if run_interactive:
            cdp.call(
                "Emulation.setDeviceMetricsOverride",
                {"width": 1728, "height": 1080, "deviceScaleFactor": 1, "mobile": False},
            )
            cdp.call(
                "Emulation.setEmulatedMedia",
                {"features": [{"name": "prefers-color-scheme", "value": "dark"}]},
            )

            def check_interactive_errors(suite_name: str) -> list[str]:
                net_errs, js_errs = drain_cdp_errors(cdp, base_url)
                out: list[str] = []
                if net_errs:
                    out.append(f"network errors: {net_errs}")
                if js_errs:
                    out.append(f"js errors: {js_errs}")
                for msg in out:
                    failures.append(f"{suite_name}: {msg}")
                    print(f"[FAIL] {suite_name:34s} -> {msg}")
                return out

            # 1. Board HUD, Layer -1 stacks, preview drawer, and hotkeys
            navigate_and_wait(cdp, f"{base_url}/t/spectral-gap/graph")
            gval = eval_js(
                cdp,
                """(() => {
                      const stage = document.getElementById('cb-stage');
                      const noClearBtn = !document.getElementById('cb-insp-clear');
                      // Drawer starts OPEN by default in empty state
                      const defaultOpen = document.getElementById('cb-preview-drawer')?.classList.contains('is-open');
                      const hasEmptyText = (document.getElementById('cb-preview-drawer')?.textContent || '').includes('No node selected.');
                      // Space closes then re-opens empty drawer
                      document.dispatchEvent(new KeyboardEvent('keydown', { key: ' ', bubbles: true }));
                      const closedBySpace = !document.getElementById('cb-preview-drawer')?.classList.contains('is-open');
                      document.dispatchEvent(new KeyboardEvent('keydown', { key: ' ', bubbles: true }));
                      const reopenedBySpace = document.getElementById('cb-preview-drawer')?.classList.contains('is-open');
                      const card = document.querySelector('.cb-node[data-role="card"] .slot-foot');
                      if (card) card.click();
                      const hiddenSrcEdges = Array.from(document.querySelectorAll('.cb-edge.edge-source:not(.edge-suspect-source)')).filter(el => el.style.display !== 'none');
                      const leaked = hiddenSrcEdges.filter(el => parseFloat(getComputedStyle(el).opacity) > 0.01).length;
                      document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Shift', bubbles: true }));
                      const peekAttr = document.getElementById('cb-viewport')?.getAttribute('data-peek-sources');
                      document.dispatchEvent(new KeyboardEvent('keyup', { key: 'Shift', bubbles: true }));
                      // Toggle Sources via S hotkey -> must NOT jump camera transform!
                      const tfBefore = stage ? stage.style.transform : '';
                      document.dispatchEvent(new KeyboardEvent('keydown', { key: 's', bubbles: true }));
                      const tfAfterSrc = stage ? stage.style.transform : '';
                      const srcOn = document.getElementById('cb-sources-btn')?.classList.contains('is-on');
                      const collapsedCount = document.querySelectorAll('.cb-src-stack-collapsed').length;
                      document.querySelector('[data-toggle-stack]')?.click();
                      const frame = document.querySelector('.cb-src-group-frame');
                      const frameCount = document.querySelectorAll('.cb-src-group-frame').length;
                      const frameH = frame ? parseFloat(frame.style.height) : 9999;
                      const sc = frame ? frame.querySelector('.cb-src-group-scroll') : null;
                      const canScroll = !!(sc && sc.scrollHeight > sc.clientHeight + 10);
                      const firstEdge = document.querySelector('#cb-stack-edges path[data-from^="src:bourgain-gamburd-2008#"]');
                      const edgeBefore = firstEdge ? firstEdge.getAttribute('d') : '';
                      if (sc) {
                        sc.scrollTop = 90;
                        sc.dispatchEvent(new Event('scroll'));
                      }
                      // Toggle Frontier via F hotkey -> must NOT jump camera transform!
                      document.dispatchEvent(new KeyboardEvent('keydown', { key: 'f', bubbles: true }));
                      const tfAfterFront = stage ? stage.style.transform : '';
                      const frontierOn = document.getElementById('cb-frontier-btn')?.classList.contains('is-on');
                      document.dispatchEvent(new KeyboardEvent('keydown', { key: 'f', bubbles: true }));
                      // Pin card -> Escape deselects while KEEPING drawer open (empty state)
                      if (card) card.click();
                      document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
                      const stayedOpenOnEsc = document.getElementById('cb-preview-drawer')?.classList.contains('is-open');
                      if (card) card.click();
                      return {
                        noClearBtn, defaultOpen, hasEmptyText, closedBySpace, reopenedBySpace, stayedOpenOnEsc,
                        camStableSrc: tfBefore === tfAfterSrc,
                        camStableFront: tfBefore === tfAfterFront,
                        frameH, canScroll, edgeBefore,
                        total: hiddenSrcEdges.length, leaked, peekAttr, srcOn, collapsedCount, frameCount, frontierOn
                      };
                    })()""",
            ) or {}
            drawer_loaded = wait_until(
                cdp,
                "document.querySelector('#cb-preview-drawer.is-open .cb-preview-math-col.prose') !== null",
            )
            drawer_check = eval_js(
                cdp,
                """(() => {
                      const d = document.getElementById('cb-preview-drawer');
                      const mc = d?.querySelector('.cb-preview-math-col.prose');
                      const firstEdge = document.querySelector('#cb-stack-edges path[data-from^="src:bourgain-gamburd-2008#"]');
                      return {
                        hasMathCol: !!mc,
                        hasCtxCol: !!d?.querySelector('.cb-preview-ctx-col'),
                        mathFullWidth: mc ? (getComputedStyle(mc).maxWidth === 'none' && mc.getBoundingClientRect().width > window.innerWidth * 0.6) : false,
                        edgeAfter: firstEdge ? firstEdge.getAttribute('d') : '',
                        katexErrs: d?.querySelectorAll('.katex-error').length || 0
                      };
                    })()""",
            ) or {}
            edge_bent = bool(gval.get("edgeBefore")) and gval.get("edgeBefore") != drawer_check.get("edgeAfter")
            suite1_errs = check_interactive_errors("board-hud-stacks-drawer")
            if (
                not drawer_loaded
                or not gval.get("noClearBtn")
                or not gval.get("defaultOpen")
                or not gval.get("hasEmptyText")
                or not gval.get("closedBySpace")
                or not gval.get("reopenedBySpace")
                or not gval.get("stayedOpenOnEsc")
                or not gval.get("camStableSrc")
                or not gval.get("camStableFront")
                or not gval.get("canScroll")
                or gval.get("frameH", 9999) > 395
                or not edge_bent
                or gval.get("total", 0) == 0
                or gval.get("leaked", 1) != 0
                or gval.get("peekAttr") != "1"
                or not gval.get("srcOn")
                or gval.get("collapsedCount", 0) < 1
                or gval.get("frameCount", 0) < 1
                or not gval.get("frontierOn")
                or not drawer_check.get("hasMathCol")
                or not drawer_check.get("hasCtxCol")
                or not drawer_check.get("mathFullWidth")
                or drawer_check.get("katexErrs", 1) != 0
            ):
                failures.append(f"board-hud-stacks-drawer: drawer_loaded={drawer_loaded} unexpected {gval!r} drawer={drawer_check!r} edge_bent={edge_bent}")
                print(f"[FAIL] board-hud-stacks-drawer            -> drawer_loaded={drawer_loaded} {gval!r} drawer={drawer_check!r} edge_bent={edge_bent}")
            elif not suite1_errs:
                print(f"[PASS] board-hud-stacks-drawer            -> 0 leaked edges, 0 camera jump, default-open full-width drawer, scrollable {gval['frameH']}px stack + live-bending arrows ok")

            # 2. IDE drag-resizable sash + snap-collapse + double-click reset on Workbench
            navigate_and_wait(cdp, f"{base_url}/t/spectral-gap/c/mixing-time-corollary")
            sash_box = eval_js(
                cdp,
                """(() => {
                      localStorage.removeItem('autocrank_left_w');
                      const rail = document.querySelector('.left-rail');
                      const sash = document.querySelector('[data-sash="left"]');
                      if (!rail || !sash) return null;
                      const r = sash.getBoundingClientRect();
                      return { w0: Math.round(rail.getBoundingClientRect().width), sx: r.left + r.width / 2, sy: r.top + 120 };
                    })()""",
            )
            sash_res = {"ok": False}
            if sash_box:
                sx = sash_box["sx"]
                sy = sash_box["sy"]
                cdp.call("Input.dispatchMouseEvent", {"type": "mousePressed", "x": sx, "y": sy, "button": "left", "buttons": 1, "clickCount": 1})
                cdp.call("Input.dispatchMouseEvent", {"type": "mouseMoved", "x": sx + 64, "y": sy, "buttons": 1})
                cdp.call("Input.dispatchMouseEvent", {"type": "mouseReleased", "x": sx + 64, "y": sy, "button": "left", "buttons": 0, "clickCount": 1})
                wait_raf_settled(cdp, frames=1)
                w_grow = eval_js(cdp, "Math.round(document.querySelector('.left-rail').getBoundingClientRect().width)") or 0
                sx2 = sx + 64
                cdp.call("Input.dispatchMouseEvent", {"type": "mousePressed", "x": sx2, "y": sy, "button": "left", "buttons": 1, "clickCount": 1})
                cdp.call("Input.dispatchMouseEvent", {"type": "mouseMoved", "x": 40, "y": sy, "buttons": 1})
                cdp.call("Input.dispatchMouseEvent", {"type": "mouseReleased", "x": 40, "y": sy, "button": "left", "buttons": 0, "clickCount": 1})
                wait_raf_settled(cdp, frames=1)
                collapsed = bool(eval_js(cdp, "document.querySelector('.shell-3col')?.getAttribute('data-hide-left') === '1'"))
                eval_js(
                    cdp,
                    "document.querySelector('[data-sash=\"left\"]').dispatchEvent(new MouseEvent('dblclick', { bubbles: true }))",
                    return_by_value=False,
                )
                wait_raf_settled(cdp, frames=1)
                after_reset = eval_js(
                    cdp,
                    "({ restored: document.querySelector('.shell-3col')?.getAttribute('data-hide-left') !== '1', wReset: Math.round(document.querySelector('.left-rail').getBoundingClientRect().width) })",
                ) or {}
                sash_res = {
                    "ok": True,
                    "w0": sash_box["w0"],
                    "wGrow": w_grow,
                    "collapsed": collapsed,
                    "restored": after_reset.get("restored", False),
                    "wReset": after_reset.get("wReset", 0),
                }
            suite2_errs = check_interactive_errors("workbench-sash-drag-collapse")
            if (
                not sash_res.get("ok")
                or sash_res.get("wGrow", 0) <= sash_res.get("w0", 999) + 30
                or not sash_res.get("collapsed")
                or not sash_res.get("restored")
            ):
                failures.append(f"workbench-sash-drag-collapse: unexpected {sash_res!r}")
                print(f"[FAIL] workbench-sash-drag-collapse       -> {sash_res!r}")
            elif not suite2_errs:
                print(f"[PASS] workbench-sash-drag-collapse       -> {sash_res['w0']}px -> {sash_res['wGrow']}px -> collapsed -> reset {sash_res['wReset']}px")

            # 3. Unified collapsible Library tree status filters (All | Todo | Susp | Clean)
            navigate_and_wait(cdp, f"{base_url}/library/bourgain-gamburd-2008/e/prop-4-1-trace")
            lib_res = eval_js(
                cdp,
                """(() => {
                      const allCards = document.querySelectorAll('.lib-ex-card').length;
                      document.querySelector('[data-lib-filter="clean"]').click();
                      const cleanVis = Array.from(document.querySelectorAll('.lib-ex-card')).filter(el => !el.hidden).length;
                      document.querySelector('[data-lib-filter="todo"]').click();
                      const todoVis = Array.from(document.querySelectorAll('.lib-ex-card')).filter(el => !el.hidden).length;
                      document.querySelector('[data-lib-filter="suspect"]').click();
                      const suspVis = Array.from(document.querySelectorAll('.lib-ex-card')).filter(el => !el.hidden).length;
                      document.querySelector('[data-lib-filter="all"]').click();
                      const restoredVis = Array.from(document.querySelectorAll('.lib-ex-card')).filter(el => !el.hidden).length;
                      const previewPost = document.querySelector('textarea[name="raw_text"]')?.getAttribute('hx-post') || '';
                      const previewText = document.getElementById('ex-preview')?.textContent || '';
                      return { allCards, cleanVis, todoVis, suspVis, restoredVis, previewPost, hasRawFm: previewText.includes('+++') };
                    })()""",
            ) or {}
            suite3_errs = check_interactive_errors("library-tree-filters")
            if (
                lib_res.get("allCards", 0) < 6
                or lib_res.get("cleanVis", 0) < 5
                or lib_res.get("todoVis", 0) < 1
                or lib_res.get("suspVis", 0) < 1
                or lib_res.get("restoredVis") != lib_res.get("allCards")
                or not str(lib_res.get("previewPost", "")).endswith("/api/preview-excerpt")
                or lib_res.get("hasRawFm", True)
            ):
                failures.append(f"library-tree-filters: unexpected {lib_res!r}")
                print(f"[FAIL] library-tree-filters               -> {lib_res!r}")
            elif not suite3_errs:
                print(f"[PASS] library-tree-filters               -> all={lib_res['allCards']} clean={lib_res['cleanVis']} todo={lib_res['todoVis']} susp={lib_res['suspVis']}")

            # 4. Zero-reload Library excerpt + source switching, persistent PDF iframe, and popstate Back
            eval_js(
                cdp,
                """(() => {
                      window.__navToken = 'lib-alive-1';
                      const f = document.querySelector('#lib-pdf-stage iframe.pdf-frame.is-active');
                      if (f) f.__origFrame = true;
                      document.querySelector('.lib-ex-card[data-lib-source="bourgain-gamburd-2008"][data-lib-excerpt="sec-2-setup"]').click();
                    })()""",
                return_by_value=False,
            )
            lib_w1 = wait_until(
                cdp,
                "location.pathname === '/library/bourgain-gamburd-2008/e/sec-2-setup'"
                " && document.querySelector('.lib-ex-card.active')?.getAttribute('data-lib-excerpt') === 'sec-2-setup'"
                " && document.querySelectorAll('#lib-pdf-stage iframe.pdf-frame').length === 1"
                " && (document.querySelector('#lib-pdf-stage iframe.pdf-frame.is-active')?.getAttribute('src') || '').includes('page=2')",
            )
            lib_nav1 = eval_js(
                cdp,
                """({
                      token: window.__navToken,
                      path: location.pathname,
                      mode: document.getElementById('lib-pane')?.getAttribute('data-lib-mode'),
                      h1: document.querySelector('#lib-head-slot h1')?.textContent || '',
                      katex: document.querySelectorAll('#lib-left-slot .katex').length,
                      activeEx: document.querySelector('.lib-ex-card.active')?.getAttribute('data-lib-excerpt'),
                      activeFrames: document.querySelectorAll('#lib-pdf-stage iframe.pdf-frame.is-active').length,
                      totalFrames: document.querySelectorAll('#lib-pdf-stage iframe.pdf-frame').length
                    })""",
            ) or {}
            eval_js(
                cdp,
                """(() => {
                      const f = document.querySelector('#lib-pdf-stage iframe.pdf-frame.is-active');
                      if (f) f.__beforeSource = true;
                      document.querySelector('#lib-head-slot .lib-breadcrumb a[href="/library/bourgain-gamburd-2008"]').click();
                    })()""",
                return_by_value=False,
            )
            lib_w2 = wait_until(cdp, "document.getElementById('lib-pane')?.getAttribute('data-lib-mode') === 'source'")
            lib_nav2 = eval_js(
                cdp,
                """({
                      token: window.__navToken,
                      path: location.pathname,
                      mode: document.getElementById('lib-pane')?.getAttribute('data-lib-mode'),
                      sameIframe: !!(document.querySelector('#lib-pdf-stage iframe.pdf-frame.is-active')?.__beforeSource)
                    })""",
            ) or {}
            eval_js(cdp, "history.back()", return_by_value=False)
            lib_w3 = wait_until(cdp, "location.pathname === '/library/bourgain-gamburd-2008/e/sec-2-setup'")
            lib_back = eval_js(
                cdp,
                "({ token: window.__navToken, path: location.pathname, mode: document.getElementById('lib-pane')?.getAttribute('data-lib-mode') })",
            ) or {}
            suite4_errs = check_interactive_errors("library-zero-reload-nav")
            if (
                not (lib_w1 and lib_w2 and lib_w3)
                or lib_nav1.get("token") != "lib-alive-1"
                or lib_nav1.get("path") != "/library/bourgain-gamburd-2008/e/sec-2-setup"
                or lib_nav1.get("activeEx") != "sec-2-setup"
                or lib_nav1.get("katex", 0) < 1
                or lib_nav1.get("activeFrames") != 1
                or lib_nav1.get("totalFrames") != 1
                or lib_nav2.get("token") != "lib-alive-1"
                or lib_nav2.get("mode") != "source"
                or not lib_nav2.get("sameIframe")
                or lib_back.get("token") != "lib-alive-1"
                or lib_back.get("path") != "/library/bourgain-gamburd-2008/e/sec-2-setup"
            ):
                failures.append(f"library-zero-reload-nav: waits={(lib_w1, lib_w2, lib_w3)} nav1={lib_nav1!r} nav2={lib_nav2!r} back={lib_back!r}")
                print(f"[FAIL] library-zero-reload-nav            -> waits={(lib_w1, lib_w2, lib_w3)} nav1={lib_nav1!r} nav2={lib_nav2!r} back={lib_back!r}")
            elif not suite4_errs:
                print("[PASS] library-zero-reload-nav            -> 0 reloads, same-PDF iframe preserved, popstate ok")

            # 5. Zero-reload Workbench card switching
            navigate_and_wait(cdp, f"{base_url}/t/spectral-gap/c/mixing-time-corollary")
            eval_js(
                cdp,
                """(() => {
                      window.__navToken = 'wb-alive-1';
                      setRailWidth('right', 368, false);
                      document.querySelector('.left-rail a.scard[data-card-key="spectral-gap/cheeger-inequality"]').click();
                    })()""",
                return_by_value=False,
            )
            wb_w1 = wait_until(cdp, "location.pathname === '/t/spectral-gap/c/cheeger-inequality' && document.querySelector('.left-rail a.scard.active')?.getAttribute('data-card-key') === 'spectral-gap/cheeger-inequality'")
            wb_nav1 = eval_js(
                cdp,
                """({
                      token: window.__navToken,
                      path: location.pathname,
                      h1: document.querySelector('#wb-center h1')?.textContent || '',
                      katex: document.querySelectorAll('#wb-center .katex').length,
                      activeKey: document.querySelector('.left-rail a.scard.active')?.getAttribute('data-card-key'),
                      rightW: Math.round(document.getElementById('wb-right')?.getBoundingClientRect().width || 0)
                    })""",
            ) or {}
            eval_js(cdp, "history.back()", return_by_value=False)
            wb_w2 = wait_until(cdp, "location.pathname === '/t/spectral-gap/c/mixing-time-corollary' && document.querySelector('.left-rail a.scard.active')?.getAttribute('data-card-key') === 'spectral-gap/mixing-time-corollary'")
            wb_back = eval_js(
                cdp,
                """({
                      token: window.__navToken,
                      path: location.pathname,
                      activeKey: document.querySelector('.left-rail a.scard.active')?.getAttribute('data-card-key'),
                      rightW: Math.round(document.getElementById('wb-right')?.getBoundingClientRect().width || 0)
                    })""",
            ) or {}
            suite5_errs = check_interactive_errors("workbench-zero-reload-nav")
            if (
                not (wb_w1 and wb_w2)
                or wb_nav1.get("token") != "wb-alive-1"
                or wb_nav1.get("path") != "/t/spectral-gap/c/cheeger-inequality"
                or wb_nav1.get("activeKey") != "spectral-gap/cheeger-inequality"
                or wb_nav1.get("katex", 0) < 1
                or abs(wb_nav1.get("rightW", 0) - 368) > 2
                or wb_back.get("token") != "wb-alive-1"
                or wb_back.get("path") != "/t/spectral-gap/c/mixing-time-corollary"
                or wb_back.get("activeKey") != "spectral-gap/mixing-time-corollary"
                or abs(wb_back.get("rightW", 0) - 368) > 2
            ):
                failures.append(f"workbench-zero-reload-nav: waits={(wb_w1, wb_w2)} nav1={wb_nav1!r} back={wb_back!r}")
                print(f"[FAIL] workbench-zero-reload-nav          -> waits={(wb_w1, wb_w2)} nav1={wb_nav1!r} back={wb_back!r}")
            elif not suite5_errs:
                print(f"[PASS] workbench-zero-reload-nav          -> 0 reloads, right rail {wb_nav1['rightW']}px preserved, popstate ok")

            # 6. Side-by-side Workbench Lean pane + soft-nav fallback to non-Lean card
            navigate_and_wait(cdp, f"{base_url}/t/spectral-gap/c/quasirandom-multiplicity")
            lean_res = eval_js(
                cdp,
                """(() => {
                      window.__leanNavToken = 'lean-alive-1';
                      document.querySelector('.lean-inspect-btn').click();
                      const ws = document.getElementById('split-ws');
                      const prev = document.querySelector('.ws-preview-col');
                      const lean = document.querySelector('.ws-lean-col');
                      const ed = document.querySelector('.ws-editor-col');
                      const pr = prev ? prev.getBoundingClientRect() : null;
                      const lr = lean ? lean.getBoundingClientRect() : null;
                      return {
                        mode: ws?.getAttribute('data-view-mode') || '',
                        prevW: pr ? Math.round(pr.width) : 0,
                        leanW: lr ? Math.round(lr.width) : 0,
                        edHidden: !ed || getComputedStyle(ed).display === 'none',
                        targetLines: document.querySelectorAll('.ws-lean-col .lean-line.is-target').length,
                        katexErrsInLean: document.querySelectorAll('.ws-lean-col .katex-error, .ws-lean-col .katex').length,
                      };
                    })()""",
            ) or {}
            eval_js(
                cdp,
                "document.querySelector('.left-rail a.scard[data-card-key=\"spectral-gap/flattening-lemma\"]').click()",
                return_by_value=False,
            )
            lean_w = wait_until(cdp, "location.pathname === '/t/spectral-gap/c/flattening-lemma' && document.querySelector('.left-rail a.scard.active')?.getAttribute('data-card-key') === 'spectral-gap/flattening-lemma'")
            lean_fallback = eval_js(
                cdp,
                """(() => {
                      const ws = document.getElementById('split-ws');
                      const ed = document.querySelector('.ws-editor-col');
                      const prev = document.querySelector('.ws-preview-col');
                      return {
                        token: window.__leanNavToken,
                        mode: ws?.getAttribute('data-view-mode') || '',
                        hasLeanBtn: !!document.querySelector('[data-mode-btn="lean"]'),
                        edW: ed ? Math.round(ed.getBoundingClientRect().width) : 0,
                        prevW: prev ? Math.round(prev.getBoundingClientRect().width) : 0,
                      };
                    })()""",
            ) or {}
            suite6_errs = check_interactive_errors("workbench-lean-pane")
            if (
                not lean_w
                or lean_res.get("mode") != "lean"
                or lean_res.get("prevW", 0) < 200
                or lean_res.get("leanW", 0) < 200
                or not lean_res.get("edHidden")
                or lean_res.get("targetLines", 0) < 1
                or lean_res.get("katexErrsInLean", 1) != 0
                or lean_fallback.get("token") != "lean-alive-1"
                or lean_fallback.get("mode") == "lean"
                or lean_fallback.get("hasLeanBtn")
                or lean_fallback.get("edW", 0) < 200
                or lean_fallback.get("prevW", 0) < 200
            ):
                failures.append(f"workbench-lean-pane: lean_w={lean_w} lean={lean_res!r} fallback={lean_fallback!r}")
                print(f"[FAIL] workbench-lean-pane                -> lean_w={lean_w} lean={lean_res!r} fallback={lean_fallback!r}")
            elif not suite6_errs:
                print(f"[PASS] workbench-lean-pane                -> side-by-side {lean_res['prevW']}px|{lean_res['leanW']}px, {lean_res['targetLines']} target line(s), soft-nav fallback={lean_fallback['mode']}")

            # 7. Clicking card title selects without navigating; corner link opens Workbench
            navigate_and_wait(cdp, f"{base_url}/t/spectral-gap/graph")
            sel_res = eval_js(
                cdp,
                """(() => {
                      const cards = Array.from(document.querySelectorAll('.cb-node[data-role="card"]'));
                      if (cards.length < 2) return { ok: false, count: cards.length };
                      const t0 = cards[0].querySelector('.cb-card-title');
                      const t1 = cards[1].querySelector('.cb-card-title');
                      if (t0) t0.click();
                      const firstSel = cards[0].classList.contains('is-selected');
                      const pathAfter1 = window.location.pathname;
                      if (t1) t1.click();
                      const secondSel = cards[1].classList.contains('is-selected') && !cards[0].classList.contains('is-selected');
                      const pathAfter2 = window.location.pathname;
                      return { ok: true, firstSel, secondSel, pathAfter1, pathAfter2 };
                    })()""",
            ) or {}
            cdp.events.clear()
            eval_js(
                cdp,
                "document.querySelector('.cb-node[data-role=\"card\"].is-selected a.cb-open-link').click()",
                return_by_value=False,
            )
            open_loaded = cdp.wait_for_event("Page.loadEventFired", timeout=5.0)
            wait_raf_settled(cdp, frames=1)
            nav_path = eval_js(cdp, "window.location.pathname") or ""
            suite7_errs = check_interactive_errors("board-select-and-open")
            if (
                not open_loaded
                or not sel_res.get("ok")
                or not sel_res.get("firstSel")
                or not sel_res.get("secondSel")
                or sel_res.get("pathAfter1") != "/t/spectral-gap/graph"
                or sel_res.get("pathAfter2") != "/t/spectral-gap/graph"
                or not re.match(r"^/t/[^/]+/c/[^/]+$", nav_path)
            ):
                failures.append(f"board-select-and-open: loaded={open_loaded} sel={sel_res!r} nav={nav_path!r}")
                print(f"[FAIL] board-select-and-open              -> loaded={open_loaded} sel={sel_res!r} nav={nav_path!r}")
            elif not suite7_errs:
                print(f"[PASS] board-select-and-open              -> title clicks select cleanly, corner link opens {nav_path}")

            # 8. Static export Ledger: verify zero root-absolute links after boot() and zero duplicate IDs in "By paper" mode
            if ws_dir is not None and ac_bin is not None:
                export_dir = tmp_dir / "static-export"
                subprocess.run(
                    [ac_bin, "--root", str(ws_dir), "export", "--out", str(export_dir)],
                    check=True,
                    stdout=subprocess.DEVNULL,
                )
                ledger_file = export_dir / "t" / "spectral-gap" / "ledger" / "index.html"
                ledger_url = ledger_file.as_uri()
                loaded = navigate_and_wait(cdp, ledger_url)
                ready = wait_until(
                    cdp,
                    "document.querySelector('#conv-index-root .conv-entry') !== null",
                )
                export_res = eval_js(
                    cdp,
                    """(() => {
                          const rootLinksScope = Array.from(document.querySelectorAll('a[href^="/"]')).map(a => a.getAttribute('href'));
                          const paperBtn = document.querySelector('#conv-group-seg button[data-group="source"]');
                          if (paperBtn) paperBtn.click();
                          const rootLinksPaper = Array.from(document.querySelectorAll('a[href^="/"]')).map(a => a.getAttribute('href'));
                          const idCounts = Object.create(null);
                          const dupIds = [];
                          document.querySelectorAll('[id]').forEach(el => {
                            const id = el.id;
                            if (!id) return;
                            idCounts[id] = (idCounts[id] || 0) + 1;
                            if (idCounts[id] === 2) dupIds.push(id);
                          });
                          return {
                            entries: document.querySelectorAll('#conv-index-root .conv-entry').length,
                            rootLinksScope,
                            rootLinksPaper,
                            dupIds,
                            clickedPaper: !!paperBtn,
                          };
                        })()""",
                ) or {}
                suite8_net, suite8_js = drain_cdp_errors(cdp, export_dir.as_uri())
                suite8_errs: list[str] = []
                if not loaded or not ready:
                    suite8_errs.append(f"load failed (loaded={loaded}, ready={ready})")
                if suite8_net:
                    suite8_errs.append(f"network errors: {suite8_net}")
                if suite8_js:
                    suite8_errs.append(f"js errors: {suite8_js}")
                for msg in suite8_errs:
                    failures.append(f"static-export-ledger: {msg}")
                    print(f"[FAIL] static-export-ledger               -> {msg}")
                if (
                    not export_res.get("entries")
                    or export_res.get("rootLinksScope")
                    or export_res.get("rootLinksPaper")
                    or export_res.get("dupIds")
                    or not export_res.get("clickedPaper")
                ):
                    failures.append(f"static-export-ledger: {export_res!r}")
                    print(f"[FAIL] static-export-ledger               -> {export_res!r}")
                elif not suite8_errs:
                    print(f"[PASS] static-export-ledger               -> {export_res['entries']} entries, 0 root-absolute links, 0 duplicate IDs in By paper mode")

            # 9. Narrow 760x900 responsive stacking, right-rail clamp, and keyboard :focus-visible outline
            navigate_and_wait(cdp, f"{base_url}/t/spectral-gap/c/mixing-time-corollary")
            rr_res = eval_js(
                cdp,
                """(() => {
                      const stack = document.querySelector('.rr-pinned-stack');
                      if (stack) {
                        for (let i = 0; i < 6; i++) {
                          const d = document.createElement('div');
                          d.className = 'rr-block';
                          d.style.minHeight = '90px';
                          d.textContent = 'Synthetic pinned alert #' + i;
                          stack.appendChild(d);
                        }
                      }
                      const body = document.querySelector('.rr-body');
                      return { rrBodyH: body ? Math.round(body.getBoundingClientRect().height) : 0 };
                    })()""",
            ) or {}
            navigate_and_wait(cdp, f"{base_url}/settings?t=spectral-gap&section=local")
            eval_js(
                cdp,
                """(() => {
                      const firstRadio = document.querySelector('.settings-radio-opt input[type="radio"]');
                      if (firstRadio) firstRadio.focus();
                    })()""",
                return_by_value=False,
            )
            # Dispatch a real Tab key event so Chromium enters keyboard focus-visible modality.
            cdp.call("Input.dispatchKeyEvent", {"type": "keyDown", "key": "Tab", "code": "Tab", "windowsVirtualKeyCode": 9})
            cdp.call("Input.dispatchKeyEvent", {"type": "keyUp", "key": "Tab", "code": "Tab", "windowsVirtualKeyCode": 9})
            focus_res = eval_js(
                cdp,
                """(() => {
                      const ae = document.activeElement;
                      const target = (ae && ae.matches('.settings-radio-opt input[type="radio"]')) ? ae.nextElementSibling : ae;
                      const cs = target ? getComputedStyle(target) : null;
                      return {
                        tag: ae ? ae.tagName : '',
                        outlineStyle: cs ? cs.outlineStyle : 'none',
                        outlineWidth: cs ? parseFloat(cs.outlineWidth || '0') : 0,
                      };
                    })()""",
            ) or {}
            cdp.call(
                "Emulation.setDeviceMetricsOverride",
                {"width": 760, "height": 900, "deviceScaleFactor": 1, "mobile": False},
            )
            navigate_and_wait(cdp, f"{base_url}/t/spectral-gap/c/quasirandom-multiplicity")
            narrow_lean = eval_js(
                cdp,
                """(() => {
                      document.querySelector('.lean-inspect-btn')?.click();
                      const prev = document.querySelector('.ws-preview-col')?.getBoundingClientRect();
                      const lean = document.querySelector('.ws-lean-col')?.getBoundingClientRect();
                      return {
                        prevBottom: prev ? Math.round(prev.bottom) : 0,
                        prevW: prev ? Math.round(prev.width) : 0,
                        leanTop: lean ? Math.round(lean.top) : 0,
                        leanW: lean ? Math.round(lean.width) : 0,
                      };
                    })()""",
            ) or {}
            navigate_and_wait(cdp, f"{base_url}/t/spectral-gap/graph")
            narrow_board = eval_js(
                cdp,
                """(() => {
                      const vp = document.querySelector('.cb-viewport')?.getBoundingClientRect();
                      return { vpH: vp ? Math.round(vp.height) : 0 };
                    })()""",
            ) or {}
            cdp.call(
                "Emulation.setDeviceMetricsOverride",
                {"width": 1728, "height": 1080, "deviceScaleFactor": 1, "mobile": False},
            )
            suite9_errs = check_interactive_errors("narrow-responsive-and-a11y")
            if (
                rr_res.get("rrBodyH", 0) < 160
                or focus_res.get("outlineStyle") == "none"
                or focus_res.get("outlineWidth", 0) < 1.0
                or narrow_lean.get("leanW", 0) < 500
                or narrow_lean.get("leanTop", 0) < narrow_lean.get("prevBottom", 1) - 2
                or narrow_board.get("vpH", 0) < 360
            ):
                failures.append(
                    f"narrow-responsive-and-a11y: rr={rr_res!r} focus={focus_res!r} lean={narrow_lean!r} board={narrow_board!r}"
                )
                print(
                    f"[FAIL] narrow-responsive-and-a11y         -> rr={rr_res!r} focus={focus_res!r} lean={narrow_lean!r} board={narrow_board!r}"
                )
            elif not suite9_errs:
                print(
                    f"[PASS] narrow-responsive-and-a11y         -> rr-body={rr_res['rrBodyH']}px, focus outline={focus_res['outlineWidth']}px, 760px lean stacked ({narrow_lean['prevBottom']}->{narrow_lean['leanTop']}), board vp={narrow_board['vpH']}px"
                )

        cdp.close()
        elapsed = time.monotonic() - t_start
        print(f"\nCaptured {len(captured)} screenshot(s) in {out_dir} ({elapsed:.1f}s)")
        if failures:
            print(f"FAILED with {len(failures)} visual/geometry issue(s).")
            return 1
        print("OK: all visual and DOM geometry assertions passed.")
        return 0
    finally:
        if chrome_proc is not None:
            chrome_proc.terminate()
            try:
                chrome_proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                chrome_proc.kill()
        if server_proc is not None:
            server_proc.terminate()
            try:
                server_proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                server_proc.kill()
        shutil.rmtree(tmp_dir, ignore_errors=True)


if __name__ == "__main__":
    sys.exit(main())
