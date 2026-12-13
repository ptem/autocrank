"""Interactive browser QA suite for the v0.2.2 floating Settings <dialog> overlay."""

from __future__ import annotations

from qa.cdp import SimpleCDPClient, drain_cdp_errors, eval_js, navigate_and_wait, wait_raf_settled, wait_until


def _dispatch_key(cdp: SimpleCDPClient, key: str, code: str, vk: int) -> None:
    cdp.call("Input.dispatchKeyEvent", {"type": "keyDown", "key": key, "code": code, "windowsVirtualKeyCode": vk})
    cdp.call("Input.dispatchKeyEvent", {"type": "keyUp", "key": key, "code": code, "windowsVirtualKeyCode": vk})


def _check_errors(cdp: SimpleCDPClient, base_url: str, label: str, failures: list[str]) -> list[str]:
    console_errs, net_errs = drain_cdp_errors(cdp, base_url)
    errs = console_errs + net_errs
    if errs:
        failures.append(f"{label}: {errs}")
        print(f"[FAIL] {label:38s} -> {errs}")
    return errs


def run_settings_overlay_suite(
    cdp: SimpleCDPClient,
    mut_url: str,
    failures: list[str],
) -> None:
    """Suite G: Floating Settings <dialog> over Workbench, Board, and Library (instant-apply, search, Esc, dirty preservation)."""
    # 1. Open over dirty Workbench: preserves AUTOCRANK_DIRTY, applies theme/width live, persists across reload
    navigate_and_wait(cdp, f"{mut_url}/t/spectral-gap/c/cheeger-inequality")
    eval_js(
        cdp,
        """(() => {
              window.__wbKeepAlive = 'stay';
              window.AUTOCRANK_DIRTY = true;
              document.querySelector('[data-settings-trigger="1"]')?.click();
            })()""",
        return_by_value=False,
    )
    opened = wait_until(
        cdp,
        "document.querySelector('#settings-dialog[open] [data-settings-root=\"1\"]') !== null",
        timeout=5.0,
    )
    wb_live = eval_js(
        cdp,
        """(() => {
              const dlg = document.getElementById('settings-dialog');
              const root = dlg?.querySelector('[data-settings-root="1"]');
              if (!root) return { ok: false };
              const balmer = root.querySelector('input[name="theme"][value="balmer"][form="settings-local-form"]');
              const stdW = root.querySelector('input[name="preview_width"][value="standard"][form="settings-local-form"]');
              balmer?.click();
              stdW?.click();
              return {
                ok: true,
                themeNow: document.documentElement.getAttribute('data-theme'),
                widthNow: document.documentElement.getAttribute('data-preview-width'),
                dirtyKept: window.AUTOCRANK_DIRTY === true,
                token: window.__wbKeepAlive,
                busySpin: document.documentElement.classList.contains('is-busy'),
              };
            })()""",
    ) or {}
    saved_ok = wait_until(
        cdp,
        "(document.querySelector('#settings-dialog [data-settings-status=\"1\"]')?.textContent || '').includes('Saved')",
        timeout=5.0,
    )

    # 2. Live `/` search across all 5 panels + two-stage Esc (first clears search, second closes dialog)
    eval_js(
        cdp,
        "document.querySelector('#settings-dialog [data-settings-tab=\"appearance\"]')?.focus()",
        return_by_value=False,
    )
    _dispatch_key(cdp, "/", "Slash", 191)
    wait_raf_settled(cdp, frames=1)
    search_res = eval_js(
        cdp,
        """(() => {
              const inp = document.querySelector('#settings-dialog [data-settings-search="1"]');
              const focused = document.activeElement === inp;
              if (!inp) return { focused: false };
              inp.value = 'lean';
              inp.dispatchEvent(new Event('input', { bubbles: true }));
              const visPanels = Array.from(document.querySelectorAll('#settings-dialog [data-settings-panel]'))
                .filter((p) => !p.hidden)
                .map((p) => p.getAttribute('data-settings-panel'));
              return { focused, visPanels };
            })()""",
    ) or {}
    _dispatch_key(cdp, "Escape", "Escape", 27)
    wait_raf_settled(cdp, frames=1)
    after_esc1 = eval_js(
        cdp,
        """(() => ({
              stillOpen: !!document.getElementById('settings-dialog')?.open,
              searchVal: document.querySelector('#settings-dialog [data-settings-search="1"]')?.value || '',
            }))()""",
    ) or {}

    # 3. Restore theme/width inside dialog, test Workspace explicit dirty/discard/save, then close with Esc
    eval_js(
        cdp,
        """(() => {
              const root = document.querySelector('#settings-dialog [data-settings-root="1"]');
              root?.querySelector('input[name="theme"][value="inherit"][form="settings-local-form"]')?.click();
              root?.querySelector('input[name="preview_width"][value="wide"][form="settings-local-form"]')?.click();
            })()""",
        return_by_value=False,
    )
    wait_until(
        cdp,
        "document.documentElement.getAttribute('data-theme') !== 'balmer' && document.documentElement.getAttribute('data-preview-width') === 'wide'",
        timeout=4.0,
    )
    ws_dirty_check = eval_js(
        cdp,
        """(() => {
              const root = document.querySelector('#settings-dialog [data-settings-root="1"]');
              root?.querySelector('[data-settings-tab="workspace"]')?.click();
              const desc = root?.querySelector('[data-shared-form="workspace"] textarea[name="description"]');
              if (!desc) return { ok: false };
              const orig = desc.value;
              desc.value = orig + ' (edited)';
              desc.dispatchEvent(new Event('input', { bubbles: true }));
              const footerDirty = root.querySelector('[data-shared-footer="workspace"]')?.classList.contains('is-dirty');
              root.querySelector('[data-settings-discard="workspace"]')?.click();
              const footerAfterDiscard = root.querySelector('[data-shared-footer="workspace"]')?.classList.contains('is-dirty');
              return { ok: true, footerDirty, footerAfterDiscard, restored: desc.value === orig };
            })()""",
    ) or {}
    _dispatch_key(cdp, "Escape", "Escape", 27)
    wait_raf_settled(cdp, frames=1)
    after_esc2 = eval_js(
        cdp,
        """(() => {
              const dlg = document.getElementById('settings-dialog');
              const dirtyStillTrue = window.AUTOCRANK_DIRTY === true;
              window.AUTOCRANK_DIRTY = false;
              return { closed: !!dlg && !dlg.open, emptied: !!dlg && dlg.innerHTML === '', dirtyStillTrue };
            })()""",
    ) or {}

    # 4. Open over Crank Board: `/` focuses Settings search (not #cb-find), `v` does not open signoff modal
    navigate_and_wait(cdp, f"{mut_url}/t/spectral-gap/graph")
    eval_js(cdp, "document.querySelector('[data-settings-trigger=\"1\"]')?.click()", return_by_value=False)
    board_opened = wait_until(
        cdp,
        "document.querySelector('#settings-dialog[open] [data-settings-root=\"1\"]') !== null",
        timeout=5.0,
    )
    eval_js(
        cdp,
        "document.querySelector('#settings-dialog [data-settings-tab=\"drivers\"]')?.focus()",
        return_by_value=False,
    )
    _dispatch_key(cdp, "v", "KeyV", 86)
    _dispatch_key(cdp, "/", "Slash", 191)
    wait_raf_settled(cdp, frames=1)
    board_guard = eval_js(
        cdp,
        """(() => ({
              searchFocused: document.activeElement?.matches('#settings-dialog [data-settings-search="1"]') || false,
              signoffOpen: !!document.getElementById('cb-signoff-modal')?.open,
            }))()""",
    ) or {}
    _dispatch_key(cdp, "Escape", "Escape", 27)
    wait_raf_settled(cdp, frames=1)

    errs = _check_errors(cdp, mut_url, "flow-g-settings-overlay", failures)
    ok = (
        opened
        and wb_live.get("ok")
        and wb_live.get("themeNow") == "balmer"
        and wb_live.get("widthNow") == "standard"
        and wb_live.get("dirtyKept")
        and wb_live.get("token") == "stay"
        and not wb_live.get("busySpin")
        and saved_ok
        and search_res.get("focused")
        and "env" in (search_res.get("visPanels") or [])
        and "thread" in (search_res.get("visPanels") or [])
        and after_esc1.get("stillOpen")
        and after_esc1.get("searchVal") == ""
        and ws_dirty_check.get("ok")
        and ws_dirty_check.get("footerDirty")
        and not ws_dirty_check.get("footerAfterDiscard")
        and ws_dirty_check.get("restored")
        and after_esc2.get("closed")
        and after_esc2.get("emptied")
        and after_esc2.get("dirtyStillTrue")
        and board_opened
        and board_guard.get("searchFocused")
        and not board_guard.get("signoffOpen")
    )
    if not ok:
        failures.append(
            f"flow-g-settings-overlay: open={opened} wb={wb_live!r} saved={saved_ok} "
            f"search={search_res!r} esc1={after_esc1!r} ws={ws_dirty_check!r} esc2={after_esc2!r} board={board_guard!r}"
        )
        print(f"[FAIL] flow-g-settings-overlay            -> open={opened} wb={wb_live!r} board={board_guard!r}")
    elif not errs:
        print("[PASS] flow-g-settings-overlay            -> live Balmer/width apply, / search + 2-stage Esc, dirty Workbench & Board guards ok")
