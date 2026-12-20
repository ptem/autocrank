"""Browser-only interactive functional suites (Suites A through F).

Runs against an isolated copy of the showcase workspace (never mutating screenshot
fixtures or external `--url` targets) plus a dedicated ephemeral hostile fixture server.
"""

from __future__ import annotations

import re
import shutil
import subprocess
from pathlib import Path

from qa.cdp import (
    SimpleCDPClient,
    check_cdp_errors as _check_errors,
    dispatch_key as _dispatch_key,
    eval_js,
    navigate_and_wait,
    stop_proc,
    wait_raf_settled,
    wait_until,
)
from qa.fixtures import seed_hostile_workspace
from qa.harness import start_isolated_server
from qa.interactive_library import run_library_mutating_suites
from qa.interactive_manuscript import run_manuscript_interactive_suite
from qa.interactive_settings import run_settings_overlay_suite


def _suite_a_local_edit_and_409(
    cdp: SimpleCDPClient,
    mut_url: str,
    mut_ws: Path,
    failures: list[str],
) -> None:
    """Suite A: Card Studio structured edit save, 409 conflict draft preservation, and Escape discard guard."""
    card_path = mut_ws / "threads" / "spectral-gap" / "cards" / "diameter-bound.md"
    navigate_and_wait(cdp, f"{mut_url}/t/spectral-gap/graph?card=diameter-bound")
    opened = wait_until(
        cdp,
        "document.querySelector('#card-modal[open] [data-cm-card=\"spectral-gap/diameter-bound\"]') !== null",
        timeout=5.0,
    )
    eval_js(
        cdp,
        "document.querySelector('#card-modal [data-cm-act=\"edit-card\"]')?.click()",
        return_by_value=False,
    )
    edit_open = wait_until(
        cdp,
        "document.querySelector('#card-modal [data-cm-edit-form]') !== null",
        timeout=3.0,
    )
    eval_js(
        cdp,
        """(() => {
              const ta = document.querySelector('#card-modal [data-cm-draft="notes"]');
              if (!ta) return;
              ta.value = ta.value + '\\nQA_PERSIST_MARKER\\n';
              ta.dispatchEvent(new Event('input', { bubbles: true }));
            })()""",
        return_by_value=False,
    )
    dirty_after_edit = bool(eval_js(cdp, "window.Autocrank.dirty === true"))
    raw_preserved = bool(
        eval_js(
            cdp,
            """(() => {
                  const hadChecks = (document.querySelector('#card-modal script[data-cm-state]')?.textContent || '').includes('[[checks]]');
                  document.querySelector('#card-modal [data-cm-act="sw-raw"]')?.click();
                  const rawVal = document.querySelector('#card-modal [data-cm-draft="raw"]')?.value || '';
                  const origConfirm = window.confirm;
                  window.confirm = () => true;
                  document.querySelector('#card-modal [data-cm-act="sw-sections"]')?.click();
                  window.confirm = origConfirm;
                  return (!hadChecks || rawVal.includes('[[checks]]')) && rawVal.includes('QA_PERSIST_MARKER');
                })()""",
        )
    )
    eval_js(
        cdp,
        "document.querySelector('#card-modal [data-cm-act=\"save-edit\"]')?.click()",
        return_by_value=False,
    )
    saved_back_to_read = wait_until(
        cdp,
        "document.querySelector('#card-modal [data-cm-edit-form]') === null && (document.getElementById('card-modal')?.textContent || '').includes('QA_PERSIST_MARKER')",
        timeout=5.0,
    )
    persisted = "QA_PERSIST_MARKER" in card_path.read_text(encoding="utf-8")

    # Re-enter Edit mode, dirty notes, mutate disk externally -> 409 conflict keeps draft & shows conflict panel
    eval_js(
        cdp,
        "document.querySelector('#card-modal [data-cm-act=\"edit-card\"]')?.click()",
        return_by_value=False,
    )
    wait_until(cdp, "document.querySelector('#card-modal [data-cm-edit-form]') !== null", timeout=3.0)
    eval_js(
        cdp,
        """(() => {
              const ta = document.querySelector('#card-modal [data-cm-draft="notes"]');
              if (!ta) return;
              ta.focus();
              ta.value = ta.value + '\\nQA_UNSAVED_CONFLICT_DRAFT\\n';
              ta.dispatchEvent(new Event('input', { bubbles: true }));
            })()""",
        return_by_value=False,
    )
    card_path.write_text(
        card_path.read_text(encoding="utf-8") + "\nEXTERNAL_CONCURRENT_EDIT\n",
        encoding="utf-8",
    )
    eval_js(
        cdp,
        "document.querySelector('#card-modal [data-cm-act=\"save-edit\"]')?.click()",
        return_by_value=False,
    )
    conflict_shown = wait_until(
        cdp,
        "document.querySelector('#card-modal .cm-conflict-bar') !== null",
        timeout=5.0,
    )
    conflict_res = eval_js(
        cdp,
        """(() => {
              const taVal = document.querySelector('#card-modal [data-cm-draft="notes"]')?.value || '';
              window.__confirmCalls = 0;
              window.confirm = () => { window.__confirmCalls++; return false; };
              document.querySelector('#card-modal [data-cm-act="cancel-edit"]')?.click();
              const stillEdit = !!document.querySelector('#card-modal [data-cm-edit-form]');
              window.confirm = () => true;
              document.querySelector('#card-modal [data-cm-act="cancel-edit"]')?.click();
              return {
                keptDraft: taVal.includes('QA_UNSAVED_CONFLICT_DRAFT'),
                stillEdit,
                confirmCalls: window.__confirmCalls,
              };
            })()""",
    ) or {}
    cancelled_ok = wait_until(
        cdp,
        "document.querySelector('#card-modal [data-cm-edit-form]') === null",
        timeout=3.0,
    )
    errs = _check_errors(
        cdp,
        mut_url,
        "flow-a-localedit-409-dirty",
        failures,
        allow_net_substrings=("HTTP 409 ",),
    )
    if (
        not (opened and edit_open and dirty_after_edit and raw_preserved and saved_back_to_read and persisted and conflict_shown and cancelled_ok)
        or not conflict_res.get("keptDraft")
        or not conflict_res.get("stillEdit")
        or conflict_res.get("confirmCalls", 0) < 1
    ):
        failures.append(
            f"flow-a-localedit-409-dirty: open={opened} edit={edit_open} dirty={dirty_after_edit} raw_preserved={raw_preserved} "
            f"saved={saved_back_to_read} persisted={persisted} conflict={conflict_shown} res={conflict_res!r} cancel={cancelled_ok}"
        )
        print(f"[FAIL] flow-a-localedit-409-dirty         -> res={conflict_res!r} cancel={cancelled_ok}")
    elif not errs:
        print("[PASS] flow-a-localedit-409-dirty         -> Card Studio /edit saved, 409 kept draft + alert, cancel confirm guard ok")


