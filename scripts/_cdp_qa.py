"""Shared stdlib-only Chrome DevTools Protocol (CDP) and fixture harness for autocrank QA scripts.

Imported by `scripts/visual-qa.py`, `scripts/capture-docs-screenshots.py`, and `scripts/seed_showcase.py`.
Zero third-party Python dependencies.
"""

from __future__ import annotations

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
import time
import urllib.parse
import urllib.request
from pathlib import Path
from typing import Any


class SimpleCDPClient:
    """Frame-buffered RFC 6455 WebSocket client over stdlib socket for local Chromium CDP.

    Partial frame bytes and multi-fragment payloads are buffered across `socket.timeout`
    interrupts so short event-drain or wait polls never desynchronize the WebSocket stream.
    """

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
        header_bytes, extra = buf.split(b"\r\n\r\n", 1)
        if b"101" not in header_bytes.splitlines()[0]:
            raise RuntimeError(f"WebSocket handshake failed: {header_bytes!r}")
        expected = base64.b64encode(
            hashlib.sha1((key + "258EAFA5-E914-47DA-95CA-C5AB0DC85B11").encode()).digest()
        ).decode("ascii")
        if expected.encode("ascii") not in header_bytes:
            raise RuntimeError("WebSocket accept key mismatch")

        self._buf = bytearray(extra)
        self._fragments = bytearray()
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

    def _send_frame(self, opcode: int, payload: bytes) -> None:
        mask_key = os.urandom(4)
        header = bytearray([0x80 | (opcode & 0x0F)])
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

    def _send_text(self, text: str) -> None:
        self._send_frame(0x1, text.encode("utf-8"))

    def _try_pop_frame(self) -> tuple[bool, int, bytes] | None:
        """Pop one complete RFC 6455 frame from `self._buf` without mutating it on partial data."""
        buf = self._buf
        if len(buf) < 2:
            return None
        b1, b2 = buf[0], buf[1]
        fin = (b1 & 0x80) != 0
        opcode = b1 & 0x0F
        masked = (b2 & 0x80) != 0
        length = b2 & 0x7F
        offset = 2
        if length == 126:
            if len(buf) < offset + 2:
                return None
            length = struct.unpack("!H", buf[offset : offset + 2])[0]
            offset += 2
        elif length == 127:
            if len(buf) < offset + 8:
                return None
            length = struct.unpack("!Q", buf[offset : offset + 8])[0]
            offset += 8
        mask_key = b""
        if masked:
            if len(buf) < offset + 4:
                return None
            mask_key = bytes(buf[offset : offset + 4])
            offset += 4
        end = offset + length
        if len(buf) < end:
            return None
        data = bytes(buf[offset:end])
        del buf[:end]
        if masked:
            data = bytes(b ^ mask_key[i % 4] for i, b in enumerate(data))
        return fin, opcode, data

    def _recv_message(self) -> str:
        while True:
            frame = self._try_pop_frame()
            if frame is None:
                chunk = self.sock.recv(65536)
                if not chunk:
                    raise RuntimeError("EOF reading WebSocket frame")
                self._buf.extend(chunk)
                continue
            fin, opcode, data = frame
            if opcode == 0x8:  # close
                raise RuntimeError("WebSocket closed by Chromium")
            if opcode == 0x9:  # ping -> pong echoing payload
                self._send_frame(0xA, data)
                continue
            if opcode == 0xA:  # pong
                continue
            self._fragments.extend(data)
            if fin:
                msg_text = self._fragments.decode("utf-8")
                self._fragments.clear()
                return msg_text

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
        try:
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
        finally:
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
    explicit = os.environ.get("CHROMIUM_BIN")
    if explicit:
        explicit_path = Path(explicit).expanduser()
        if explicit_path.is_file() and os.access(explicit_path, os.X_OK):
            return str(explicit_path)
        raise SystemExit(
            f"CHROMIUM_BIN is set to `{explicit}`, which does not exist or is not executable."
        )

    for name in ("chromium", "chromium-browser", "google-chrome", "google-chrome-stable"):
        path = shutil.which(name)
        if path:
            return path

    if sys.platform == "darwin":
        mac_candidates = [
            Path("/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"),
            Path("/Applications/Chromium.app/Contents/MacOS/Chromium"),
            Path.home() / "Applications/Google Chrome.app/Contents/MacOS/Google Chrome",
            Path.home() / "Applications/Chromium.app/Contents/MacOS/Chromium",
        ]
        for candidate in mac_candidates:
            if candidate.is_file() and os.access(candidate, os.X_OK):
                return str(candidate)
        raise SystemExit(
            "No Chrome/Chromium binary found on macOS. Install Google Chrome or Chromium in "
            "/Applications, or set CHROMIUM_BIN=/path/to/chrome."
        )

    raise SystemExit(
        "No Chromium binary in PATH. Run inside `nix develop .#qa` "
        "(e.g. `nix develop .#qa -c python3 ./scripts/visual-qa.py`) or set CHROMIUM_BIN."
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
                        return str(p["webSocketDebuggerUrl"])
        except Exception:
            time.sleep(0.1)
    raise RuntimeError(f"Chromium CDP endpoint did not become ready on port {debug_port}")


def find_free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def launch_chromium(
    chromium_bin: str,
    profile_dir: Path,
    *,
    timeout: float = 15.0,
) -> tuple[subprocess.Popen[bytes], SimpleCDPClient]:
    cdp_port = find_free_port()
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
    try:
        ws_url = wait_cdp_target(cdp_port, timeout=timeout)
        cdp = SimpleCDPClient(ws_url, timeout=timeout)
        cdp.call("Page.enable")
        cdp.call("Runtime.enable")
        cdp.call("Network.enable")
        return chrome_proc, cdp
    except Exception:
        stop_proc(chrome_proc)
        raise


def stop_proc(proc: subprocess.Popen[Any] | None) -> None:
    if proc is None:
        return
    proc.terminate()
    try:
        proc.wait(timeout=3)
    except subprocess.TimeoutExpired:
        proc.kill()


def resolve_and_ensure_binary(
    repo_root: Path,
    explicit_bin: str | Path | None = None,
    *,
    no_build: bool = False,
) -> Path:
    """Resolve `autocrank` binary, failing loudly on invalid explicit overrides and rebuilding default if stale."""
    chosen = str(explicit_bin) if explicit_bin is not None else os.environ.get("AUTOCRANK_BIN")
    if chosen:
        bin_path = Path(chosen)
        if not (bin_path.is_file() and os.access(bin_path, os.X_OK)):
            raise SystemExit(
                f"error: specified autocrank binary does not exist or is not executable: {bin_path}"
            )
        return bin_path

    bin_path = repo_root / "target" / "debug" / "autocrank"
    if no_build:
        if not (bin_path.is_file() and os.access(bin_path, os.X_OK)):
            raise SystemExit(
                f"error: {bin_path} not found or not executable (--no-build set; run `cargo build --bin autocrank` first)"
            )
        return bin_path

    needs_build = not (bin_path.is_file() and os.access(bin_path, os.X_OK))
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
            ["cargo", "build", "--offline", "--manifest-path", str(repo_root / "Cargo.toml"), "--bin", "autocrank"],
            cwd=str(repo_root),
            check=True,
        )
    return bin_path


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
    ac_bin: str | Path,
    ws_dir: Path,
    repo_root: Path,
    tmp_dir: Path,
) -> tuple[subprocess.Popen[str], str]:
    srv_env = build_isolated_env(repo_root, tmp_dir)
    proc = subprocess.Popen(
        [str(ac_bin), "--root", str(ws_dir), "serve", "--host", "127.0.0.1", "--port", "0"],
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
