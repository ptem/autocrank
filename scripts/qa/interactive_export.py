"""Read-only browser interactive suites 7, 8, 8b, and 9 (Board open, file:// export, 760px a11y)."""

from __future__ import annotations

import re
import subprocess
from pathlib import Path

from qa.cdp import (
    SimpleCDPClient,
    drain_cdp_errors,
    eval_js,
    navigate_and_wait,
    wait_raf_settled,
    wait_until,
)
from qa.interactive_library import check_library_static_export


def _check_errors(
    cdp: SimpleCDPClient,
    base_url: str,
    suite_name: str,
    failures: list[str],
) -> list[str]:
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


def run_export_and_a11y_suites(
    cdp: SimpleCDPClient,
    base_url: str,
    ws_dir: Path | None,
    ac_bin: str | None,
    tmp_dir: Path,
    failures: list[str],
) -> None:
    """Run read-only interactive Suites 7, 8, 8b, and 9."""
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
    # 7b. Clicking "Open card ->" (#cb-insp-open) opens the floating Card Modal in place without navigating.
    eval_js(cdp, "document.getElementById('cb-insp-open')?.click()", return_by_value=False)
    board_modal_open = wait_until(
        cdp,
        "document.getElementById('card-modal')?.open && !!document.querySelector('#card-modal [data-cm-card]')",
        timeout=4.0,
    )
    board_modal_path = eval_js(cdp, "window.location.pathname") or ""
    eval_js(cdp, "document.querySelector('#card-modal [data-cm-close]')?.click()", return_by_value=False)
    wait_until(cdp, "!document.getElementById('card-modal')?.open", timeout=2.0)

    cdp.events.clear()
    eval_js(
        cdp,
        "document.querySelector('.cb-node[data-role=\"card\"].is-selected a.cb-open-link').click()",
        return_by_value=False,
    )
    open_loaded = cdp.wait_for_event("Page.loadEventFired", timeout=5.0)
    wait_raf_settled(cdp, frames=1)
    nav_path = eval_js(cdp, "window.location.pathname") or ""
    suite7_errs = _check_errors(cdp, base_url, "board-select-and-open", failures)
    if (
        not open_loaded
        or not board_modal_open
        or board_modal_path != "/t/spectral-gap/graph"
        or not sel_res.get("ok")
        or not sel_res.get("firstSel")
        or not sel_res.get("secondSel")
        or sel_res.get("pathAfter1") != "/t/spectral-gap/graph"
        or sel_res.get("pathAfter2") != "/t/spectral-gap/graph"
        or not re.match(r"^/t/[^/]+/c/[^/]+$", nav_path)
    ):
        failures.append(
            f"board-select-and-open: loaded={open_loaded} modal={board_modal_open} modal_path={board_modal_path!r} sel={sel_res!r} nav={nav_path!r}"
        )
        print(
            f"[FAIL] board-select-and-open              -> loaded={open_loaded} modal={board_modal_open} sel={sel_res!r} nav={nav_path!r}"
        )
    elif not suite7_errs:
        print(f"[PASS] board-select-and-open              -> title selects, Open card opens modal, corner link opens {nav_path}")

    # 8 & 8b. Static export Ledger and Board over file://
    if ws_dir is not None and ac_bin is not None:
        export_dir = tmp_dir / "static-export"
        subprocess.run(
            [ac_bin, "--root", str(ws_dir), "export", "--out", str(export_dir)],
            check=True,
            stdout=subprocess.DEVNULL,
        )
        ledger_file = export_dir / "t" / "spectral-gap" / "ledger" / "index.html"
        loaded = navigate_and_wait(cdp, ledger_file.as_uri())
        ready = wait_until(cdp, "document.querySelector('#conv-index-root .conv-entry') !== null")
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

        board_file = export_dir / "t" / "spectral-gap" / "graph" / "index.html"
        b_loaded = navigate_and_wait(cdp, board_file.as_uri())
        b_ready = wait_until(
            cdp,
            "document.querySelectorAll('.cb-node[data-role=\"card\"]').length >= 2 && document.querySelector('#cb-board-data') !== null",
        )
        board_export_res = eval_js(
            cdp,
            """(() => {
                  const cards = Array.from(document.querySelectorAll('.cb-node[data-role="card"]'));
                  const titleBtn = cards[0]?.querySelector('.cb-card-title');
                  if (titleBtn) titleBtn.click();
                  const selected = !!(cards[0] && cards[0].classList.contains('is-selected'));
                  const inspVisible = !document.getElementById('cb-insp-detail')?.hidden;
                  const hasSwarmScript = !!document.querySelector('script[src*="board-swarm.js"]');
                  const rootLinks = Array.from(document.querySelectorAll('a[href^="/"]')).map(a => a.getAttribute('href'));
                  return {
                    cardCount: cards.length,
                    selected,
                    inspVisible,
                    hasSwarmScript,
                    rootLinks,
                  };
                })()""",
        ) or {}
        suite8b_net, suite8b_js = drain_cdp_errors(cdp, export_dir.as_uri())
        suite8b_errs: list[str] = []
        if not b_loaded or not b_ready:
            suite8b_errs.append(f"load failed (loaded={b_loaded}, ready={b_ready})")
        if suite8b_net:
            suite8b_errs.append(f"network errors: {suite8b_net}")
        if suite8b_js:
            suite8b_errs.append(f"js errors: {suite8b_js}")
        for msg in suite8b_errs:
            failures.append(f"static-export-board: {msg}")
            print(f"[FAIL] static-export-board                -> {msg}")
        if (
            board_export_res.get("cardCount", 0) < 2
            or not board_export_res.get("selected")
            or not board_export_res.get("inspVisible")
            or board_export_res.get("hasSwarmScript")
            or board_export_res.get("rootLinks")
        ):
            failures.append(f"static-export-board: {board_export_res!r}")
            print(f"[FAIL] static-export-board                -> {board_export_res!r}")
        elif not suite8b_errs:
            print(f"[PASS] static-export-board                -> {board_export_res['cardCount']} cards over file://, selection + inspector ok, 0 root-absolute links")

        ms_file = export_dir / "manuscript" / "sl2-spectral-gap" / "index.html"
        ms_loaded = navigate_and_wait(cdp, ms_file.as_uri())
        ms_export_res = eval_js(
            cdp,
            """(() => {
                  const rootLinks = Array.from(document.querySelectorAll('a[href^="/"], iframe[src^="/"]')).map(el => el.getAttribute('href') || el.getAttribute('src'));
                  const slabs = document.querySelectorAll('.ms-card-slab').length;
                  document.querySelector('[data-ms-loom-mode="all"]')?.click();
                  const fullOk = !!document.getElementById('ms-paper-doc')?.classList.contains('is-full-stream');
                  document.querySelector('[data-ms-toggle-pdf="1"]')?.click();
                  const stage = document.getElementById('ms-pdf-stage');
                  const pdfFrame = stage?.querySelector('iframe.pdf-frame');
                  return {
                    slabs,
                    fullOk,
                    hasPdfSrc: !!(pdfFrame && (pdfFrame.getAttribute('src') || '').includes('paper.pdf')),
                    rootLinks,
                  };
                })()""",
        ) or {}
        suite8c_net, suite8c_js = drain_cdp_errors(cdp, export_dir.as_uri())
        suite8c_errs: list[str] = []
        if not ms_loaded:
            suite8c_errs.append("load failed")
        if suite8c_net:
            suite8c_errs.append(f"network errors: {suite8c_net}")
        if suite8c_js:
            suite8c_errs.append(f"js errors: {suite8c_js}")
        for msg in suite8c_errs:
            failures.append(f"static-export-manuscript: {msg}")
            print(f"[FAIL] static-export-manuscript           -> {msg}")
        if (
            ms_export_res.get("slabs", 0) < 4
            or not ms_export_res.get("fullOk")
            or not ms_export_res.get("hasPdfSrc")
            or ms_export_res.get("rootLinks")
        ):
            failures.append(f"static-export-manuscript: {ms_export_res!r}")
            print(f"[FAIL] static-export-manuscript           -> {ms_export_res!r}")
        elif not suite8c_errs:
            print(f"[PASS] static-export-manuscript           -> {ms_export_res['slabs']} cards + Full Stream + Split PDF over file://, 0 root-absolute links")

        check_library_static_export(cdp, export_dir, failures)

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
    suite9_errs = _check_errors(cdp, base_url, "narrow-responsive-and-a11y", failures)
    if (
        rr_res.get("rrBodyH", 0) < 160
        or focus_res.get("outlineStyle") == "none"
        or focus_res.get("outlineWidth", 0) < 1.0
        or narrow_lean.get("leanW", 0) < 500
        or narrow_lean.get("leanTop", 0) < narrow_lean.get("prevBottom", 1) - 2
        or narrow_board.get("vpH", 0) < 360
    ):
        failures.append(f"narrow-responsive-and-a11y: rr={rr_res!r} focus={focus_res!r} lean={narrow_lean!r} board={narrow_board!r}")
        print(f"[FAIL] narrow-responsive-and-a11y         -> rr={rr_res!r} focus={focus_res!r} lean={narrow_lean!r} board={narrow_board!r}")
    elif not suite9_errs:
        print(f"[PASS] narrow-responsive-and-a11y         -> rr-body={rr_res['rrBodyH']}px, focus outline={focus_res['outlineWidth']}px, 760px lean stacked ({narrow_lean['prevBottom']}->{narrow_lean['leanTop']}), board vp={narrow_board['vpH']}px")