def _suite_b_notes_promotion(cdp: SimpleCDPClient, mut_url: str, failures: list[str]) -> None:
    """Suite B: Lab raw-Markdown text selection and in-place + Card crystallization."""
    navigate_and_wait(cdp, f"{mut_url}/t/spectral-gap/notes?file=scratch.md")
    sel_state = eval_js(
        cdp,
        """(() => {
              const ed = document.getElementById('lab-editor');
              if (!ed) return { ok: false };
              ed.focus();
              ed.setSelectionRange(0, Math.min(80, ed.value.length));
              ed.dispatchEvent(new Event('select', { bubbles: true }));
              document.getElementById('lab-open-single-btn')?.click();
              const dlg = document.getElementById('lab-single-modal');
              const stmt = document.getElementById('lab-single-stmt')?.value || '';
              const titleInp = document.getElementById('lab-single-title-inp');
              if (titleInp) {
                titleInp.value = 'Promoted scratch lemma';
                titleInp.dispatchEvent(new Event('input', { bubbles: true }));
              }
              return { ok: !!(dlg && dlg.open && stmt.length > 0), seedLen: stmt.length };
            })()""",
    ) or {}
    eval_js(
        cdp,
        "document.getElementById('lab-single-submit')?.click()",
        return_by_value=False,
    )
    wait_until(
        cdp,
        """(() => {
              const bar = document.getElementById('lab-receipt-bar');
              const dlg = document.getElementById('lab-single-modal');
              return !!(
                bar && !bar.hidden && dlg && !dlg.open
                && bar.querySelector('a[href*="/c/promoted-scratch-lemma"]')
                && bar.querySelector('a[href*="/graph?select=promoted-scratch-lemma"]')
              );
            })()""",
        timeout=5.0,
    )
    receipt_state = eval_js(
        cdp,
        """(() => {
              const bar = document.getElementById('lab-receipt-bar');
              const dlg = document.getElementById('lab-single-modal');
              const link = bar ? bar.querySelector('a[href*="/c/promoted-scratch-lemma"]') : null;
              const boardLink = bar ? bar.querySelector('a[href*="/graph?select=promoted-scratch-lemma"]') : null;
              return {
                done: !!(bar && !bar.hidden && dlg && !dlg.open && link && boardLink),
                href: link ? link.getAttribute('href') : '',
                hasModalAttr: !!(link && link.getAttribute('data-card-modal') === 'spectral-gap/promoted-scratch-lemma'),
                boardHref: boardLink ? boardLink.getAttribute('href') : '',
                text: bar ? bar.textContent : '',
              };
            })()""",
    ) or {}
    wait_raf_settled(cdp, frames=2)
    errs = _check_errors(cdp, mut_url, "flow-b-notes-promote", failures)
    if not sel_state.get("ok") or not receipt_state.get("done") or not receipt_state.get("hasModalAttr"):
        failures.append(f"flow-b-notes-promote: sel={sel_state!r} receipt={receipt_state!r}")
        print(f"[FAIL] flow-b-notes-promote               -> sel={sel_state!r} receipt={receipt_state!r}")
    elif not errs:
        print(f"[PASS] flow-b-notes-promote               -> captured {sel_state['seedLen']} chars -> Peek + Show on Board ok")

    # Follow Show on Board (?select=) and verify Board Cards drawer filtering + Escape cascade
    if receipt_state.get("boardHref"):
        navigate_and_wait(cdp, f"{mut_url}{receipt_state['boardHref']}")
        wait_raf_settled(cdp, frames=2)
        board_res = eval_js(
            cdp,
            """(() => {
                  const b = window.Autocrank && window.Autocrank.board;
                  const selectFocus = b ? b.getFocusId() : null;
                  const previewOpen = b ? b.getPreviewOpen() : false;
                  const qsAfter = window.location.search;
                  const toggle = document.getElementById('cb-cards-toggle');
                  const drawer = document.getElementById('cb-cards-drawer');
                  if (toggle) toggle.click();
                  const openAll = !!(drawer && !drawer.hidden && drawer.querySelectorAll('.cb-card-row').length > 0);
                  const fPill = drawer && drawer.querySelector('[data-cb-cf="frontier"]');
                  if (fPill) fPill.click();
                  const frontierCnt = drawer ? drawer.querySelectorAll('.cb-card-row').length : 0;
                  const firstRow = drawer && drawer.querySelector('.cb-card-row-main');
                  if (firstRow) firstRow.click();
                  const pinnedAfterClick = b ? b.getFocusId() : null;
                  const firstInspect = drawer && drawer.querySelector('.cb-card-row-edit');
                  if (firstInspect) firstInspect.click();
                  const modalDlg = document.getElementById('card-modal');
                  const modalOpened = !!(modalDlg && modalDlg.open);
                  if (modalDlg && modalDlg.open) modalDlg.close();
                  document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
                  const closedOnEsc = !!(drawer && drawer.hidden);
                  const stillPinned = !!(b && b.getFocusId() === pinnedAfterClick);
                  return { selectFocus, previewOpen, qsAfter, openAll, frontierCnt, pinnedAfterClick, modalOpened, closedOnEsc, stillPinned };
                })()""",
        ) or {}
        b_errs = _check_errors(cdp, mut_url, "flow-b-board-cards-drawer", failures)
        if (
            board_res.get("selectFocus") != "card:spectral-gap/promoted-scratch-lemma"
            or not board_res.get("previewOpen")
            or "select=" in str(board_res.get("qsAfter", ""))
            or not board_res.get("openAll")
            or board_res.get("frontierCnt", 0) < 1
            or not board_res.get("pinnedAfterClick")
            or not board_res.get("modalOpened")
            or not board_res.get("closedOnEsc")
            or not board_res.get("stillPinned")
        ):
            failures.append(f"flow-b-board-cards-drawer: {board_res!r}")
            print(f"[FAIL] flow-b-board-cards-drawer          -> {board_res!r}")
        elif not b_errs:
            print("[PASS] flow-b-board-cards-drawer          -> ?select= focus+strip, Cards drawer filter+focus+Esc ok")

    # Bounded Lab Script tab Run / Stop SSE streaming on showcase script
    navigate_and_wait(cdp, f"{mut_url}/t/spectral-gap/notes?file=explore-twisted-cayley.md")
    eval_js(
        cdp,
        """(() => {
              document.querySelector('[data-bench-tab="script"]')?.click();
              document.getElementById('lab-script-run-btn')?.click();
            })()""",
        return_by_value=False,
    )
    wait_until(
        cdp,
        "(document.getElementById('lab-script-out-status')?.textContent || '').includes('exit=0')",
        timeout=10.0,
    )
    run_state = eval_js(
        cdp,
        """(() => {
              const st = document.getElementById('lab-script-out-status');
              const log = document.getElementById('lab-script-out-log');
              const btn = document.getElementById('lab-script-run-btn');
              const stText = st ? st.textContent || '' : '';
              return {
                done: stText.includes('exit=0'),
                status: stText,
                logLen: log ? (log.textContent || '').length : 0,
                btnText: btn ? btn.textContent || '' : '',
              };
            })()""",
    ) or {}
    r_errs = _check_errors(cdp, mut_url, "flow-b-lab-script-run", failures)
    if not run_state.get("done") or run_state.get("logLen", 0) < 10:
        failures.append(f"flow-b-lab-script-run: {run_state!r}")
        print(f"[FAIL] flow-b-lab-script-run              -> {run_state!r}")
    elif not r_errs:
        print(f"[PASS] flow-b-lab-script-run              -> {run_state['status']} ({run_state['logLen']} chars streamed)")


