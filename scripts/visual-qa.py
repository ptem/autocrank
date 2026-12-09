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
            for ex_slug, ex_title, ex_pg in [
                ("lemma-2-1", "Lemma 2.1 (Tate square)", "7"),
                ("prop-3-4", "Proposition 3.4 (Bockstein)", "11"),
                ("cor-4-1", "Corollary 4.1 (Adams collapse)", "14"),
                ("rem-5-2", "Remark 5.2 (Small primes)", "19"),
            ]:
                (ws_dir / "library" / "excerpts" / "ausoni-2009" / f"{ex_slug}.md").write_text(
                    f'+++\ntitle = "{ex_title}"\npages = "{ex_pg}"\npage_start = {ex_pg}\nstatus = "verified"\n+++\n\nVerified statement for {ex_title} ($p \\ge 5$).\n',
                    encoding="utf-8",
                )
            esp_path = ws_dir / "threads" / "spectral-gap" / "cards" / "explicit-small-prime-constant.md"
            esp_txt = esp_path.read_text(encoding="utf-8")
            esp_path.write_text(
                esp_txt.replace(
                    'sources = ["draft-preprint"]',
                    'sources = ["draft-preprint", "ausoni-2009#standing-assumptions", "ausoni-2009#theorem-1-1", "ausoni-2009#lemma-2-1", "ausoni-2009#prop-3-4", "ausoni-2009#cor-4-1", "ausoni-2009#rem-5-2"]',
                ),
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
            ("graph-sources", "/t/spectral-gap/graph", "document.getElementById('cb-sources-btn')?.click(); document.getElementById('cb-zoom-fit')?.click()"),
            ("graph-sources-unfolded", "/t/spectral-gap/graph", "document.getElementById('cb-sources-btn')?.click(); document.querySelector('[data-toggle-stack]')?.click(); document.getElementById('cb-zoom-fit')?.click()"),
            ("graph-pinned", "/t/spectral-gap/graph", "document.getElementById('cb-preview-btn')?.click(); document.querySelector('.cb-node[data-role=\"card\"] .slot-foot')?.click()"),
            ("graph-preview-drawer", "/t/spectral-gap/graph", "document.querySelector('.cb-node[data-role=\"card\"] .slot-foot')?.click()"),
            ("graph-signoff-modal", "/t/spectral-gap/graph", "document.getElementById('cb-signoff-btn')?.click()"),
            ("graph-swarm-modal", "/t/spectral-gap/graph", "document.getElementById('cb-swarm-btn')?.click()"),
            ("graph-all", "/graph", None),
            ("routes-popover", "/t/spectral-gap/routes", "document.querySelector('.wide-page details.pop-wrap')?.setAttribute('open', '')"),
            ("notes-tex", "/t/spectral-gap/notes?file=spectral-gap-draft.tex", None),
            ("library-excerpt", "/library/ausoni-2009/e/theorem-1-1", None),
            ("ledger", "/t/spectral-gap/ledger", None),
            ("stats", "/stats?t=spectral-gap&scope=all", None),
            ("stats-detailed", "/stats?t=spectral-gap&scope=all&detail=full", None),
            ("settings", "/settings?t=spectral-gap&section=local", None),
            ("settings-custom-hex", "/settings?t=spectral-gap&section=local", "document.querySelector('input[name=\"theme\"][value=\"custom\"]')?.click(); document.getElementById('custom-theme-panel')?.scrollIntoView({block:'center'})"),
            ("settings-workspace", "/settings?t=spectral-gap&section=workspace", None),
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
                        time.sleep(0.32 if name in ("graph-preview-drawer", "graph-signoff-modal") else 0.12)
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

                    status_lbl = "PASS" if not page_fail else "FAIL"
                    print(f"[{status_lbl}] {tag:34s} sw={geom.get('sw')}/{geom.get('vw')} sh={geom.get('sh')}/{geom.get('vh')}")
                    if page_fail:
                        for f in page_fail:
                            print(f"       -> {f}")
                            failures.append(f"{tag}: {f}")

                    # Capture PNG screenshots for primary pages (all dark + light 1440 key views)
                    should_snap = (
                        theme == "dark" and name in ("workbench", "workbench-frontier", "graph", "graph-sources", "graph-sources-unfolded", "graph-pinned", "graph-preview-drawer", "graph-signoff-modal", "graph-swarm-modal", "routes-popover", "notes-tex", "library-excerpt", "stats", "stats-detailed", "settings", "settings-custom-hex", "settings-workspace") and vp_name in ("1440x900", "960x900")
                    ) or (theme == "dark" and vp_name == "1120x900" and name in ("workbench-frontier", "graph-pinned", "graph-sources", "graph-preview-drawer", "library-excerpt", "stats", "stats-detailed")) or (theme == "light" and vp_name == "1440x900" and name in ("workbench", "workbench-frontier", "graph-sources", "graph-sources-unfolded", "graph-pinned", "graph-preview-drawer", "graph-signoff-modal", "graph-swarm-modal", "library-excerpt", "stats", "stats-detailed", "settings", "settings-custom-hex", "settings-workspace"))
                    if should_snap:
                        shot = cdp.call("Page.captureScreenshot", {"format": "png"})
                        png_path = out_dir / f"{tag}.png"
                        png_path.write_bytes(base64.b64decode(shot["data"]))
                        captured.append(str(png_path))

        # Capture Balmer theme screenshots (dark + light at 1440x900) for Workbench & Board Sources
        cdp.call(
            "Emulation.setDeviceMetricsOverride",
            {"width": 1440, "height": 900, "deviceScaleFactor": 1, "mobile": False},
        )
        for theme in ("dark", "light"):
            cdp.call(
                "Emulation.setEmulatedMedia",
                {"features": [{"name": "prefers-color-scheme", "value": theme}]},
            )
            for bname, bpath, bjs in [
                ("balmer-workbench", "/t/spectral-gap/c/mixing-time-corollary", "document.documentElement.setAttribute('data-theme','balmer')"),
                ("balmer-graph-sources", "/t/spectral-gap/graph", "document.documentElement.setAttribute('data-theme','balmer'); document.getElementById('cb-sources-btn')?.click(); document.getElementById('cb-zoom-fit')?.click()"),
            ]:
                cdp.call("Page.navigate", {"url": f"{base_url}{bpath}"})
                time.sleep(0.45)
                cdp.call("Runtime.evaluate", {"expression": bjs})
                time.sleep(0.12)
                shot = cdp.call("Page.captureScreenshot", {"format": "png"})
                png_path = out_dir / f"{bname}-1440x900-{theme}.png"
                png_path.write_bytes(base64.b64decode(shot["data"]))
                captured.append(str(png_path))

        # Verify zero CSS !important ghost edges on hidden Layer -1 sources when pinning a card,
        # zero camera jump on Sources/Frontier toggles, default-open empty-state preview drawer persistence,
        # full-width math column, scrollable 5-card source container with real-time live-bending arrows,
        # Shift-peek, HUD hotkeys (F/S/Space), and Layer -1 paper stack unfold!
        cdp.call("Page.navigate", {"url": f"{base_url}/t/spectral-gap/graph"})
        time.sleep(0.45)
        ghost_res = cdp.call(
            "Runtime.evaluate",
            {
                "expression": """(() => {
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
                  const firstEdge = document.querySelector('#cb-stack-edges path[data-from^="src:ausoni-2009#"]');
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
                "returnByValue": True,
            },
        )
        time.sleep(0.35)
        drawer_check = cdp.call(
            "Runtime.evaluate",
            {
                "expression": """(() => {
                  const d = document.getElementById('cb-preview-drawer');
                  const mc = d?.querySelector('.cb-preview-math-col');
                  const firstEdge = document.querySelector('#cb-stack-edges path[data-from^="src:ausoni-2009#"]');
                  return {
                    hasMathCol: !!mc,
                    hasCtxCol: !!d?.querySelector('.cb-preview-ctx-col'),
                    mathFullWidth: mc ? (getComputedStyle(mc).maxWidth === 'none' && mc.getBoundingClientRect().width > window.innerWidth * 0.6) : false,
                    edgeAfter: firstEdge ? firstEdge.getAttribute('d') : '',
                    katexErrs: d?.querySelectorAll('.katex-error').length || 0
                  };
                })()""",
                "returnByValue": True,
            },
        ).get("result", {}).get("value", {})
        gval = ghost_res.get("result", {}).get("value", {})
        edge_bent = bool(gval.get("edgeBefore")) and gval.get("edgeBefore") != drawer_check.get("edgeAfter")
        if (
            not gval.get("noClearBtn")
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
            failures.append(f"board-hud-stacks-drawer: unexpected {gval!r} drawer={drawer_check!r} edge_bent={edge_bent}")
            print(f"[FAIL] board-hud-stacks-drawer            -> {gval!r} drawer={drawer_check!r} edge_bent={edge_bent}")
        else:
            print(f"[PASS] board-hud-stacks-drawer            -> 0 leaked edges, 0 camera jump, default-open full-width drawer, scrollable {gval['frameH']}px stack + live-bending arrows ok")

        # Verify IDE drag-resizable sash + snap-collapse + double-click reset on Workbench via real CDP pointer input
        cdp.call("Page.navigate", {"url": f"{base_url}/t/spectral-gap/c/mixing-time-corollary"})
        time.sleep(0.45)
        sash_box = cdp.call(
            "Runtime.evaluate",
            {
                "expression": """(() => {
                  localStorage.removeItem('autocrank_left_w');
                  const rail = document.querySelector('.left-rail');
                  const sash = document.querySelector('[data-sash="left"]');
                  if (!rail || !sash) return null;
                  const r = sash.getBoundingClientRect();
                  return { w0: Math.round(rail.getBoundingClientRect().width), sx: r.left + r.width / 2, sy: r.top + 120 };
                })()""",
                "returnByValue": True,
            },
        ).get("result", {}).get("value")
        sash_res = {"ok": False}
        if sash_box:
            sx = sash_box["sx"]
            sy = sash_box["sy"]
            # Drag right +64px
            cdp.call("Input.dispatchMouseEvent", {"type": "mousePressed", "x": sx, "y": sy, "button": "left", "buttons": 1, "clickCount": 1})
            cdp.call("Input.dispatchMouseEvent", {"type": "mouseMoved", "x": sx + 64, "y": sy, "buttons": 1})
            cdp.call("Input.dispatchMouseEvent", {"type": "mouseReleased", "x": sx + 64, "y": sy, "button": "left", "buttons": 0, "clickCount": 1})
            time.sleep(0.08)
            w_grow = cdp.call(
                "Runtime.evaluate",
                {"expression": "Math.round(document.querySelector('.left-rail').getBoundingClientRect().width)", "returnByValue": True},
            ).get("result", {}).get("value", 0)
            # Drag far left (<120px) to snap-collapse
            sx2 = sx + 64
            cdp.call("Input.dispatchMouseEvent", {"type": "mousePressed", "x": sx2, "y": sy, "button": "left", "buttons": 1, "clickCount": 1})
            cdp.call("Input.dispatchMouseEvent", {"type": "mouseMoved", "x": 40, "y": sy, "buttons": 1})
            cdp.call("Input.dispatchMouseEvent", {"type": "mouseReleased", "x": 40, "y": sy, "button": "left", "buttons": 0, "clickCount": 1})
            time.sleep(0.08)
            collapsed = cdp.call(
                "Runtime.evaluate",
                {"expression": "document.querySelector('.shell-3col')?.getAttribute('data-hide-left') === '1'", "returnByValue": True},
            ).get("result", {}).get("value", False)
            # Double-click sash to restore & reset
            cdp.call(
                "Runtime.evaluate",
                {"expression": "document.querySelector('[data-sash=\"left\"]')?.dispatchEvent(new MouseEvent('dblclick', { bubbles: true }))"},
            )
            time.sleep(0.08)
            after_reset = cdp.call(
                "Runtime.evaluate",
                {
                    "expression": "({ restored: document.querySelector('.shell-3col')?.getAttribute('data-hide-left') !== '1', wReset: Math.round(document.querySelector('.left-rail').getBoundingClientRect().width) })",
                    "returnByValue": True,
                },
            ).get("result", {}).get("value", {})
            sash_res = {
                "ok": True,
                "w0": sash_box["w0"],
                "wGrow": w_grow,
                "collapsed": collapsed,
                "restored": after_reset.get("restored", False),
                "wReset": after_reset.get("wReset", 0),
            }
        if (
            not sash_res.get("ok")
            or sash_res.get("wGrow", 0) <= sash_res.get("w0", 999) + 30
            or not sash_res.get("collapsed")
            or not sash_res.get("restored")
        ):
            failures.append(f"workbench-sash-drag-collapse: unexpected {sash_res!r}")
            print(f"[FAIL] workbench-sash-drag-collapse       -> {sash_res!r}")
        else:
            print(f"[PASS] workbench-sash-drag-collapse       -> {sash_res['w0']}px -> {sash_res['wGrow']}px -> collapsed -> reset {sash_res['wReset']}px")

        # Verify unified collapsible Library tree status filters (All | Todo | Susp | Clean)
        cdp.call("Page.navigate", {"url": f"{base_url}/library/ausoni-2009/e/theorem-1-1"})
        time.sleep(0.45)
        lib_res = cdp.call(
            "Runtime.evaluate",
            {
                "expression": """(() => {
                  const allCards = document.querySelectorAll('.lib-ex-card').length;
                  document.querySelector('[data-lib-filter="clean"]')?.click();
                  const cleanVis = Array.from(document.querySelectorAll('.lib-ex-card')).filter(el => !el.hidden).length;
                  document.querySelector('[data-lib-filter="todo"]')?.click();
                  const todoVis = Array.from(document.querySelectorAll('.lib-ex-card')).filter(el => !el.hidden).length;
                  document.querySelector('[data-lib-filter="all"]')?.click();
                  const restoredVis = Array.from(document.querySelectorAll('.lib-ex-card')).filter(el => !el.hidden).length;
                  return { allCards, cleanVis, todoVis, restoredVis };
                })()""",
                "returnByValue": True,
            },
        ).get("result", {}).get("value", {})
        if (
            lib_res.get("allCards", 0) < 2
            or lib_res.get("cleanVis", 0) < 1
            or lib_res.get("todoVis", 0) < 1
            or lib_res.get("restoredVis") != lib_res.get("allCards")
        ):
            failures.append(f"library-tree-filters: unexpected {lib_res!r}")
            print(f"[FAIL] library-tree-filters               -> {lib_res!r}")
        else:
            print(f"[PASS] library-tree-filters               -> all={lib_res['allCards']} clean={lib_res['cleanVis']} todo={lib_res['todoVis']}")

        # Verify zero-reload Library excerpt + source switching, persistent PDF iframe, and popstate Back
        cdp.call("Page.navigate", {"url": f"{base_url}/library/ausoni-2009/e/theorem-1-1"})
        time.sleep(0.45)
        cdp.call(
            "Runtime.evaluate",
            {
                "expression": """(() => {
                  window.__navToken = 'lib-alive-1';
                  const f = document.querySelector('#lib-pdf-stage iframe.pdf-frame.is-active');
                  if (f) f.__origFrame = true;
                  document.querySelector('.lib-ex-card[data-lib-source="ausoni-2009"][data-lib-excerpt="standing-assumptions"]')?.click();
                })()"""
            },
        )
        time.sleep(0.45)
        lib_nav1 = cdp.call(
            "Runtime.evaluate",
            {
                "expression": """({
                  token: window.__navToken,
                  path: location.pathname,
                  mode: document.getElementById('lib-pane')?.getAttribute('data-lib-mode'),
                  h1: document.querySelector('#lib-head-slot h1')?.textContent || '',
                  katex: document.querySelectorAll('#lib-left-slot .katex').length,
                  activeEx: document.querySelector('.lib-ex-card.active')?.getAttribute('data-lib-excerpt'),
                  activeFrames: document.querySelectorAll('#lib-pdf-stage iframe.pdf-frame.is-active').length,
                  totalFrames: document.querySelectorAll('#lib-pdf-stage iframe.pdf-frame').length
                })""",
                "returnByValue": True,
            },
        ).get("result", {}).get("value", {})
        # Click source breadcrumb -> full source PDF mode should reuse the already-mounted same-PDF iframe!
        cdp.call(
            "Runtime.evaluate",
            {
                "expression": """(() => {
                  const f = document.querySelector('#lib-pdf-stage iframe.pdf-frame.is-active');
                  if (f) f.__beforeSource = true;
                  document.querySelector('#lib-head-slot .lib-breadcrumb a[href="/library/ausoni-2009"]')?.click();
                })()"""
            },
        )
        time.sleep(0.35)
        lib_nav2 = cdp.call(
            "Runtime.evaluate",
            {
                "expression": """({
                  token: window.__navToken,
                  path: location.pathname,
                  mode: document.getElementById('lib-pane')?.getAttribute('data-lib-mode'),
                  sameIframe: !!(document.querySelector('#lib-pdf-stage iframe.pdf-frame.is-active')?.__beforeSource)
                })""",
                "returnByValue": True,
            },
        ).get("result", {}).get("value", {})
        # Browser Back -> restores excerpt with zero full page reload
        cdp.call("Runtime.evaluate", {"expression": "history.back()"})
        time.sleep(0.35)
        lib_back = cdp.call(
            "Runtime.evaluate",
            {
                "expression": "({ token: window.__navToken, path: location.pathname, mode: document.getElementById('lib-pane')?.getAttribute('data-lib-mode') })",
                "returnByValue": True,
            },
        ).get("result", {}).get("value", {})
        if (
            lib_nav1.get("token") != "lib-alive-1"
            or lib_nav1.get("path") != "/library/ausoni-2009/e/standing-assumptions"
            or lib_nav1.get("activeEx") != "standing-assumptions"
            or lib_nav1.get("katex", 0) < 1
            or lib_nav1.get("activeFrames") != 1
            or lib_nav1.get("totalFrames") != 1
            or lib_nav2.get("token") != "lib-alive-1"
            or lib_nav2.get("mode") != "source"
            or not lib_nav2.get("sameIframe")
            or lib_back.get("token") != "lib-alive-1"
            or lib_back.get("path") != "/library/ausoni-2009/e/standing-assumptions"
        ):
            failures.append(f"library-zero-reload-nav: nav1={lib_nav1!r} nav2={lib_nav2!r} back={lib_back!r}")
            print(f"[FAIL] library-zero-reload-nav            -> nav1={lib_nav1!r} nav2={lib_nav2!r} back={lib_back!r}")
        else:
            print(f"[PASS] library-zero-reload-nav            -> 0 reloads, same-PDF iframe preserved, popstate ok")

        # Verify zero-reload Workbench card switching (left rail + wiki-link/Premises + right-rail sash width + Back)
        cdp.call("Page.navigate", {"url": f"{base_url}/t/spectral-gap/c/mixing-time-corollary"})
        time.sleep(0.45)
        cdp.call(
            "Runtime.evaluate",
            {
                "expression": """(() => {
                  window.__navToken = 'wb-alive-1';
                  setRailWidth('right', 368, false);
                  document.querySelector('.left-rail a.scard[data-card-key="spectral-gap/cheeger-inequality"]')?.click();
                })()"""
            },
        )
        time.sleep(0.35)
        wb_nav1 = cdp.call(
            "Runtime.evaluate",
            {
                "expression": """({
                  token: window.__navToken,
                  path: location.pathname,
                  h1: document.querySelector('#wb-center h1')?.textContent || '',
                  katex: document.querySelectorAll('#wb-center .katex').length,
                  activeKey: document.querySelector('.left-rail a.scard.active')?.getAttribute('data-card-key'),
                  rightW: Math.round(document.getElementById('wb-right')?.getBoundingClientRect().width || 0)
                })""",
                "returnByValue": True,
            },
        ).get("result", {}).get("value", {})
        # Click back via history.back() -> restores mixing-time-corollary with zero reload
        cdp.call("Runtime.evaluate", {"expression": "history.back()"})
        time.sleep(0.35)
        wb_back = cdp.call(
            "Runtime.evaluate",
            {
                "expression": """({
                  token: window.__navToken,
                  path: location.pathname,
                  activeKey: document.querySelector('.left-rail a.scard.active')?.getAttribute('data-card-key'),
                  rightW: Math.round(document.getElementById('wb-right')?.getBoundingClientRect().width || 0)
                })""",
                "returnByValue": True,
            },
        ).get("result", {}).get("value", {})
        if (
            wb_nav1.get("token") != "wb-alive-1"
            or wb_nav1.get("path") != "/t/spectral-gap/c/cheeger-inequality"
            or wb_nav1.get("activeKey") != "spectral-gap/cheeger-inequality"
            or wb_nav1.get("katex", 0) < 1
            or abs(wb_nav1.get("rightW", 0) - 368) > 2
            or wb_back.get("token") != "wb-alive-1"
            or wb_back.get("path") != "/t/spectral-gap/c/mixing-time-corollary"
            or wb_back.get("activeKey") != "spectral-gap/mixing-time-corollary"
            or abs(wb_back.get("rightW", 0) - 368) > 2
        ):
            failures.append(f"workbench-zero-reload-nav: nav1={wb_nav1!r} back={wb_back!r}")
            print(f"[FAIL] workbench-zero-reload-nav          -> nav1={wb_nav1!r} back={wb_back!r}")
        else:
            print(f"[PASS] workbench-zero-reload-nav          -> 0 reloads, right rail {wb_nav1['rightW']}px preserved, popstate ok")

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
