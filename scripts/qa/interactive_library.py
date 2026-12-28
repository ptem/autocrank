"""Interactive browser QA suites for the Unified Library Rail (/library)."""

from __future__ import annotations

import textwrap
from pathlib import Path

from qa.cdp import (
    SimpleCDPClient,
    check_cdp_errors as _check_errors,
    drain_cdp_errors,
    eval_js,
    navigate_and_wait,
    wait_raf_settled,
    wait_until,
)


def run_library_read_suites(cdp: SimpleCDPClient, base_url: str, failures: list[str]) -> None:
    """Read-only interactive checks for Sources (zero-select, Cards/Table, Filter, Search, Preview,
    File issues popover), Reader (Single-paper Split + Layout Switcher + Quick-View PDF modal + popstate)."""
    # L1: Sources Cards (2-col at 1728px) / Table toggle, zero-default-select Preview, Filter chips, Search
    navigate_and_wait(cdp, f"{base_url}/library")
    eval_js(cdp, "localStorage.removeItem('autocrank_lib_sources_view')", return_by_value=False)
    navigate_and_wait(cdp, f"{base_url}/library")
    wait_until(cdp, "document.querySelectorAll('.lib-src-row').length >= 3", timeout=5.0)
    src_res = eval_js(
        cdp,
        """(() => {
              const grid = document.querySelector('.lib-src-grid');
              const cols1728 = grid ? getComputedStyle(grid).gridTemplateColumns.trim().split(/\\s+/).length : 0;
              const cardsActive = !!document.querySelector('[data-src-view="cards"].is-active');
              const rowsCards = document.querySelectorAll('.lib-src-row').length;
              const zeroSelectDefault = !document.getElementById('lib-preview-rail');

              document.querySelector('[data-src-row]')?.click();
              const prevOpened = !!document.getElementById('lib-preview-rail');
              document.querySelector('[data-act="close-preview"]')?.click();
              const prevClosed = !document.getElementById('lib-preview-rail');

              document.querySelector('[data-src-view="table"]')?.click();
              const tableRows = document.querySelectorAll('.lib-src-table tbody tr.data-row').length;
              document.querySelector('[data-src-view="cards"]')?.click();

              document.getElementById('lib-filter-btn')?.click();
              const popOpen = !!document.getElementById('lib-filter-popover');
              document.querySelector('[data-set-thread="spectral-gap"]')?.click();
              const chipVisible = !!document.querySelector('.lib-filter-chip');
              document.querySelector('.lib-filter-chip')?.click();
              const restoredCnt = document.querySelectorAll('.lib-src-row').length;
              return {
                cols1728, cardsActive, rowsCards, tableRows, zeroSelectDefault,
                prevOpened, prevClosed, popOpen, chipVisible, restoredCnt,
              };
            })()""",
    ) or {}
    eval_js(
        cdp,
        """(() => {
              const inp = document.getElementById('lib-search-input');
              if (inp) {
                inp.focus();
                inp.value = 'flattening';
                inp.dispatchEvent(new Event('input', { bubbles: true }));
              }
            })()""",
        return_by_value=False,
    )
    search_ok = wait_until(
        cdp,
        "!document.getElementById('lib-search-popover')?.hidden && document.querySelectorAll('#lib-search-popover .lib-sp-row').length >= 1",
        timeout=5.0,
    )
    eval_js(cdp, "document.getElementById('lib-search-clear')?.click()", return_by_value=False)
    l1_errs = _check_errors(cdp, base_url, "library-sources-cards-table-search", failures)
    if (
        src_res.get("cols1728") != 2
        or not src_res.get("cardsActive")
        or src_res.get("rowsCards", 0) < 3
        or src_res.get("tableRows") != src_res.get("rowsCards")
        or not src_res.get("zeroSelectDefault")
        or not src_res.get("prevOpened")
        or not src_res.get("prevClosed")
        or not src_res.get("popOpen")
        or not src_res.get("chipVisible")
        or src_res.get("restoredCnt") != src_res.get("rowsCards")
        or not search_ok
    ):
        failures.append(f"library-sources-cards-table-search: {src_res!r} search_ok={search_ok}")
        print(f"[FAIL] library-sources-cards-table-search -> {src_res!r} search_ok={search_ok}")
    elif not l1_errs:
        print(
            f"[PASS] library-sources-cards-table-search -> 2-col Cards + Table ({src_res['rowsCards']} src), "
            f"zero-select Preview, Filter chips, Search ok"
        )

    # L2: Single-paper Split Reader + permanent Layout Switcher + Quick-View PDF modal + popstate
    navigate_and_wait(cdp, f"{base_url}/library/bourgain-gamburd-2008/e/prop-4-1-trace")
    wait_until(cdp, "document.getElementById('ex-bourgain-gamburd-2008__prop-4-1-trace') !== null", timeout=5.0)
    pdf_ready = wait_until(
        cdp,
        "(() => { const c = document.getElementById('lib-doc-canvas'); return !!c && !!(c.querySelector('img.lib-pdf-page-img') || c.querySelector('iframe.pdf-frame.is-active')); })()",
        timeout=6.0,
    )
    r_init = eval_js(
        cdp,
        """(() => {
              window.__libNavTok = 'reader-alive-1';
              const katex = document.querySelectorAll('#lib-reader-scroll .katex').length;
              // Switch to Excerpts and confirm [Excerpts | Split | Document] stays visible in header!
              document.querySelector('#lib-reader-layout-host [data-layout="excerpts"]')?.click();
              const switcherKept = !!document.querySelector('#lib-reader-layout-host [data-layout="split"]');
              const sourceHidden = !document.getElementById('lib-source-col');
              document.querySelector('#lib-reader-layout-host [data-layout="split"]')?.click();
              const splitRestored = !!document.getElementById('lib-source-col');
              return {
                tabActive: !!document.querySelector('#lib-mode-tabs button[data-lib-tab="reader"].is-active'),
                katex, switcherKept, sourceHidden, splitRestored,
              };
            })()""",
    ) or {}

    # Zero-reload switch to Sources -> Quick-View PDF modal -> open iwaniec-kowalski-2004 -> history.back()
    eval_js(
        cdp,
        """(() => {
              document.querySelector('#lib-mode-tabs button[data-lib-tab="sources"]')?.click();
              document.querySelector('[data-open-full-modal="bourgain-gamburd-2008"]')?.click();
            })()""",
        return_by_value=False,
    )
    fm_open = wait_until(
        cdp,
        "document.getElementById('lib-full-modal')?.open && !!document.getElementById('lib-qv-canvas')",
        timeout=5.0,
    )
    eval_js(
        cdp,
        "document.querySelector('#lib-full-modal [data-act=\"close-full-modal\"]')?.click()",
        return_by_value=False,
    )
    fm_closed = wait_until(cdp, "!document.getElementById('lib-full-modal')?.open", timeout=3.0)

    eval_js(
        cdp,
        """(() => {
              document.querySelector('[data-src-row="iwaniec-kowalski-2004"] [data-open-reader="iwaniec-kowalski-2004"]')?.click();
            })()""",
        return_by_value=False,
    )
    nav_ik = wait_until(
        cdp,
        "location.pathname.startsWith('/library/iwaniec-kowalski-2004') && !!document.getElementById('vol-iwaniec-kowalski-2004')",
        timeout=5.0,
    )
    eval_js(cdp, "history.back()", return_by_value=False)
    nav_mid = wait_until(cdp, "location.pathname === '/library'", timeout=5.0)
    eval_js(cdp, "history.back()", return_by_value=False)
    nav_back = wait_until(
        cdp,
        "location.pathname === '/library/bourgain-gamburd-2008/e/prop-4-1-trace'",
        timeout=5.0,
    )
    tok_after = eval_js(cdp, "window.__libNavTok || ''")
    l2_errs = _check_errors(cdp, base_url, "library-reader-split-and-modal", failures)
    if (
        not pdf_ready
        or not r_init.get("tabActive")
        or r_init.get("katex", 0) < 1
        or not r_init.get("switcherKept")
        or not r_init.get("sourceHidden")
        or not r_init.get("splitRestored")
        or not fm_open
        or not fm_closed
        or not nav_ik
        or not nav_mid
        or not nav_back
        or tok_after != "reader-alive-1"
    ):
        failures.append(
            f"library-reader-split-and-modal: pdf={pdf_ready} init={r_init!r} "
            f"fm=({fm_open},{fm_closed}) nav=({nav_ik},{nav_mid},{nav_back}) tok={tok_after!r}"
        )
        print(
            f"[FAIL] library-reader-split-and-modal     -> pdf={pdf_ready} init={r_init!r} "
            f"fm=({fm_open},{fm_closed}) nav=({nav_ik},{nav_mid},{nav_back}) tok={tok_after!r}"
        )
    elif not l2_errs:
        print(
            f"[PASS] library-reader-split-and-modal     -> split Reader, permanent layout switcher, "
            f"Quick-View PDF modal, 0-reload nav + popstate ok ({r_init['katex']} KaTeX)"
        )

    # L3: Library Spools search, diagram + inline peek, and Cached-on-this-machine store picker
    navigate_and_wait(cdp, f"{base_url}/library/@spectral-ref/00A1")
    sp_ready = wait_until(
        cdp,
        "document.querySelectorAll('#lib-spools-detail .ac-cd-wrap').length >= 1 "
        "&& document.querySelectorAll('#lib-spools-detail .katex').length >= 1 "
        "&& document.querySelectorAll('#lib-spools-results .lib-spool-row').length >= 3",
        timeout=6.0,
    )
    eval_js(
        cdp,
        "document.querySelector('#lib-spools-detail [data-spool-peek]')?.click()",
        return_by_value=False,
    )
    peek_open = wait_until(
        cdp,
        "document.querySelector('#lib-spools-detail .lib-spool-peek') !== null",
        timeout=5.0,
    )
    eval_js(
        cdp,
        "document.querySelector('#lib-spools-detail [data-spool-peek-close]')?.click()",
        return_by_value=False,
    )
    peek_closed = wait_until(
        cdp,
        "document.querySelector('#lib-spools-detail .lib-spool-peek') === null",
        timeout=3.0,
    )
    eval_js(
        cdp,
        "document.getElementById('lib-add-source-btn')?.click()",
        return_by_value=False,
    )
    store_loaded = wait_until(
        cdp,
        "document.getElementById('lib-add-dialog')?.open "
        "&& !document.getElementById('lib-add-spool-store')?.hidden "
        "&& document.querySelectorAll('#lib-add-spool-store-list [data-store-sha]').length >= 1",
        timeout=5.0,
    )
    store_pick = eval_js(
        cdp,
        """(() => {
              const list = document.getElementById('lib-add-spool-store-list');
              const row = list && list.querySelector('[data-store-sha]');
              if (!list || !row) return { ok: false };
              const mountedDisabled = !!row.disabled && row.classList.contains('is-mounted');
              const hasMountedBadge = (row.textContent || '').includes('mounted @spectral-ref');
              // Regression check: when many cached packs overflow max-height, rows must scroll
              // rather than flex-shrinking and overlapping vertically.
              const clones = [];
              while (list.querySelectorAll('.lib-spool-store-row').length < 8) {
                const c = row.cloneNode(true);
                c.removeAttribute('data-store-sha');
                list.appendChild(c);
                clones.push(c);
              }
              const rows = Array.from(list.querySelectorAll('.lib-spool-store-row'));
              const rects = rows.map(r => r.getBoundingClientRect());
              const minRowH = Math.min(...rects.map(r => r.height));
              const maxOverlap = rects.slice(1).reduce((m, r, i) => Math.max(m, rects[i].bottom - r.top), 0);
              const listScrolls = list.scrollHeight > list.clientHeight + 20;
              clones.forEach(c => c.remove());
              document.querySelector('#lib-add-dialog [data-lib-add-cancel]')?.click();
              return { ok: true, mountedDisabled, hasMountedBadge, minRowH, maxOverlap, listScrolls };
            })()""",
    ) or {}
    l3_errs = _check_errors(cdp, base_url, "library-spools-peek-and-store-picker", failures)
    if (
        not sp_ready
        or not peek_open
        or not peek_closed
        or not store_loaded
        or not store_pick.get("ok")
        or not store_pick.get("mountedDisabled")
        or not store_pick.get("hasMountedBadge")
        or not store_pick.get("listScrolls")
        or (store_pick.get("minRowH") or 0) < 36
        or (store_pick.get("maxOverlap") or 0) > 1.0
    ):
        failures.append(
            f"library-spools-peek-and-store-picker: ready={sp_ready} peek=({peek_open},{peek_closed}) "
            f"store={store_loaded} pick={store_pick!r}"
        )
        print(
            f"[FAIL] library-spools-peek-and-store-picker -> ready={sp_ready} peek=({peek_open},{peek_closed}) "
            f"store={store_loaded} pick={store_pick!r}"
        )
    elif not l3_errs:
        print(
            "[PASS] library-spools-peek-and-store-picker -> diagram, inline peek/close, and cached store picker ok"
        )