def _suite_d_settings_wcag_warning(cdp: SimpleCDPClient, mut_url: str, failures: list[str]) -> None:
    """Suite D: Live WCAG 2.1 contrast ratio warning in /settings without page reload."""
    navigate_and_wait(cdp, f"{mut_url}/settings?t=spectral-gap&section=local")
    res = eval_js(
        cdp,
        """(() => {
              window.__settingsTok = 'alive';
              document.querySelector('input[name="theme"][value="custom"]')?.click();
              const inp = document.querySelector('[data-hex-input="custom_dark_live"]');
              if (!inp) return { ok: false };
              inp.value = '#1f242d';
              inp.dispatchEvent(new Event('input', { bubbles: true }));
              const warn = document.querySelector('[data-hex-warn="custom_dark_live"]');
              const sum = document.getElementById('settings-contrast-summary');
              const lowState = {
                warnVisible: !!(warn && !warn.hidden && warn.textContent.includes(':1 low')),
                warnText: warn ? warn.textContent : '',
                sumVisible: !!(sum && !sum.hidden && sum.textContent.includes('below 4.5:1')),
              };
              inp.value = '#60a5fa';
              inp.dispatchEvent(new Event('input', { bubbles: true }));
              return {
                ok: true,
                token: window.__settingsTok,
                ...lowState,
                clearedAfterFix: !!(warn && warn.hidden),
              };
            })()""",
    ) or {}
    errs = _check_errors(cdp, mut_url, "flow-d-settings-wcag-live", failures)
    if (
        not res.get("ok")
        or res.get("token") != "alive"
        or not res.get("warnVisible")
        or not res.get("sumVisible")
        or not res.get("clearedAfterFix")
    ):
        failures.append(f"flow-d-settings-wcag-live: {res!r}")
        print(f"[FAIL] flow-d-settings-wcag-live          -> {res!r}")
    elif not errs:
        print(f"[PASS] flow-d-settings-wcag-live          -> live warning `{res['warnText']}` + cleared on compliant hex, 0 reloads")


