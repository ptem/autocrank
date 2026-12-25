"""Stdlib-only Chrome DevTools Protocol (CDP) transport and Chromium launcher.

Zero third-party Python dependencies.
"""

from __future__ import annotations

import base64
import hashlib
import json
import os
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
        "No Chromium binary in PATH. Run via `direnv exec . python3 ./scripts/visual-qa.py` "
        "(or inside `nix develop .#qa`), or set CHROMIUM_BIN."
    )


def wait_cdp_target(
    debug_port: int,
    timeout: float = 30.0,
    proc: subprocess.Popen[bytes] | None = None,
) -> str:
    deadline = time.monotonic() + timeout
    url = f"http://127.0.0.1:{debug_port}/json/list"
    # Bypass HTTP_PROXY/http_proxy so loopback CDP polling is never hijacked by host/sandbox proxies.
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    while time.monotonic() < deadline:
        if proc is not None and proc.poll() is not None:
            raise RuntimeError(
                f"Chromium exited early (code {proc.returncode}) before CDP became ready on port {debug_port}"
            )
        try:
            with opener.open(url, timeout=1.0) as resp:
                pages = json.loads(resp.read().decode("utf-8"))
                for p in pages:
                    if p.get("type") == "page" and p.get("webSocketDebuggerUrl"):
                        return str(p["webSocketDebuggerUrl"])
        except Exception:
            time.sleep(0.1)
    raise RuntimeError(f"Chromium CDP endpoint did not become ready on port {debug_port} after {timeout:.0f}s")


def find_free_port() -> int:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        s.bind(("127.0.0.1", 0))
        return int(s.getsockname()[1])


def launch_chromium(
    chromium_bin: str,
    profile_dir: Path,
    *,
    timeout: float = 30.0,
) -> tuple[subprocess.Popen[bytes], SimpleCDPClient]:
    cdp_port = find_free_port()
    profile_dir.parent.mkdir(parents=True, exist_ok=True)
    # Isolate HOME/XDG dirs inside tmp so read-only host HOME never breaks crashpad or NSS DB,
    # and strip proxy variables so headless Chromium talks directly to loopback servers.
    chrome_env = os.environ.copy()
    env_root = profile_dir.parent / "chrome-env"
    for var, sub in (
        ("HOME", "home"),
        ("XDG_CONFIG_HOME", "config"),
        ("XDG_CACHE_HOME", "cache"),
        ("XDG_DATA_HOME", "data"),
        ("XDG_RUNTIME_DIR", "runtime"),
    ):
        d = env_root / sub
        d.mkdir(parents=True, exist_ok=True)
        chrome_env[var] = str(d)
    crash_dir = env_root / "crash-dumps"
    crash_dir.mkdir(parents=True, exist_ok=True)
    for proxy_var in ("HTTP_PROXY", "HTTPS_PROXY", "ALL_PROXY", "http_proxy", "https_proxy", "all_proxy"):
        chrome_env.pop(proxy_var, None)

    stderr_path = profile_dir.parent / "chrome-stderr.log"
    stderr_fh = stderr_path.open("wb")
    try:
        chrome_proc = subprocess.Popen(
            [
                chromium_bin,
                "--headless=new",
                "--disable-gpu",
                "--disable-lcd-text",
                "--no-sandbox",
                "--disable-dev-shm-usage",
                "--no-proxy-server",
                "--disable-crash-reporter",
                f"--crash-dumps-dir={crash_dir}",
                "--disable-extensions",
                "--disable-background-networking",
                "--disable-component-update",
                "--disable-sync",
                "--disable-renderer-backgrounding",
                f"--user-data-dir={profile_dir}",
                f"--remote-debugging-port={cdp_port}",
                "about:blank",
            ],
            env=chrome_env,
            stdout=subprocess.DEVNULL,
            stderr=stderr_fh,
        )
    finally:
        stderr_fh.close()
    try:
        ws_url = wait_cdp_target(cdp_port, timeout=timeout, proc=chrome_proc)
        cdp = SimpleCDPClient(ws_url, timeout=timeout)
        cdp.call("Page.enable")
        cdp.call("Runtime.enable")
        cdp.call("Network.enable")
        return chrome_proc, cdp
    except Exception as exc:
        stop_proc(chrome_proc)
        tail = ""
        try:
            lines = stderr_path.read_text(encoding="utf-8", errors="replace").splitlines()
            if lines:
                tail = "\nChromium stderr tail:\n" + "\n".join(lines[-20:])
        except OSError:
            pass
        if tail:
            raise RuntimeError(f"{exc}{tail}") from exc
        raise


def stop_proc(proc: subprocess.Popen[Any] | None) -> None:
    if proc is None:
        return
    proc.terminate()
    try:
        proc.wait(timeout=3)
    except subprocess.TimeoutExpired:
        proc.kill()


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


def dispatch_key(cdp: SimpleCDPClient, key: str, code: str, vk: int) -> None:
    cdp.call("Input.dispatchKeyEvent", {"type": "keyDown", "key": key, "code": code, "windowsVirtualKeyCode": vk})
    cdp.call("Input.dispatchKeyEvent", {"type": "keyUp", "key": key, "code": code, "windowsVirtualKeyCode": vk})


def check_cdp_errors(
    cdp: SimpleCDPClient,
    base_url: str,
    suite_name: str,
    failures: list[str],
    *,
    allow_net_substrings: tuple[str, ...] = (),
) -> list[str]:
    net_errs, js_errs = drain_cdp_errors(cdp, base_url)
    if allow_net_substrings:
        net_errs = [e for e in net_errs if not any(sub in e for sub in allow_net_substrings)]
    out: list[str] = []
    if net_errs:
        out.append(f"network errors: {net_errs}")
    if js_errs:
        out.append(f"js errors: {js_errs}")
    for msg in out:
        failures.append(f"{suite_name}: {msg}")
        print(f"[FAIL] {suite_name:34s} -> {msg}")
    return out