def check_library_static_export(
    cdp: SimpleCDPClient,
    export_dir: Path,
    failures: list[str],
) -> None:
    """Verify static-exported Library pages at depths 1, 2, and 4 over file://."""
    suite = "static-export-library"
    checks = [
        ("index", export_dir / "library" / "index.html", "document.querySelectorAll('.lib-src-row').length >= 3"),
        ("source", export_dir / "library" / "bourgain-gamburd-2008" / "index.html", "!!document.getElementById('vol-bourgain-gamburd-2008')"),
        ("excerpt", export_dir / "library" / "bourgain-gamburd-2008" / "e" / "prop-4-1-trace" / "index.html", "!!document.getElementById('ex-bourgain-gamburd-2008__prop-4-1-trace')"),
    ]
    bad: list[str] = []
    for label, html_path, ready_expr in checks:
        loaded = navigate_and_wait(cdp, html_path.as_uri())
        ready = wait_until(cdp, ready_expr, timeout=5.0)
        res = eval_js(
            cdp,
            """(() => ({
                  rootLinks: Array.from(document.querySelectorAll('a[href^="/"], iframe[src^="/"], script[src^="/"]')).map(el => el.getAttribute('href') || el.getAttribute('src')),
                  readOnly: document.getElementById('lib-app')?.getAttribute('data-read-only') === '1',
                  staticFlag: document.getElementById('lib-app')?.getAttribute('data-static-export') === '1',
                  hasAddDialog: !!document.getElementById('lib-add-dialog'),
                }))()""",
        ) or {}
        if not loaded or not ready or res.get("rootLinks") or not res.get("readOnly") or not res.get("staticFlag") or res.get("hasAddDialog"):
            bad.append(f"{label}=(loaded={loaded}, ready={ready}, res={res!r})")
    net_errs, js_errs = drain_cdp_errors(cdp, export_dir.as_uri())
    if net_errs:
        bad.append(f"network errors: {net_errs}")
    if js_errs:
        bad.append(f"js errors: {js_errs}")
    if bad:
        failures.append(f"{suite}: {bad}")
        print(f"[FAIL] {suite:34s} -> {bad}")
    else:
        print(f"[PASS] {suite:34s} -> depths 1/2/4 over file:// ok, 0 root-absolute links, read-only enforced")