def _suite_e_board_and_ledger_keyboard(cdp: SimpleCDPClient, mut_url: str, failures: list[str]) -> None:
    """Suite E: Real CDP key events for Board (`/`, `s`, `Space`, `Escape`, `Enter`) and Ledger (`ArrowDown`)."""
    navigate_and_wait(cdp, f"{mut_url}/t/spectral-gap/graph")
    _dispatch_key(cdp, "/", "Slash", 191)
    wait_raf_settled(cdp, frames=1)
    find_focused = bool(eval_js(cdp, "document.activeElement?.id === 'cb-find'"))
    eval_js(
        cdp,
        """(() => {
              const f = document.getElementById('cb-find');
              f.value = 'cheeger';
              f.dispatchEvent(new Event('input', { bubbles: true }));
            })()""",
        return_by_value=False,
    )
    _dispatch_key(cdp, "Enter", "Enter", 13)
    wait_raf_settled(cdp, frames=1)
    pinned_after_find = eval_js(cdp, "document.querySelector('.cb-node.is-selected')?.getAttribute('data-card-key') || ''")
    # Board global hotkeys: `s` toggles sources overlay, `Space` opens preview, `Escape` unpins
    eval_js(cdp, "document.activeElement?.blur()", return_by_value=False)
    _dispatch_key(cdp, "s", "KeyS", 83)
    wait_raf_settled(cdp, frames=1)
    sources_on = eval_js(cdp, "document.getElementById('cb-viewport')?.getAttribute('data-show-sources') === '1'")
    preview_before = eval_js(cdp, "document.getElementById('cb-preview-btn')?.getAttribute('aria-expanded') || ''")
    _dispatch_key(cdp, " ", "Space", 32)
    wait_raf_settled(cdp, frames=1)
    preview_after = eval_js(cdp, "document.getElementById('cb-preview-btn')?.getAttribute('aria-expanded') || ''")
    preview_toggled = bool(preview_before and preview_after and preview_before != preview_after)
    _dispatch_key(cdp, "Escape", "Escape", 27)
    wait_raf_settled(cdp, frames=1)
    unpinned_after_esc = eval_js(cdp, "document.querySelector('.cb-node.is-selected') === null")
    # Re-pin via `/` + `Enter`, then press `Enter` on the canvas to open Card Studio Modal
    _dispatch_key(cdp, "/", "Slash", 191)
    _dispatch_key(cdp, "Enter", "Enter", 13)
    wait_raf_settled(cdp, frames=1)
    eval_js(cdp, "document.activeElement?.blur()", return_by_value=False)
    _dispatch_key(cdp, "Enter", "Enter", 13)
    opened_modal = wait_until(
        cdp,
        "document.querySelector('#card-modal[open] [data-cm-card=\"spectral-gap/cheeger-inequality\"]') !== null",
        timeout=5.0,
    )
    _dispatch_key(cdp, "Escape", "Escape", 27)
    wait_raf_settled(cdp, frames=1)

    # Ledger ArrowDown navigation
    navigate_and_wait(cdp, f"{mut_url}/t/spectral-gap/ledger")
    wait_until(
        cdp,
        "document.querySelector('#conv-index-root .conv-entry.is-selected[data-conv-key]') !== null",
        timeout=5.0,
    )
    first_active = eval_js(cdp, "document.querySelector('#conv-index-root .conv-entry.is-selected')?.getAttribute('data-conv-key') || ''")
    _dispatch_key(cdp, "ArrowDown", "ArrowDown", 40)
    wait_raf_settled(cdp, frames=1)
    second_active = eval_js(cdp, "document.querySelector('#conv-index-root .conv-entry.is-selected')?.getAttribute('data-conv-key') || ''")
    errs = _check_errors(cdp, mut_url, "flow-e-keyboard-nav", failures)
    if (
        not find_focused
        or pinned_after_find != "spectral-gap/cheeger-inequality"
        or not sources_on
        or not preview_toggled
        or not unpinned_after_esc
        or not opened_modal
        or not second_active
        or second_active == first_active
    ):
        failures.append(
            f"flow-e-keyboard-nav: find={find_focused} pinned={pinned_after_find!r} "
            f"s={sources_on} space=({preview_before!r}->{preview_after!r}) esc={unpinned_after_esc} "
            f"modal={opened_modal} ledger=({first_active!r}->{second_active!r})"
        )
        print(
            f"[FAIL] flow-e-keyboard-nav                -> find={find_focused} s={sources_on} "
            f"space={preview_before}->{preview_after} esc={unpinned_after_esc} modal={opened_modal} ledger={first_active!r}->{second_active!r}"
        )
    elif not errs:
        print(
            f"[PASS] flow-e-keyboard-nav                -> Board /+s+Space+Esc+Enter -> #card-modal, "
            f"Ledger ArrowDown {first_active}->{second_active}"
        )

    # Ledger dirty-edit discard guard (`confirmDiscardConvEdits`) + two-click Confirm delete
    ledger_guard = eval_js(
        cdp,
        """(() => {
              document.querySelector('.rr-tab[data-conv-tab="edit"]')?.click();
              const sym = document.getElementById('conv-edit-symbol');
              if (!sym) return { ok: false, step: 'no-edit-sym' };
              sym.value = sym.value + ' ';
              sym.dispatchEvent(new Event('input', { bubbles: true }));
              const origConfirm = window.confirm;
              let confirms = 0;
              window.confirm = () => { confirms++; return false; };
              document.querySelector('.rr-tab[data-conv-tab="details"]')?.click();
              const stayedEdit = document.querySelector('.rr-tab[data-conv-tab="edit"]')?.classList.contains('active') || false;
              window.confirm = () => { confirms++; return true; };
              document.querySelector('.rr-tab[data-conv-tab="details"]')?.click();
              const backDetails = document.querySelector('.rr-tab[data-conv-tab="details"]')?.classList.contains('active') || false;
              window.confirm = origConfirm;
              return { ok: stayedEdit && backDetails && confirms >= 2, stayedEdit, backDetails, confirms };
            })()""",
    ) or {}
    # Create a disposable unused thread-local convention, verify two-click delete arming + submission
    cdp.clear_events()
    eval_js(
        cdp,
        """(() => {
              document.getElementById('conv-new-btn')?.click();
              const k = document.getElementById('conv-new-key');
              const s = document.getElementById('conv-new-symbol');
              const d = document.getElementById('conv-new-def');
              const f = document.getElementById('conv-new-form');
              if (!k || !s || !d || !f) return;
              k.value = 'qa_tmp_del';
              s.value = '\\\\eta';
              d.value = 'Disposable QA convention.';
              window.Autocrank.clearAllDirtyScopes();
              f.submit();
            })()""",
        return_by_value=False,
    )
    created_loaded = cdp.wait_for_event("Page.loadEventFired", timeout=5.0) is not None
    created_ok = created_loaded and wait_until(
        cdp,
        "document.querySelector('#conv-index-root .conv-entry[data-conv-key=\"qa_tmp_del\"]') !== null",
        timeout=5.0,
    )
    del_arm = eval_js(
        cdp,
        """(() => {
              document.querySelector('#conv-index-root .conv-entry[data-conv-key="qa_tmp_del"]')?.click();
              const btn1 = document.getElementById('conv-del-btn');
              const before = btn1 ? btn1.textContent.trim() : '';
              if (btn1) btn1.click();
              const btn2 = document.getElementById('conv-del-btn');
              const armed = btn2 ? btn2.textContent.trim() : '';
              const isOn = !!(btn2 && btn2.classList.contains('is-on'));
              return { before, armed, isOn };
            })()""",
    ) or {}
    cdp.clear_events()
    eval_js(cdp, "document.getElementById('conv-del-btn')?.click()", return_by_value=False)
    deleted_loaded = cdp.wait_for_event("Page.loadEventFired", timeout=5.0) is not None
    deleted_ok = deleted_loaded and wait_until(
        cdp,
        "document.querySelector('#conv-index-root .conv-entry') !== null && document.querySelector('#conv-index-root .conv-entry[data-conv-key=\"qa_tmp_del\"]') === null",
        timeout=5.0,
    )
    l_errs = _check_errors(cdp, mut_url, "flow-e-ledger-guards", failures)
    if (
        not ledger_guard.get("ok")
        or not created_ok
        or del_arm.get("before") != "Delete"
        or del_arm.get("armed") != "Confirm delete"
        or not del_arm.get("isOn")
        or not deleted_ok
    ):
        failures.append(
            f"flow-e-ledger-guards: guard={ledger_guard!r} created={created_ok} del_arm={del_arm!r} deleted={deleted_ok}"
        )
        print(f"[FAIL] flow-e-ledger-guards               -> guard={ledger_guard!r} del_arm={del_arm!r} deleted={deleted_ok}")
    elif not l_errs:
        print("[PASS] flow-e-ledger-guards               -> dirty-edit discard confirm + two-click Confirm delete ok")


