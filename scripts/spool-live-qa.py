#!/usr/bin/env python3
"""Live headless Chromium QA sweep for any `.spool` reference pack.

Mounts the target `.spool` into an isolated `/tmp` workspace with isolated
`XDG_DATA_HOME`, `XDG_STATE_HOME`, `XDG_CONFIG_HOME`, and Chromium profile
directories (leaving host stores and repositories untouched), boots an
ephemeral `autocrank serve --read-only`, and verifies real KaTeX rendering,
scope symbols, diagrams, JS console, and HTTP responses.

Usage:
    direnv exec . python3 ./scripts/spool-live-qa.py path/to/pack.spool
    direnv exec . python3 ./scripts/spool-live-qa.py path/to/pack.spool --sample 40 --out /tmp/shots
    direnv exec . python3 ./scripts/spool-live-qa.py path/to/pack.spool --all --themes dark
"""

from __future__ import annotations

import argparse
import base64
import hashlib
import os
import random
import shutil
import sqlite3
import subprocess
import sys
import tempfile
import time
import urllib.parse
import urllib.request
from pathlib import Path
from typing import Any

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))

from qa.cdp import (  # noqa: E402
    SimpleCDPClient,
    check_cdp_errors,
    eval_js,
    find_chromium,
    find_free_port,
    launch_chromium,
    navigate_and_wait,
    stop_proc,
    wait_raf_settled,
    wait_until,
)


def resolve_autocrank_bin(explicit: str | None) -> Path:
    if explicit:
        p = Path(explicit).expanduser().resolve()
        if not p.is_file():
            raise SystemExit(f"autocrank binary not found: {p}")
        return p
    for cand in (ROOT / "target" / "release" / "autocrank", ROOT / "target" / "debug" / "autocrank"):
        if cand.is_file():
            return cand
    found = shutil.which("autocrank")
    if found:
        return Path(found)
    raise SystemExit("No autocrank binary found (build target/debug/autocrank or pass --autocrank).")


def sha256_file(path: Path) -> str:
    h = hashlib.sha256()
    with path.open("rb") as fh:
        for chunk in iter(lambda: fh.read(1 << 20), b""):
            h.update(chunk)
    return h.hexdigest()


def read_spool_targets(spool_path: Path, sample: int, all_items: bool, seed: int) -> tuple[str, list[str], int]:
    encoded_path = urllib.parse.quote(os.path.abspath(str(spool_path)), safe="/")
    conn = sqlite3.connect(f"file:{encoded_path}?mode=ro&immutable=1", uri=True)
    try:
        conn.execute("PRAGMA query_only = ON")
        conn.execute("PRAGMA trusted_schema = OFF")
        row = conn.execute("SELECT value FROM manifest WHERE key = 'name' LIMIT 1").fetchone()
        pack_name = str(row[0]) if row and row[0] else spool_path.stem
        item_ids = [
            str(r[0])
            for r in conn.execute("SELECT id FROM items WHERE exported = 1 ORDER BY id").fetchall()
        ]
        sym_count = int(conn.execute("SELECT COUNT(*) FROM scope_symbols").fetchone()[0])
    finally:
        conn.close()
    if all_items or sample <= 0 or len(item_ids) <= sample:
        chosen = item_ids
    else:
        rng = random.Random(seed)
        chosen = sorted(rng.sample(item_ids, sample))
    return pack_name, chosen, sym_count


def wait_server_ready(
    base_url: str,
    proc: subprocess.Popen[bytes],
    log_path: Path,
    timeout: float = 15.0,
) -> None:
    opener = urllib.request.build_opener(urllib.request.ProxyHandler({}))
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        if proc.poll() is not None:
            tail = log_path.read_text(encoding="utf-8", errors="replace")[-1000:] if log_path.is_file() else ""
            raise RuntimeError(f"autocrank serve exited early with rc={proc.returncode}:\n{tail}")
        try:
            with opener.open(f"{base_url}/library", timeout=1.0) as resp:
                if resp.status == 200:
                    return
        except OSError:
            time.sleep(0.1)
    tail = log_path.read_text(encoding="utf-8", errors="replace")[-1000:] if log_path.is_file() else ""
    raise RuntimeError(f"Timed out waiting for autocrank serve at {base_url}:\n{tail}")


def set_viewport_and_theme(cdp: SimpleCDPClient, width: int, height: int, theme: str) -> None:
    cdp.call(
        "Emulation.setDeviceMetricsOverride",
        {"width": width, "height": height, "deviceScaleFactor": 1, "mobile": False},
    )
    cdp.call(
        "Emulation.setEmulatedMedia",
        {"features": [{"name": "prefers-color-scheme", "value": theme}]},
    )


