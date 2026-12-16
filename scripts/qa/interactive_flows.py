"""Browser-only interactive functional suites (Suites A through F).

Runs against an isolated copy of the showcase workspace (never mutating screenshot
fixtures or external `--url` targets) plus a dedicated ephemeral hostile fixture server.
"""

from __future__ import annotations

import re
import shutil
import subprocess
import textwrap
from pathlib import Path

from qa.cdp import (
    SimpleCDPClient,
    drain_cdp_errors,
    eval_js,
    navigate_and_wait,
    stop_proc,
    wait_raf_settled,
    wait_until,
)
from qa.fixtures import seed_hostile_workspace
from qa.harness import start_isolated_server
from qa.interactive_manuscript import run_manuscript_interactive_suite
from qa.interactive_settings import run_settings_overlay_suite


def _check_errors(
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


def _suite_a_local_edit_and_409(
    cdp: SimpleCDPClient,
    mut_url: str,
    mut_ws: Path,
    failures: list[str],
) -> None:
    """Suite A: LocalEdit fetch() save, 409 conflict draft preservation, and soft-nav dirty guard."""
    card_path = mut_ws / "threads" / "spectral-gap" / "cards" / "diameter-bound.md"
    navigate_and_wait(cdp, f"{mut_url}/t/spectral-gap/c/diameter-bound")
    eval_js(
        cdp,
        """(() => {
              setViewMode('split', false);
              const ta = document.querySelector('form[data-inline-save="1"] textarea[name="raw_text"]');
              ta.value = ta.value + '\\nQA_PERSIST_MARKER\\n';
              ta.dispatchEvent(new Event('input', { bubbles: true }));
            })()""",
        return_by_value=False,
    )
    dirty_after_edit = bool(eval_js(cdp, "window.AUTOCRANK_DIRTY === true"))
    cdp.events.clear()
    eval_js(
        cdp,
        "document.querySelector('form[data-inline-save=\"1\"] button[type=\"submit\"]').click()",
        return_by_value=False,
    )
    saved_loaded = cdp.wait_for_event("Page.loadEventFired", timeout=5.0)
    wait_raf_settled(cdp, frames=2)
    persisted = "QA_PERSIST_MARKER" in card_path.read_text(encoding="utf-8")

    # Dirty textarea BEFORE mutating disk so liveSync 2s poll does not auto-reload away our edit
    eval_js(
        cdp,
        """(() => {
              setViewMode('split', false);
              const ta = document.querySelector('form[data-inline-save="1"] textarea[name="raw_text"]');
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
        "document.querySelector('form[data-inline-save=\"1\"] button[type=\"submit\"]').click()",
        return_by_value=False,
    )
    conflict_shown = wait_until(
        cdp,
        "document.querySelector('.inline-save-alert') !== null",
        timeout=5.0,
    )
    conflict_res = eval_js(
        cdp,
        """(() => {
              const alertTxt = document.querySelector('.inline-save-alert')?.textContent || '';
              const taVal = document.querySelector('form[data-inline-save="1"] textarea[name="raw_text"]')?.value || '';
              window.__confirmCalls = 0;
              window.confirm = () => { window.__confirmCalls++; return false; };
              document.querySelector('.left-rail a.scard[data-card-key="spectral-gap/cheeger-inequality"]')?.click();
              return {
                alertTxt,
                keptDraft: taVal.includes('QA_UNSAVED_CONFLICT_DRAFT'),
                stillDirty: window.AUTOCRANK_DIRTY === true,
                confirmCalls: window.__confirmCalls,
                stayedPath: location.pathname,
              };
            })()""",
    ) or {}
    eval_js(
        cdp,
        """(() => {
              window.confirm = () => true;
              document.querySelector('.left-rail a.scard[data-card-key="spectral-gap/cheeger-inequality"]')?.click();
            })()""",
        return_by_value=False,
    )
    nav_after_accept = wait_until(
        cdp,
        "location.pathname === '/t/spectral-gap/c/cheeger-inequality'",
        timeout=5.0,
    )
    errs = _check_errors(
        cdp,
        mut_url,
        "flow-a-localedit-409-dirty",
        failures,
        allow_net_substrings=("HTTP 409 ",),
    )
    if (
        not dirty_after_edit
        or not saved_loaded
        or not persisted
        or not conflict_shown
        or not conflict_res.get("keptDraft")
        or not conflict_res.get("stillDirty")
        or conflict_res.get("confirmCalls", 0) < 1
        or conflict_res.get("stayedPath") != "/t/spectral-gap/c/diameter-bound"
        or not nav_after_accept
    ):
        failures.append(
            f"flow-a-localedit-409-dirty: dirty={dirty_after_edit} saved={saved_loaded} persisted={persisted} "
            f"conflict={conflict_shown} res={conflict_res!r} nav={nav_after_accept}"
        )
        print(f"[FAIL] flow-a-localedit-409-dirty         -> res={conflict_res!r} nav={nav_after_accept}")
    elif not errs:
        print("[PASS] flow-a-localedit-409-dirty         -> 200 save persisted, 409 kept draft + alert, dirty confirm guard ok")


def _suite_b_notes_promotion(cdp: SimpleCDPClient, mut_url: str, failures: list[str]) -> None:
    """Suite B: Notes text-selection capture and card promotion via #note-promote-form."""
    navigate_and_wait(cdp, f"{mut_url}/t/spectral-gap/notes?file=scratch.md")
    sel_state = eval_js(
        cdp,
        """(() => {
              const ed = document.querySelector('.split-workspace textarea[name="raw_text"]');
              if (!ed) return { ok: false };
              ed.focus();
              ed.setSelectionRange(0, Math.min(80, ed.value.length));
              ed.dispatchEvent(new Event('select', { bubbles: true }));
              const seed = document.getElementById('note-promote-seed')?.value || '';
              const lbl = document.getElementById('note-promote-label')?.textContent || '';
              const titleInp = document.querySelector('#note-promote-form input[name="title"]');
              if (titleInp) titleInp.value = 'Promoted scratch lemma';
              return { ok: seed.length > 0, seedLen: seed.length, lbl };
            })()""",
    ) or {}
    cdp.events.clear()
    eval_js(
        cdp,
        "document.querySelector('#note-promote-form button[type=\"submit\"]')?.click()",
        return_by_value=False,
    )
    loaded = cdp.wait_for_event("Page.loadEventFired", timeout=5.0)
    wait_raf_settled(cdp, frames=2)
    dest = eval_js(cdp, "location.pathname") or ""
    errs = _check_errors(cdp, mut_url, "flow-b-notes-promote", failures)
    if (
        not sel_state.get("ok")
        or not loaded
        or not re.match(r"^/t/spectral-gap/c/promoted-scratch-lemma", dest)
    ):
        failures.append(f"flow-b-notes-promote: sel={sel_state!r} loaded={loaded} dest={dest!r}")
        print(f"[FAIL] flow-b-notes-promote               -> sel={sel_state!r} loaded={loaded} dest={dest!r}")
    elif not errs:
        print(f"[PASS] flow-b-notes-promote               -> captured {sel_state['seedLen']} chars -> created {dest}")


def _suite_c_library_verify_and_audit(
    cdp: SimpleCDPClient,
    mut_url: str,
    mut_ws: Path,
    failures: list[str],
) -> None:
    """Suite C: Library `Verify & next` advance and `Audit as claim` toolbar action."""
    # Seed enough unverified excerpts in this isolated copy so `#lib-tree` scrolls naturally across Verify & next.
    ik_ex_dir = mut_ws / "library" / "excerpts" / "iwaniec-kowalski-2004"
    ik_ex_dir.mkdir(parents=True, exist_ok=True)
    for idx in range(1, 17):
        (ik_ex_dir / f"thm-11-{idx:02d}.md").write_text(
            textwrap.dedent(f"""\
                +++
                title = "Theorem 11.{idx} (Weil Kloosterman bound)"
                locator = "Ch. 11, Thm 11.{idx}"
                status = "draft"
                +++

                For every prime $p$ and all $a, b \\in \\mathbb{{F}}_p^\\times$, $|K(a, b; p)| \\le 2 \\sqrt{{p}}$.
            """),
            encoding="utf-8",
        )

    navigate_and_wait(cdp, f"{mut_url}/library/iwaniec-kowalski-2004/e/thm-11-10?t=spectral-gap")
    has_advance = bool(eval_js(cdp, "document.querySelector('button[name=\"advance\"][value=\"1\"]') !== null"))
    # Select the `todo` filter and scroll `#lib-tree` down before clicking Verify & next.
    pre_adv = eval_js(
        cdp,
        """(() => {
              document.querySelector('[data-lib-filter="todo"]')?.click();
              const tree = document.getElementById('lib-tree');
              if (tree) tree.scrollTop = 220;
              return {
                scrollBefore: tree ? Math.round(tree.scrollTop) : 0,
                maxScroll: tree ? Math.round(tree.scrollHeight - tree.clientHeight) : 0,
              };
            })()""",
    ) or {}
    cdp.events.clear()
    if has_advance:
        eval_js(
            cdp,
            "document.querySelector('button[name=\"advance\"][value=\"1\"]').click()",
            return_by_value=False,
        )
        adv_loaded = cdp.wait_for_event("Page.loadEventFired", timeout=5.0)
        wait_raf_settled(cdp, frames=2)
    else:
        adv_loaded = False
    after_adv = eval_js(cdp, "location.pathname") or ""
    post_adv_state = eval_js(
        cdp,
        """(() => {
              const tree = document.getElementById('lib-tree');
              return {
                todoActive: !!document.querySelector('[data-lib-filter="todo"].active'),
                savedFilter: sessionStorage.getItem('autocrank_lib_filter') || '',
                scrollAfter: tree ? Math.round(tree.scrollTop) : 0,
              };
            })()""",
    ) or {}

    has_audit = bool(eval_js(cdp, "document.querySelector('button[form=\"ex-audit-form\"]') !== null"))
    cdp.events.clear()
    if has_audit:
        eval_js(
            cdp,
            "document.querySelector('button[form=\"ex-audit-form\"]').click()",
            return_by_value=False,
        )
        aud_loaded = cdp.wait_for_event("Page.loadEventFired", timeout=5.0)
        wait_raf_settled(cdp, frames=2)
    else:
        aud_loaded = False
    after_aud = eval_js(cdp, "location.pathname") or ""
    errs = _check_errors(cdp, mut_url, "flow-c-library-verify-audit", failures)
    if (
        not has_advance
        or not adv_loaded
        or after_adv != "/library/iwaniec-kowalski-2004/e/thm-11-11"
        or pre_adv.get("scrollBefore", 0) < 100
        or not post_adv_state.get("todoActive")
        or post_adv_state.get("savedFilter") != "todo"
        or post_adv_state.get("scrollAfter", 0) < 100
        or not has_audit
        or not aud_loaded
        or not after_aud.startswith("/t/spectral-gap/c/")
    ):
        failures.append(
            f"flow-c-library-verify-audit: adv=({has_advance},{adv_loaded},{after_adv!r}) "
            f"pre={pre_adv!r} state={post_adv_state!r} aud=({has_audit},{aud_loaded},{after_aud!r})"
        )
        print(f"[FAIL] flow-c-library-verify-audit        -> adv={after_adv!r} pre={pre_adv!r} state={post_adv_state!r} aud={after_aud!r}")
    elif not errs:
        print(
            f"[PASS] flow-c-library-verify-audit        -> Verify & next -> {after_adv} "
            f"(kept todo filter, scroll {pre_adv['scrollBefore']}->{post_adv_state['scrollAfter']}), Audit -> {after_aud}"
        )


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


def _dispatch_key(cdp: SimpleCDPClient, key: str, code: str, vk: int) -> None:
    cdp.call("Input.dispatchKeyEvent", {"type": "keyDown", "key": key, "code": code, "windowsVirtualKeyCode": vk})
    cdp.call("Input.dispatchKeyEvent", {"type": "keyUp", "key": key, "code": code, "windowsVirtualKeyCode": vk})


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
    # Re-pin via `/` + `Enter`, then press `Enter` on the canvas to open the Workbench
    _dispatch_key(cdp, "/", "Slash", 191)
    _dispatch_key(cdp, "Enter", "Enter", 13)
    wait_raf_settled(cdp, frames=1)
    eval_js(cdp, "document.activeElement?.blur()", return_by_value=False)
    cdp.events.clear()
    _dispatch_key(cdp, "Enter", "Enter", 13)
    opened_wb = cdp.wait_for_event("Page.loadEventFired", timeout=5.0)
    wait_raf_settled(cdp, frames=1)
    wb_path = eval_js(cdp, "location.pathname") or ""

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
        or not opened_wb
        or wb_path != "/t/spectral-gap/c/cheeger-inequality"
        or not second_active
        or second_active == first_active
    ):
        failures.append(
            f"flow-e-keyboard-nav: find={find_focused} pinned={pinned_after_find!r} "
            f"s={sources_on} space=({preview_before!r}->{preview_after!r}) esc={unpinned_after_esc} "
            f"wb=({opened_wb},{wb_path!r}) ledger=({first_active!r}->{second_active!r})"
        )
        print(
            f"[FAIL] flow-e-keyboard-nav                -> find={find_focused} s={sources_on} "
            f"space={preview_before}->{preview_after} esc={unpinned_after_esc} ledger={first_active!r}->{second_active!r}"
        )
    elif not errs:
        print(
            f"[PASS] flow-e-keyboard-nav                -> Board /+s+Space+Esc+Enter -> {wb_path}, "
            f"Ledger ArrowDown {first_active}->{second_active}"
        )


def _suite_f_hostile_fixture(
    cdp: SimpleCDPClient,
    ac_bin: str,
    repo_root: Path,
    tmp_dir: Path,
    failures: list[str],
) -> None:
    """Suite F: Fail-closed browser smoke pass over the separate `--scenario hostile` fixture."""
    hostile_dir = tmp_dir / "hostile-ws"
    seed_hostile_workspace(hostile_dir, Path(ac_bin))
    srv_proc: subprocess.Popen[str] | None = None
    try:
        srv_proc, h_url = start_isolated_server(ac_bin, hostile_dir, repo_root, tmp_dir / "srv-hostile")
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
            _suite_c_library_verify_and_audit(cdp, mut_url, mut_ws, failures)
            _suite_d_settings_wcag_warning(cdp, mut_url, failures)
            run_settings_overlay_suite(cdp, mut_url, failures)
            run_manuscript_interactive_suite(cdp, mut_url, mut_ws, failures)
            _suite_e_board_and_ledger_keyboard(cdp, mut_url, failures)
        finally:
            stop_proc(mut_proc)

    _suite_f_hostile_fixture(cdp, ac_bin, repo_root, tmp_dir, failures)