def _suite_f_hostile_fixture(
    cdp: SimpleCDPClient,
    ac_bin: str,
    repo_root: Path,
    tmp_dir: Path,
    failures: list[str],
) -> None:
    """Suite F: Fail-closed browser smoke pass over the separate `--scenario hostile` fixture."""
    hostile_dir, srv_tmp = tmp_dir / "hostile-ws", tmp_dir / "srv-hostile"
    seed_hostile_workspace(hostile_dir, Path(ac_bin), xdg_config_home=srv_tmp / "xdg-config")
    srv_proc: subprocess.Popen[str] | None = None
    try:
        srv_proc, h_url = start_isolated_server(ac_bin, hostile_dir, repo_root, srv_tmp)
        checks: dict[str, dict[str, bool]] = {}
        pages = [
            ("corrupt", "/t/t1/c/corrupt-card"),
            ("locked", "/t/t1/c/locked-edited"),
            ("xss", "/t/t1/c/unicode-xss"),
            ("graph", "/t/t1/graph"),
            ("library", "/library"),
            ("settings", "/settings?t=t1&section=local&scope=repo"),
        ]
        for key, path in pages:
            loaded = navigate_and_wait(cdp, f"{h_url}{path}")
            if key in ("corrupt", "locked", "xss"):
                loaded = loaded and wait_until(
                    cdp,
                    "document.querySelector('#card-modal[open] [data-cm-card]') !== null",
                    timeout=5.0,
                )
            res = eval_js(
                cdp,
                """(() => ({
                      xssTriggered: typeof window.__xss !== 'undefined',
                      body: document.body ? document.body.textContent || '' : '',
                      katexErrs: document.querySelectorAll('.katex-error').length,
                      contrastVisible: !!(document.getElementById('settings-contrast-summary') && !document.getElementById('settings-contrast-summary').hidden),
                    }))()""",
            ) or {}
            checks[key] = {
                "loaded": loaded,
                "xssTriggered": bool(res.get("xssTriggered")),
                "katexErrs": int(res.get("katexErrs", 0)),
                "hasDiag": "Workspace diagnostics" in str(res.get("body", "")),
                "hasCorrupt": "corrupt receipt" in str(res.get("body", "")).lower() or "broken" in str(res.get("body", "")).lower(),
                "hasLock": "lock" in str(res.get("body", "")).lower(),
                "contrastVisible": bool(res.get("contrastVisible")),
            }

        errs = _check_errors(cdp, h_url, "flow-f-hostile-fail-closed", failures)
        bad = []
        for key, st in checks.items():
            if not st["loaded"] or st["xssTriggered"] or st["katexErrs"] > 0:
                bad.append(f"{key}={st!r}")
        if not checks["corrupt"]["hasDiag"]:
            bad.append("missing Workspace diagnostics banner on corrupt-card")
        if not checks["corrupt"]["hasCorrupt"]:
            bad.append("missing corrupt receipt indicator on corrupt-card")
        if not checks["locked"]["hasLock"]:
            bad.append("missing broken lock indicator on locked-edited")
        if not checks["settings"]["contrastVisible"]:
            bad.append("missing live WCAG contrast warning on hostile repo custom theme")
        if bad:
            failures.append(f"flow-f-hostile-fail-closed: {bad}")
            print(f"[FAIL] flow-f-hostile-fail-closed         -> {bad}")
        elif not errs:
            print("[PASS] flow-f-hostile-fail-closed         -> 6 hostile routes: 0 XSS, 0 500s, 0 KaTeX/JS errs, diagnostics + lock + WCAG banners ok")
    finally:
        stop_proc(srv_proc)


