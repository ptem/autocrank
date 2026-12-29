"""Browser geometry measurement, binary resolution, and isolated server harness."""

from __future__ import annotations

import os
import re
import shutil
import subprocess
import sys
import time
from pathlib import Path
from typing import Any

from qa.cdp import (
    JSEvalError,
    SimpleCDPClient,
    drain_cdp_errors,
    eval_js,
    navigate_and_wait,
    stop_proc,
    wait_raf_settled,
    wait_until,
)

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
    '.settings-cap-ctrl',
    '.cb-modal-row-actions',
    '.lib-header-left',
    '.lib-header-right',
    '.lib-sub-controls',
    '.lib-spool-trail',
    '.ms-center-controls'
  ];
  for (const sel of barSelectors) {
    for (const bar of document.querySelectorAll(sel)) {
      const br = bar.getBoundingClientRect();
      if (br.width <= 0 || br.height <= 0) continue;
      const hs = [];
      for (const el of bar.querySelectorAll(':scope > button, :scope > .btn, :scope > select, :scope > .seg, :scope > .ms-seg, :scope > .lib-search-wrap > input, :scope > input:not([type="checkbox"]):not([type="radio"]):not([type="color"]):not([type="hidden"]), :scope > .cb-hud-zoom')) {
        if (el.classList.contains('cb-modal-close')) continue;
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
  // Check zero wrapping in 3-slot headers & footers
  let slotWraps = 0;
  for (const sl of document.querySelectorAll('.slot-top, .slot-foot')) {
    const r = sl.getBoundingClientRect();
    if (r.width <= 0 || r.height <= 0) continue;
    if (r.height > 24 || sl.scrollHeight > sl.clientHeight + 3) slotWraps++;
  }
  // Check Board footer chevron does not collide with legend items
  let chevOverlap = false;
  const chev = document.getElementById('cb-preview-btn');
  const legendItems = document.querySelector('#cb-insp-legend:not([hidden]) .cb-legend-items');
  if (chev && legendItems) {
    const cr = chev.getBoundingClientRect();
    const lr = legendItems.getBoundingClientRect();
    if (cr.width > 0 && lr.width > 0 && cr.right > lr.left + 1 && cr.left < lr.right - 1 && cr.bottom > lr.top + 1 && cr.top < lr.bottom - 1) {
      chevOverlap = true;
    }
  }
  // Check desktop Publication gates side pane reflows instead of overlaying #ms-center
  let gatesOverlap = false;
  const msCenter = document.getElementById('ms-center');
  const msRight = document.querySelector('#ms-right:not([hidden])');
  if (vw > 1024 && msCenter && msRight) {
    const cr = msCenter.getBoundingClientRect();
    const rr = msRight.getBoundingClientRect();
    if (rr.width > 0 && cr.width > 0 && cr.right > rr.left + 2) gatesOverlap = true;
  }
  // Check visible <select> controls never overflow their immediate parent or form card
  const selectOverflows = [];
  for (const sel of document.querySelectorAll('select')) {
    const sr = sel.getBoundingClientRect();
    if (sr.width <= 0 || sr.height <= 0) continue;
    const host = sel.closest('dialog, .ms-empty-card, .settings-panel, .form-stack') || sel.parentElement;
    if (host) {
      const hr = host.getBoundingClientRect();
      if (hr.width > 0 && sr.right > hr.right + 2) {
        selectOverflows.push({ name: sel.name || sel.id || 'select', diff: Math.round(sr.right - hr.right) });
      }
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
    heightDrifts,
    slotWraps,
    chevOverlap,
    gatesOverlap,
    selectOverflows,
    katexErrors
  };
})()
"""


def resolve_and_ensure_binary(
    repo_root: Path,
    explicit_bin: str | Path | None = None,
    *,
    no_build: bool = False,
    include_assets: bool = True,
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
        watch_dirs = (repo_root / "src", repo_root / "assets") if include_assets else (repo_root / "src",)
        for d in watch_dirs:
            if d.is_dir():
                watch_files.append(d)
                watch_files.extend(d.rglob("*"))
        if any(p.exists() and p.stat().st_mtime > bin_mtime for p in watch_files):
            needs_build = True
    if needs_build:
        print("Building target/debug/autocrank (stale or missing)...")
        cmd = ["cargo", "build", "--offline", "--manifest-path", str(repo_root / "Cargo.toml"), "--bin", "autocrank"]
        if not os.environ.get("IN_NIX_SHELL") and (repo_root / ".direnv").is_dir() and shutil.which("direnv"):
            cmd = ["direnv", "exec", str(repo_root), *cmd]
        subprocess.run(cmd, cwd=str(repo_root), check=True)
    return bin_path


def verify_view(
    cdp: SimpleCDPClient,
    base_url: str,
    url_path: str,
    *,
    after_js: str | None = None,
    ready_js: str | None = None,
    pre_capture_js: str | None = None,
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
            cdp.events.clear()
        try:
            eval_js(cdp, after_js, return_by_value=False)
            if expect_navigation:
                nav_loaded = cdp.wait_for_event("Page.loadEventFired", timeout=load_timeout)
                if not nav_loaded:
                    eval_errors.append("post-action Page.loadEventFired timed out")
                wait_until(
                    cdp,
                    "document.getAnimations({ subtree: true }).every(a => a.playState !== 'running' || !(a.effect && a.effect.pseudoElement && a.effect.pseudoElement.startsWith('::view-transition')))",
                    timeout=1.5,
                )
                wait_raf_settled(cdp, frames=2)
            if ready_js:
                ready_ok = wait_until(cdp, ready_js, timeout=ready_timeout)
            else:
                wait_raf_settled(cdp, frames=2)
        except JSEvalError as exc:
            eval_errors.append(f"after_js/ready_js {exc}")
    elif ready_js:
        try:
            ready_ok = wait_until(cdp, ready_js, timeout=ready_timeout)
        except JSEvalError as exc:
            eval_errors.append(f"ready_js {exc}")

    if extra_wait_s > 0:
        time.sleep(extra_wait_s)
        wait_raf_settled(cdp, frames=2)

    if pre_capture_js:
        try:
            eval_js(cdp, pre_capture_js, return_by_value=False)
            wait_raf_settled(cdp, frames=1)
        except JSEvalError as exc:
            eval_errors.append(f"pre_capture_js {exc}")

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
    if geom.get("slotWraps", 0) > 0:
        page_fail.append(f"slot header/footer wrapped ({geom['slotWraps']})")
    if geom.get("chevOverlap"):
        page_fail.append("Board footer chevron overlaps legend items")
    if geom.get("gatesOverlap"):
        page_fail.append("Manuscript Publication gates pane overlays #ms-center on desktop")
    if geom.get("selectOverflows"):
        page_fail.append(f"select control overflow: {geom['selectOverflows']}")
    if geom.get("katexErrors"):
        page_fail.append(f"katex errors: {geom['katexErrors']}")
    if net_errors:
        page_fail.append(f"network errors: {net_errors}")
    if js_errors:
        page_fail.append(f"js errors: {js_errors}")
    return geom, page_fail


_BWRAP_SANDBOX_OK: bool | None = None


def _bwrap_can_sandbox() -> bool:
    """Return True when Linux `bwrap` can create the isolated Lab script namespace."""
    global _BWRAP_SANDBOX_OK
    if _BWRAP_SANDBOX_OK is not None:
        return _BWRAP_SANDBOX_OK
    bwrap = shutil.which("bwrap")
    if not bwrap or not sys.platform.startswith("linux"):
        _BWRAP_SANDBOX_OK = False
        return False
    try:
        res = subprocess.run(
            [
                bwrap,
                "--unshare-net", "--unshare-pid", "--unshare-ipc", "--unshare-uts",
                "--unshare-cgroup-try", "--die-with-parent", "--new-session",
                "--cap-drop", "ALL", "--ro-bind", "/", "/", "--dev", "/dev",
                "--proc", "/proc", "--tmpfs", "/tmp", "--", "/bin/sh", "-c", ":",
            ],
            stdin=subprocess.DEVNULL,
            stdout=subprocess.DEVNULL,
            stderr=subprocess.DEVNULL,
            check=False,
            timeout=5,
        )
        _BWRAP_SANDBOX_OK = res.returncode == 0
    except (OSError, subprocess.SubprocessError):
        _BWRAP_SANDBOX_OK = False
    return _BWRAP_SANDBOX_OK


def build_isolated_env(repo_root: Path, tmp_dir: Path) -> dict[str, str]:
    """Isolate an ephemeral autocrank server from host HOME, API keys, and real agent CLIs."""
    qa_home = tmp_dir / "home"
    qa_home.mkdir(parents=True, exist_ok=True)
    qa_bin = tmp_dir / "qa-bin"
    qa_bin.mkdir(parents=True, exist_ok=True)
    for tool in (
        "git", "sh", "bash", "cat", "dirname", "basename", "readlink",
        "sleep", "env", "python3", "pdftoppm", "pdfinfo", "pdftotext",
        "lean", "lake", "bwrap",
    ):
        resolved = shutil.which(tool)
        if resolved and not (qa_bin / tool).exists():
            (qa_bin / tool).symlink_to(resolved)
    xdg_cfg = tmp_dir / "xdg-config"
    if not _bwrap_can_sandbox():
        ac_cfg = xdg_cfg / "autocrank" / "settings.toml"
        if not ac_cfg.exists():
            ac_cfg.parent.mkdir(parents=True, exist_ok=True)
            ac_cfg.write_text("allow_unsandboxed_lab_scripts = true\n", encoding="utf-8")
    shim_dir = repo_root / "tests" / "fixtures" / "cli-shims"
    from qa.fixtures.common import hermetic_xdg_data_dir

    srv_env = os.environ.copy()
    srv_env["HOME"] = str(qa_home)
    srv_env["XDG_CONFIG_HOME"] = str(xdg_cfg)
    srv_env["XDG_STATE_HOME"] = str(tmp_dir / "xdg-state")
    srv_env["XDG_CACHE_HOME"] = str(tmp_dir / "xdg-cache")
    srv_env["XDG_DATA_HOME"] = str(hermetic_xdg_data_dir())
    srv_env["PATH"] = f"{shim_dir}{os.pathsep}{qa_bin}"
    for k in (
        "ANTHROPIC_API_KEY", "OPENAI_API_KEY", "GEMINI_API_KEY",
        "CLAUDECODE", "CLAUDE_CODE_ENTRYPOINT", "CODEX_CI",
        "ANTIGRAVITY_AGENT", "AGY_ACCOUNT",
        "AUTOCRANK_CONFIG_DIR", "AUTOCRANK_STATE_DIR", "AUTOCRANK_OFFLINE",
        "AUTOCRANK_SHIM_SCENARIO", "AUTOCRANK_SHIM_LOG", "AUTOCRANK_SPOOL_DIR",
    ):
        srv_env.pop(k, None)
    return srv_env


def start_isolated_server(
    ac_bin: str | Path,
    ws_dir: Path,
    repo_root: Path,
    tmp_dir: Path,
    *,
    dev_assets: bool = True,
) -> tuple[subprocess.Popen[str], str]:
    tmp_dir.mkdir(parents=True, exist_ok=True)
    srv_env = build_isolated_env(repo_root, tmp_dir)
    if dev_assets:
        assets_dir = repo_root / "assets"
        if assets_dir.is_dir():
            srv_env["AUTOCRANK_DEV_ASSETS"] = str(assets_dir)
    stdout_log = tmp_dir / "serve.stdout.log"
    stderr_log = tmp_dir / "serve.stderr.log"
    # Write stdout/stderr to files rather than unread PIPEs so >64 KB of server output never blocks.
    with stdout_log.open("w", encoding="utf-8") as out_fh, stderr_log.open(
        "w", encoding="utf-8"
    ) as err_fh:
        proc = subprocess.Popen(
            [str(ac_bin), "--root", str(ws_dir), "serve", "--host", "127.0.0.1", "--port", "0"],
            stdout=out_fh,
            stderr=err_fh,
            text=True,
            env=srv_env,
        )
    deadline = time.monotonic() + 15.0
    while time.monotonic() < deadline:
        if stdout_log.exists():
            text = stdout_log.read_text(encoding="utf-8", errors="replace")
            m = re.search(r"http://127\.0\.0\.1:\d+", text)
            if m:
                return proc, m.group(0)
        if proc.poll() is not None:
            break
        time.sleep(0.05)
    if proc.poll() is None:
        stop_proc(proc)
    out_text = stdout_log.read_text(encoding="utf-8", errors="replace") if stdout_log.exists() else ""
    err_text = stderr_log.read_text(encoding="utf-8", errors="replace") if stderr_log.exists() else ""
    raise RuntimeError(
        f"Failed to parse autocrank serve URL from stdout: {out_text!r}\nstderr: {err_text}"
    )