def run_library_mutating_suites(
    cdp: SimpleCDPClient,
    mut_url: str,
    mut_ws: Path,
    failures: list[str],
) -> None:
    """Mutating browser suite on isolated copy: Verify staging + suspect hard-block + collapsed queued row +
    Pre-Commit Review -> atomic commit, inline Hash-Boundary Editor save, and Audit as claim."""
    suite = "flow-c-library-verify-edit-audit"
    ik_ex_dir = mut_ws / "library" / "excerpts" / "iwaniec-kowalski-2004"
    ik_ex_dir.mkdir(parents=True, exist_ok=True)
    (ik_ex_dir / "thm-11-qa-clean.md").write_text(
        textwrap.dedent("""\
            +++
            title = "Theorem 11.QA (Kloosterman bound)"
            locator = "Ch. 11, Thm 11.QA"
            status = "draft"
            +++

            For every prime $p$ and $a, b \\in \\mathbb{F}_p^\\times$, $|K(a,b;p)| \\le 2\\sqrt{p}$.
        """),
        encoding="utf-8",
    )
    (ik_ex_dir / "thm-11-qa-suspect.md").write_text(
        textwrap.dedent("""\
            +++
            title = "Theorem 11.S (Suspect constant)"
            locator = "Ch. 11, Thm 11.S"
            status = "draft"
            suspect = true
            +++

            Suspect draft bound pending re-derivation.
        """),
        encoding="utf-8",
    )

    # 1. Verify tab on iwaniec-kowalski-2004: suspect has NO stage button, clean stages -> collapses -> commits!
    navigate_and_wait(cdp, f"{mut_url}/library/iwaniec-kowalski-2004?tab=verify&t=spectral-gap")
    wait_until(
        cdp,
        "document.querySelector('[data-stage-key=\"iwaniec-kowalski-2004#thm-11-qa-clean\"]') !== null",
        timeout=5.0,
    )
    verify_state = eval_js(
        cdp,
        """(() => {
              const suspStage = document.querySelector('[data-stage-key="iwaniec-kowalski-2004#thm-11-qa-suspect"]');
              const cleanBtn = document.querySelector('[data-stage-key="iwaniec-kowalski-2004#thm-11-qa-clean"]');
              if (cleanBtn) cleanBtn.click();
              const collapsed = !!document.querySelector('.lib-ex-row.queued-collapsed');
              const commitOpenBtn = document.getElementById('lib-verify-commit-btn');
              if (commitOpenBtn) commitOpenBtn.click();
              return { suspBlocked: suspStage === null, collapsed, modalOpen: !!document.getElementById('lib-modal')?.open };
            })()""",
    ) or {}
    eval_js(cdp, "document.getElementById('lib-pc-commit')?.click()", return_by_value=False)
    commit_done = wait_until(
        cdp,
        "!document.getElementById('lib-modal')?.open && document.querySelector('[data-ex-row=\"thm-11-qa-clean\"]') === null",
        timeout=6.0,
    )
    rec_path = mut_ws / ".evidence" / "_excerpts" / "iwaniec-kowalski-2004" / "thm-11-qa-clean.json"
    receipt_written = rec_path.is_file()

    # 2. Reader inline Hash-Boundary Editor: notes-only save preserves receipt on disk
    navigate_and_wait(cdp, f"{mut_url}/library/iwaniec-kowalski-2004/e/thm-11-qa-clean?t=spectral-gap")
    wait_until(cdp, "document.querySelector('[data-act=\"edit-full\"][data-key=\"iwaniec-kowalski-2004#thm-11-qa-clean\"]') !== null", timeout=5.0)
    eval_js(
        cdp,
        "document.querySelector('[data-act=\"edit-full\"][data-key=\"iwaniec-kowalski-2004#thm-11-qa-clean\"]')?.click()",
        return_by_value=False,
    )
    wait_until(cdp, "document.getElementById('lib-he-notes') !== null", timeout=4.0)
    eval_js(
        cdp,
        """(() => {
              const notes = document.getElementById('lib-he-notes');
              if (notes) {
                notes.value = 'QA_UNHASHED_NOTE_MARKER';
                notes.dispatchEvent(new Event('input', { bubbles: true }));
              }
              document.querySelector('form.lib-hash-editor button[type="submit"]')?.click();
            })()""",
        return_by_value=False,
    )
    edit_done = wait_until(cdp, "document.getElementById('lib-he-notes') === null", timeout=5.0)
    note_persisted = "QA_UNHASHED_NOTE_MARKER" in (ik_ex_dir / "thm-11-qa-clean.md").read_text(encoding="utf-8")

    # 3. Audit as claim via excerpt overflow menu -> creates new claim card in spectral-gap
    eval_js(
        cdp,
        "document.querySelector('[data-open-menu=\"iwaniec-kowalski-2004#thm-11-qa-clean\"]')?.click()",
        return_by_value=False,
    )
    wait_until(cdp, "document.querySelector('#lib-action-menu [data-audit-claim]') !== null", timeout=4.0)
    eval_js(cdp, "document.querySelector('#lib-action-menu [data-audit-claim]')?.click()", return_by_value=False)
    wait_until(cdp, "document.getElementById('lib-modal')?.open && !!document.getElementById('lib-audit-form')", timeout=4.0)
    eval_js(cdp, "document.querySelector('button[type=\"submit\"][form=\"lib-audit-form\"]')?.click()", return_by_value=False)
    aud_closed = wait_until(cdp, "!document.getElementById('lib-modal')?.open", timeout=6.0)
    wait_raf_settled(cdp, frames=2)
    audit_card_path = mut_ws / "threads" / "spectral-gap" / "cards" / "thm-11-qa-clean.md"
    audit_card_created = audit_card_path.is_file()

    errs = _check_errors(cdp, mut_url, suite, failures)
    if (
        not verify_state.get("suspBlocked")
        or not verify_state.get("collapsed")
        or not verify_state.get("modalOpen")
        or not commit_done
        or not receipt_written
        or not edit_done
        or not note_persisted
        or not aud_closed
        or not audit_card_created
    ):
        failures.append(
            f"{suite}: verify={verify_state!r} commit={commit_done} receipt={receipt_written} "
            f"edit=({edit_done},{note_persisted}) aud=({aud_closed},{audit_card_created})"
        )
        print(
            f"[FAIL] {suite:34s} -> verify={verify_state!r} commit={commit_done} receipt={receipt_written} "
            f"edit=({edit_done},{note_persisted}) aud=({aud_closed},{audit_card_created})"
        )
    elif not errs:
        print(
            f"[PASS] {suite:34s} -> suspect blocked, collapsed queued row + atomic commit wrote receipt, "
            f"Hash-Boundary notes edit persisted, Audit card created"
        )