def run_browser_flow_suites(
    cdp: SimpleCDPClient,
    ws_dir: Path | None,
    ac_bin: str | None,
    repo_root: Path,
    tmp_dir: Path,
    failures: list[str],
) -> None:
    """Run mutating Suites A-E on an isolated copy of `ws_dir`, plus Suite F on the hostile fixture."""
    if ac_bin is None:
        print("[SKIP] browser-flow-suites                -> skipped when --url is passed (avoids mutating external workspace)")
        return

    cdp.call(
        "Emulation.setDeviceMetricsOverride",
        {"width": 1728, "height": 1080, "deviceScaleFactor": 1, "mobile": False},
    )
    cdp.call(
        "Emulation.setEmulatedMedia",
        {"features": [{"name": "prefers-color-scheme", "value": "dark"}]},
    )

    if ws_dir is not None:
        mut_ws = tmp_dir / "mut-workspace"
        shutil.copytree(ws_dir, mut_ws, symlinks=True)
        mut_proc: subprocess.Popen[str] | None = None
        try:
            mut_proc, mut_url = start_isolated_server(ac_bin, mut_ws, repo_root, tmp_dir / "srv-mut")
            _suite_a_local_edit_and_409(cdp, mut_url, mut_ws, failures)
            _suite_b_notes_promotion(cdp, mut_url, failures)
            run_library_mutating_suites(cdp, mut_url, mut_ws, failures)
            _suite_d_settings_wcag_warning(cdp, mut_url, failures)
            run_settings_overlay_suite(cdp, mut_url, failures)
            run_manuscript_interactive_suite(cdp, mut_url, mut_ws, failures)
            _suite_e_board_and_ledger_keyboard(cdp, mut_url, failures)
        finally:
            stop_proc(mut_proc)

    _suite_f_hostile_fixture(cdp, ac_bin, repo_root, tmp_dir, failures)
