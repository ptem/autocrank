#!/usr/bin/env python3
"""Zero-Node, stdlib-only Chrome DevTools Protocol (CDP) visual & geometry QA for autocrank.

Run inside `nix develop .#qa`:
    python3 ./scripts/visual-qa.py [--out-dir .agents/screenshots] [--url http://127.0.0.1:8765]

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
            self.events.append(msg)

    def drain_events(self, wait_s: float = 0.25) -> list[dict[str, Any]]:
        end = time.monotonic() + wait_s
        orig_timeout = self.sock.gettimeout()
        while True:
            rem = end - time.monotonic()
            if rem <= 0:
                break
            self.sock.settimeout(min(rem, 0.05))
            try:
                raw = self._recv_message()
                self.events.append(json.loads(raw))
            except socket.timeout:
                continue
        self.sock.settimeout(orig_timeout)
        ev = list(self.events)
        self.events.clear()
        return ev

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


def main() -> int:
    parser = argparse.ArgumentParser(description="Headless Chromium visual & geometry QA for autocrank")
    parser.add_argument("--out-dir", default=".agents/screenshots", help="Directory for captured PNGs")
    parser.add_argument("--url", default=None, help="Existing autocrank base URL (default: seed + spawn ephemeral server)")
    args = parser.parse_args()

    repo_root = Path(__file__).resolve().parent.parent
    out_dir = Path(args.out_dir)
    if not out_dir.is_absolute():
        out_dir = repo_root / out_dir
    out_dir.mkdir(parents=True, exist_ok=True)

    chromium_bin = find_chromium()
    tmp_dir = Path(tempfile.mkdtemp(prefix="autocrank-vqa-"))
    server_proc: subprocess.Popen[str] | None = None
    chrome_proc: subprocess.Popen[bytes] | None = None

    try:
        if args.url:
            base_url = args.url.rstrip("/")
        else:
            ws_dir = tmp_dir / "workspace"
            subprocess.run(
                [str(repo_root / "scripts" / "seed-demo.sh"), str(ws_dir)],
                check=True,
                stdout=subprocess.DEVNULL,
            )
            # Seed realistic local run-ledger entries so /stats tests the populated table & KPI strip
            ledger_dir = ws_dir / ".ledger" / "runs"
            ledger_dir.mkdir(parents=True, exist_ok=True)
            demo_runs = [
                {
                    "schema_version": 1,
                    "run_id": "2026-04-09T14-12-00Z-referee-cheeger",
                    "recorded_at": "2026-04-09T14:12:00Z",
                    "task_type": "referee",
                    "role": "referee",
                    "thread": "spectral-gap",
                    "card": "cheeger-lower-bound",
                    "driver": "claude-cli",
                    "model": "claude-opus-4-6",
                    "effort": "high",
                    "harness": "claude-cli-locked",
                    "wall_ms": 18400,
                    "raw_outcome": "PASS",
                    "policy_flags": ["no-cache"],
                    "requests": [
                        {
                            "input_tokens": 21400,
                            "cache_write_tokens": 0,
                            "cache_read_tokens": 0,
                            "output_tokens": 1180,
                        }
                    ],
                },
                {
                    "schema_version": 1,
                    "run_id": "2026-04-09T14-18-30Z-referee-mixing",
                    "recorded_at": "2026-04-09T14:18:30Z",
                    "task_type": "referee",
                    "role": "referee",
                    "thread": "spectral-gap",
                    "card": "mixing-time-corollary",
                    "driver": "codex-cli",
                    "model": "gpt-5.4",
                    "effort": "high",
                    "harness": "codex-cli",
                    "wall_ms": 26100,
                    "raw_outcome": "GAP",
                    "policy_flags": [],
                    "requests": [
                        {
                            "input_tokens": 19200,
                            "cache_write_tokens": 0,
                            "cache_read_tokens": 0,
                            "output_tokens": 1640,
                        }
                    ],
                },
                {
                    "schema_version": 1,
                    "run_id": "2026-04-09T15-04-10Z-cook-mixing",
                    "recorded_at": "2026-04-09T15:04:10Z",
                    "task_type": "cook",
                    "role": "develop",
                    "thread": "spectral-gap",
                    "card": "mixing-time-corollary",
                    "driver": "claude-cli",
                    "model": "claude-sonnet-4-6",
                    "effort": "medium",
                    "harness": "claude-cli",
                    "wall_ms": 48200,
                    "raw_outcome": "ok",
                    "policy_flags": [],
                    "requests": [
                        {
                            "input_tokens": 6400,
                            "cache_write_tokens": 14800,
                            "cache_read_tokens": 86200,
                            "output_tokens": 3920,
                        }
                    ],
                },
            ]
            for run in demo_runs:
                (ledger_dir / f"{run['run_id']}.json").write_text(json.dumps(run, indent=2), encoding="utf-8")
            # Seed shared convention, context excerpt, and mock CLI driver so Board Sources (Shift-peek), Sign-off, Library excerpt meta strip, and Swarm modals are tested visually
            (ws_dir / "conventions.toml").write_text(
                '[symbols.smith_toda]\nsymbol = "$V(1)$"\ndefinition = "Mod-(p, v_1) Smith-Toda complex for prime p >= 5."\nsource_notation = "V(1) in Ausoni 2009 §1"\n',
                encoding="utf-8",
            )
            (ws_dir / "library" / "excerpts" / "ausoni-2009" / "standing-assumptions.md").write_text(
                '+++\ntitle = "Standing Assumptions (§1)"\npages = "2"\npage_start = 2\nstatus = "verified"\nconventions = ["smith_toda"]\n+++\n\nThroughout the paper, $p \\ge 5$ is a fixed prime and $ku$ denotes connective complex $K$-theory.\n',
                encoding="utf-8",
            )
            (ws_dir / "library" / "excerpts" / "ausoni-2009" / "theorem-1-1.md").write_text(
                '+++\ntitle = "Theorem 1.1"\npages = "4-5"\npage_start = 4\nstatus = "ocr_unverified"\ncontext = ["standing-assumptions"]\nconventions = ["smith_toda"]\n+++\n\nLet $p \\ge 5$ be prime and $V(1)$ the Smith-Toda complex. Then $V(1)_* K(ku)$ is a free $P(v_2)$-module on explicitly listed generators.\n\n## Notes\n\nUnhashed notation reminder: hidden from blind referees.\n',
                encoding="utf-8",
            )
            esp_path = ws_dir / "threads" / "spectral-gap" / "cards" / "explicit-small-prime-constant.md"
            esp_txt = esp_path.read_text(encoding="utf-8")
            esp_path.write_text(
                esp_txt.replace('sources = ["draft-preprint"]', 'sources = ["draft-preprint", "ausoni-2009#theorem-1-1"]'),
                encoding="utf-8",
            )
            (ws_dir / "drivers.toml").write_text(
                '[drivers.demo-cli]\nkind = "cli"\ncmd = ["/bin/true"]\nstdin_prompt = true\n',
                encoding="utf-8",
            )
            ac_bin = os.environ.get("AUTOCRANK_BIN", str(repo_root / "target" / "debug" / "autocrank"))
            srv_env = os.environ.copy()
            srv_env["XDG_CONFIG_HOME"] = str(tmp_dir / "xdg-config")
            server_proc = subprocess.Popen(
                [ac_bin, "--root", str(ws_dir), "serve", "--host", "127.0.0.1", "--port", "0"],
                stdout=subprocess.PIPE,
                stderr=subprocess.PIPE,
                text=True,
                env=srv_env,
            )
            assert server_proc.stdout is not None
            line = server_proc.stdout.readline()
            m = re.search(r"http://127\.0\.0\.1:\d+", line)
            if not m:
                raise RuntimeError(f"Failed to parse autocrank serve URL from: {line!r}")
            base_url = m.group(0)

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

        checks = [
            ("workbench", "/t/spectral-gap/c/mixing-time-corollary", None),
            ("workbench-frontier", "/t/spectral-gap?filter=frontier", None),
            ("graph", "/t/spectral-gap/graph", None),
            ("graph-sources", "/t/spectral-gap/graph", "document.getElementById('cb-sources-btn')?.click()"),
            ("graph-pinned", "/t/spectral-gap/graph", "document.querySelector('.cb-node[data-role=\"card\"] .cb-node-foot')?.click()"),
            ("graph-signoff-modal", "/t/spectral-gap/graph", "document.getElementById('cb-signoff-btn')?.click(); document.getElementById('cb-signoff-all-btn')?.click()"),
            ("graph-swarm-modal", "/t/spectral-gap/graph", "document.getElementById('cb-swarm-btn')?.click()"),
            ("graph-all", "/graph", None),
            ("routes-popover", "/t/spectral-gap/routes", "document.querySelector('.wide-page details.pop-wrap')?.setAttribute('open', '')"),
            ("notes-tex", "/t/spectral-gap/notes?file=spectral-gap-draft.tex", None),
            ("library-excerpt", "/library/ausoni-2009/e/theorem-1-1", None),
            ("ledger", "/t/spectral-gap/ledger", None),
            ("stats", "/stats?t=spectral-gap&scope=all", None),
            ("stats-detailed", "/stats?t=spectral-gap&scope=all&detail=full", None),
            ("settings", "/settings?t=spectral-gap&section=local", None),
        ]
        viewports = [
            ("1440x900", 1440, 900),
            ("1120x900", 1120, 900),
            ("960x900", 960, 900),
        ]
        themes = ["dark", "light"]

        failures: list[str] = []
        captured: list[str] = []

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
                for name, path, after_js in checks:
                    cdp.events.clear()
                    cdp.call("Page.navigate", {"url": f"{base_url}{path}"})
                    # Wait briefly for DOMContentLoaded + KaTeX auto-render
                    time.sleep(0.45)
                    if after_js:
                        cdp.call("Runtime.evaluate", {"expression": after_js})
                        time.sleep(0.1)
                    events = cdp.drain_events(0.15)

                    net_errors = []
                    js_errors = []
                    for ev in events:
                        method = ev.get("method")
                        params = ev.get("params", {})
                        if method == "Network.responseReceived":
                            resp = params.get("response", {})
                            st = resp.get("status", 0)
                            u = resp.get("url", "")
                            if st >= 400 and u.startswith(base_url):
                                net_errors.append(f"HTTP {st} {u}")
                        elif method == "Runtime.exceptionThrown":
                            desc = params.get("exceptionDetails", {}).get("text", "JS exception")
                            js_errors.append(desc)

                    eval_res = cdp.call(
                        "Runtime.evaluate",
                        {"expression": GEOMETRY_JS, "returnByValue": True},
                    )
                    geom = eval_res.get("result", {}).get("value", {})

                    tag = f"{name}-{vp_name}-{theme}"
                    page_fail = []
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
                    if geom.get("katexErrors"):
                        page_fail.append(f"katex errors: {geom['katexErrors']}")
                    if net_errors:
                        page_fail.append(f"network errors: {net_errors}")
                    if js_errors:
                        page_fail.append(f"js errors: {js_errors}")

                    status_lbl = "PASS" if not page_fail else "FAIL"
                    print(f"[{status_lbl}] {tag:34s} sw={geom.get('sw')}/{geom.get('vw')} sh={geom.get('sh')}/{geom.get('vh')}")
                    if page_fail:
                        for f in page_fail:
                            print(f"       -> {f}")
                            failures.append(f"{tag}: {f}")

                    # Capture PNG screenshots for primary pages (all dark + light 1440 workbench/routes)
                    should_snap = (
                        theme == "dark" and name in ("workbench", "workbench-frontier", "graph", "graph-sources", "graph-pinned", "graph-signoff-modal", "graph-swarm-modal", "routes-popover", "notes-tex", "library-excerpt", "stats", "stats-detailed", "settings") and vp_name in ("1440x900", "960x900")
                    ) or (theme == "dark" and vp_name == "1120x900" and name in ("workbench-frontier", "graph-pinned", "graph-sources", "library-excerpt", "stats", "stats-detailed")) or (theme == "light" and vp_name == "1440x900" and name in ("workbench-frontier", "graph-sources", "graph-pinned", "graph-signoff-modal", "graph-swarm-modal", "library-excerpt", "stats", "stats-detailed", "settings"))
                    if should_snap:
                        shot = cdp.call("Page.captureScreenshot", {"format": "png"})
                        png_path = out_dir / f"{tag}.png"
                        png_path.write_bytes(base64.b64decode(shot["data"]))
                        captured.append(str(png_path))

        # Verify zero CSS !important ghost edges on hidden Layer -1 sources when pinning a card,
        # AND verify Shift-peek fades sources in smoothly!
        cdp.call("Page.navigate", {"url": f"{base_url}/t/spectral-gap/graph"})
        time.sleep(0.45)
        ghost_res = cdp.call(
            "Runtime.evaluate",
            {
                "expression": """(() => {
                  const card = document.querySelector('.cb-node[data-role="card"] .cb-node-foot');
                  if (card) card.click();
                  const hiddenSrcEdges = Array.from(document.querySelectorAll('.cb-edge.edge-source:not(.edge-suspect-source)'));
                  const leaked = hiddenSrcEdges.filter(el => parseFloat(getComputedStyle(el).opacity) > 0.01).length;
                  document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Shift', bubbles: true }));
                  const peekAttr = document.getElementById('cb-viewport')?.getAttribute('data-peek-sources');
                  document.dispatchEvent(new KeyboardEvent('keyup', { key: 'Shift', bubbles: true }));
                  return { total: hiddenSrcEdges.length, leaked, peekAttr };
                })()""",
                "returnByValue": True,
            },
        )
        gval = ghost_res.get("result", {}).get("value", {})
        if gval.get("total", 0) == 0 or gval.get("leaked", 1) != 0 or gval.get("peekAttr") != "1":
            failures.append(f"board-sources-ghost-and-peek: unexpected {gval!r}")
            print(f"[FAIL] board-sources-ghost-and-peek       -> {gval!r}")
        else:
            print(f"[PASS] board-sources-ghost-and-peek       -> {gval['total']} hidden source edges at opacity=0, Shift peek=1")

        # Verify 1-click card title navigation on Crank Board navigates directly to Workbench
        cdp.call("Page.navigate", {"url": f"{base_url}/t/spectral-gap/graph"})
        time.sleep(0.45)
        cdp.call(
            "Runtime.evaluate",
            {"expression": "document.querySelector('.cb-node[data-role=\"card\"] a.cb-card-link')?.click()"},
        )
        time.sleep(0.45)
        nav_res = cdp.call(
            "Runtime.evaluate",
            {"expression": "window.location.pathname", "returnByValue": True},
        )
        nav_path = nav_res.get("result", {}).get("value", "")
        if not nav_path.startswith("/t/spectral-gap/c/"):
            failures.append(f"board-title-1click: expected /t/spectral-gap/c/*, stayed on {nav_path!r}")
            print(f"[FAIL] board-title-1click -> stayed on {nav_path!r}")
        else:
            print(f"[PASS] board-title-1click                 -> {nav_path}")

        cdp.close()
        print(f"\nCaptured {len(captured)} screenshot(s) in {out_dir}")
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