def capture_png(cdp: SimpleCDPClient, out_path: Path) -> None:
    out_path.parent.mkdir(parents=True, exist_ok=True)
    shot = cdp.call("Page.captureScreenshot", {"format": "png"})
    out_path.write_bytes(base64.b64decode(shot["data"]))


def inspect_detail_pane(cdp: SimpleCDPClient) -> dict[str, Any]:
    return eval_js(
        cdp,
        """(() => {
            const head = document.querySelector('#lib-spools-detail .lib-spool-detail-head');
            const errEl = document.querySelector('#lib-spools-detail .lib-spools-empty.t-err');
            const katexErrors = Array.from(document.querySelectorAll('.katex-error'))
              .map(e => (e.textContent || '').trim()).filter(Boolean);
            const katexCount = document.querySelectorAll('#lib-spools-detail .katex').length;
            const diagCount = document.querySelectorAll('#lib-spools-detail .ac-cd-wrap').length;
            const overflowX = document.documentElement.scrollWidth > window.innerWidth + 1;
            return {
                hasDetail: Boolean(head),
                errorText: errEl ? (errEl.textContent || '').trim() : '',
                katexErrors,
                katexCount,
                diagCount,
                overflowX,
            };
        })()""",
        return_by_value=True,
    )


def main() -> int:
    ap = argparse.ArgumentParser(description="Live Chromium KaTeX & UI sweep for a .spool pack")
    ap.add_argument("spool", help="Path to the .spool file to inspect")
    ap.add_argument("--sample", type=int, default=30, help="Number of exported items to sweep (default: 30)")
    ap.add_argument("--all", action="store_true", dest="all_items", help="Sweep every exported item")
    ap.add_argument("--seed", type=int, default=7, help="Deterministic sampling seed (default: 7)")
    ap.add_argument("--mount", default="", help="Mount name override (defaults to manifest name)")
    ap.add_argument("--out", default="", help="Optional directory to save 1728x1080 PNG screenshots")
    ap.add_argument("--themes", default="dark", help="Comma-separated themes for screenshots: dark,light")
    ap.add_argument("--max-shots", type=int, default=6, help="Max item screenshots per theme (default: 6)")
    ap.add_argument("--autocrank", default="", help="Explicit path to autocrank binary")
    args = ap.parse_args()

    spool_path = Path(args.spool).expanduser().resolve()
    if not spool_path.is_file():
        print(f"[FAIL] spool file not found: {spool_path}", file=sys.stderr)
        return 2

    ac_bin = resolve_autocrank_bin(args.autocrank or None)
    chromium_bin = find_chromium()
    pack_name, chosen_ids, sym_count = read_spool_targets(
        spool_path, args.sample, args.all_items, args.seed
    )
    mount = args.mount.strip() or pack_name
    themes = [t.strip() for t in args.themes.split(",") if t.strip() in ("dark", "light")] or ["dark"]
    out_dir = Path(args.out).expanduser().resolve() if args.out else None

    print(
        f"==> spool-live-qa: {spool_path.name} ({spool_path.stat().st_size} bytes, "
        f"sha256={sha256_file(spool_path)[:16]}..., mount=@{mount}, "
        f"sweeping {len(chosen_ids)} item(s), {sym_count} scope symbol(s))"
    )

    tmp_root = Path(tempfile.mkdtemp(prefix="autocrank-spool-qa-"))
    server_proc: subprocess.Popen[bytes] | None = None
    chrome_proc: subprocess.Popen[bytes] | None = None
    failures: list[str] = []
    try:
        ws_dir = tmp_root / "ws"
        ws_dir.mkdir()
        env = os.environ.copy()
        for override_var in ("AUTOCRANK_SPOOL_DIR", "AUTOCRANK_CONFIG_DIR"):
            env.pop(override_var, None)
        for var, sub in (
            ("XDG_DATA_HOME", "xdg-data"),
            ("XDG_STATE_HOME", "xdg-state"),
            ("XDG_CONFIG_HOME", "xdg-config"),
        ):
            d = tmp_root / sub
            d.mkdir(parents=True, exist_ok=True)
            env[var] = str(d)
        if (ROOT / "assets").is_dir():
            env["AUTOCRANK_DEV_ASSETS"] = str(ROOT / "assets")

        for cmd in (
            [str(ac_bin), "init", str(ws_dir), "--name", "spool-qa", "--no-git", "--no-nix"],
            [str(ac_bin), "--root", str(ws_dir), "spool", "add", str(spool_path), "--as", mount],
        ):
            res = subprocess.run(
                cmd,
                env=env,
                stdout=subprocess.DEVNULL,
                stderr=subprocess.PIPE,
                text=True,
            )
            if res.returncode != 0:
                raise RuntimeError(
                    f"Command {' '.join(cmd)} failed (rc={res.returncode}): {res.stderr.strip()}"
                )

        port = find_free_port()
        base_url = f"http://127.0.0.1:{port}"
        srv_log_path = tmp_root / "serve.log"
        srv_log = srv_log_path.open("wb")
        try:
            server_proc = subprocess.Popen(
                [str(ac_bin), "--root", str(ws_dir), "serve", "--read-only", "--port", str(port)],
                env=env,
                stdout=srv_log,
                stderr=srv_log,
            )
        finally:
            srv_log.close()
        wait_server_ready(base_url, server_proc, srv_log_path)

        chrome_proc, cdp = launch_chromium(chromium_bin, tmp_root / "chrome-profile")
        set_viewport_and_theme(cdp, 1728, 1080, themes[0])

        # 1. Check Spools index & scope symbols
        idx_url = f"{base_url}/library?tab=spools&spool={urllib.parse.quote(mount)}"
        navigate_and_wait(cdp, idx_url, timeout=10.0)
        wait_until(cdp, "document.querySelector('#lib-spools-results') !== null", timeout=5.0)
        wait_raf_settled(cdp, frames=2)
        check_cdp_errors(cdp, base_url, "spools-index", failures)
        idx_katex_errs = eval_js(
            cdp,
            "Array.from(document.querySelectorAll('.katex-error')).map(e => e.textContent.trim())",
            return_by_value=True,
        )
        if idx_katex_errs:
            failures.append(f"spools-index: katex errors: {idx_katex_errs[:5]}")
        if out_dir is not None:
            for th in themes:
                set_viewport_and_theme(cdp, 1728, 1080, th)
                wait_raf_settled(cdp, frames=2)
                capture_png(cdp, out_dir / f"00-spools-index-1728x1080-{th}.png")
            set_viewport_and_theme(cdp, 1728, 1080, themes[0])

        # 2. Sweep items (reset Chromium history every 35 loads to avoid its 50-entry cap)
        katex_total = 0
        diag_total = 0
        for idx, item_id in enumerate(chosen_ids):
            if idx > 0 and idx % 35 == 0:
                cdp.call("Page.resetNavigationHistory")
            url = f"{base_url}/library/@{urllib.parse.quote(mount)}/{urllib.parse.quote(item_id, safe='')}"
            navigate_and_wait(cdp, url, timeout=10.0)
            wait_until(
                cdp,
                "document.querySelector('#lib-spools-detail .lib-spool-detail-head, #lib-spools-detail .lib-spools-empty.t-err') !== null",
                timeout=8.0,
            )
            wait_raf_settled(cdp, frames=2)
            check_cdp_errors(cdp, base_url, f"item:{item_id}", failures)
            info = inspect_detail_pane(cdp)
            katex_total += int(info.get("katexCount", 0))
            diag_total += int(info.get("diagCount", 0))
            if info.get("errorText"):
                failures.append(f"item:{item_id}: load error: {info['errorText']}")
            elif not info.get("hasDetail"):
                failures.append(f"item:{item_id}: detail header did not render")
            if info.get("katexErrors"):
                failures.append(f"item:{item_id}: katex errors: {info['katexErrors'][:4]}")
            if info.get("overflowX"):
                failures.append(f"item:{item_id}: horizontal overflow at 1728x1080")
            if out_dir is not None and idx < args.max_shots:
                safe_id = "".join(c if c.isalnum() or c in "-_" else "_" for c in item_id)[:48]
                for th in themes:
                    set_viewport_and_theme(cdp, 1728, 1080, th)
                    wait_raf_settled(cdp, frames=2)
                    capture_png(cdp, out_dir / f"{idx + 1:02d}-{safe_id}-1728x1080-{th}.png")
                set_viewport_and_theme(cdp, 1728, 1080, themes[0])

        if failures:
            print(f"[FAIL] {len(failures)} issue(s) across {len(chosen_ids)} item(s):")
            for msg in failures[:25]:
                print(f"  - {msg}")
            return 1
        print(
            f"[PASS] swept {len(chosen_ids)} item(s) cleanly "
            f"(katex_nodes={katex_total}, diagrams={diag_total}, katex_errors=0, console/http_errors=0)"
        )
        if out_dir is not None:
            print(f"  screenshots saved to: {out_dir}")
        return 0
    finally:
        stop_proc(chrome_proc)
        stop_proc(server_proc)
        shutil.rmtree(tmp_root, ignore_errors=True)


if __name__ == "__main__":
    raise SystemExit(main())
