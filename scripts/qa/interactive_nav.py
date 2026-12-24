"""Read-only browser interactive suites (Board HUD, Workbench sash/nav/Lean, boot/appearance)."""

from __future__ import annotations

from qa.cdp import (
    SimpleCDPClient,
    check_cdp_errors as _check_errors,
    eval_js,
    navigate_and_wait,
    wait_raf_settled,
    wait_until,
)


def run_nav_suites(cdp: SimpleCDPClient, base_url: str, failures: list[str]) -> None:
    """Run read-only interactive Suites 1 through 6 against `base_url`."""
    # 1. Board HUD, source paper stacks, preview drawer, and hotkeys
    navigate_and_wait(cdp, f"{base_url}/t/spectral-gap/graph")
    gval = eval_js(
        cdp,
        """(() => {
              const stage = document.getElementById('cb-stage');
              const noClearBtn = !document.getElementById('cb-insp-clear');
              const defaultOpen = document.getElementById('cb-preview-drawer')?.classList.contains('is-open');
              const hasEmptyText = (document.getElementById('cb-preview-drawer')?.textContent || '').includes('No node selected.');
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
              const firstEdge = document.querySelector('#cb-stack-edges path[data-from^="src:bourgain-gamburd-2008#"]');
              const edgeBefore = firstEdge ? firstEdge.getAttribute('d') : '';
              if (sc) {
                sc.scrollTop = 90;
                sc.dispatchEvent(new Event('scroll'));
              }
              document.dispatchEvent(new KeyboardEvent('keydown', { key: 'f', bubbles: true }));
              const tfAfterFront = stage ? stage.style.transform : '';
              const frontierOn = document.getElementById('cb-frontier-btn')?.classList.contains('is-on');
              document.dispatchEvent(new KeyboardEvent('keydown', { key: 'f', bubbles: true }));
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
    ) or {}
    drawer_loaded = wait_until(
        cdp,
        "document.querySelector('#cb-preview-drawer.is-open .cb-preview-math-col.prose') !== null",
    )
    drawer_check = eval_js(
        cdp,
        """(() => {
              const d = document.getElementById('cb-preview-drawer');
              const mc = d?.querySelector('.cb-preview-math-col.prose');
              const firstEdge = document.querySelector('#cb-stack-edges path[data-from^="src:bourgain-gamburd-2008#"]');
              return {
                hasMathCol: !!mc,
                hasCtxCol: !!d?.querySelector('.cb-preview-ctx-col'),
                mathFullWidth: mc ? (getComputedStyle(mc).maxWidth === 'none' && mc.getBoundingClientRect().width > window.innerWidth * 0.6) : false,
                edgeAfter: firstEdge ? firstEdge.getAttribute('d') : '',
                katexErrs: d?.querySelectorAll('.katex-error').length || 0
              };
            })()""",
    ) or {}
    edge_bent = bool(gval.get("edgeBefore")) and gval.get("edgeBefore") != drawer_check.get("edgeAfter")
    suite1_errs = _check_errors(cdp, base_url, "board-hud-stacks-drawer", failures)
    if (
        not drawer_loaded
        or not gval.get("noClearBtn")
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
        failures.append(f"board-hud-stacks-drawer: drawer_loaded={drawer_loaded} unexpected {gval!r} drawer={drawer_check!r} edge_bent={edge_bent}")
        print(f"[FAIL] board-hud-stacks-drawer            -> drawer_loaded={drawer_loaded} {gval!r} drawer={drawer_check!r} edge_bent={edge_bent}")
    elif not suite1_errs:
        print(f"[PASS] board-hud-stacks-drawer            -> 0 leaked edges, 0 camera jump, default-open full-width drawer, scrollable {gval['frameH']}px stack + live-bending arrows ok")

    # 2. IDE drag-resizable sash + snap-collapse + double-click reset on Lab
    navigate_and_wait(cdp, f"{base_url}/t/spectral-gap/notes?file=scratch.md")
    sash_box = eval_js(
        cdp,
        """(() => {
              localStorage.removeItem('autocrank_left_w');
              const rail = document.querySelector('.left-rail');
              const sash = document.querySelector('[data-sash="left"]');
              if (!rail || !sash) return null;
              const r = sash.getBoundingClientRect();
              return { w0: Math.round(rail.getBoundingClientRect().width), sx: r.left + r.width / 2, sy: r.top + 120 };
            })()""",
    )
    sash_res = {"ok": False}
    if sash_box:
        sx = sash_box["sx"]
        sy = sash_box["sy"]
        cdp.call("Input.dispatchMouseEvent", {"type": "mousePressed", "x": sx, "y": sy, "button": "left", "buttons": 1, "clickCount": 1})
        cdp.call("Input.dispatchMouseEvent", {"type": "mouseMoved", "x": sx + 64, "y": sy, "buttons": 1})
        cdp.call("Input.dispatchMouseEvent", {"type": "mouseReleased", "x": sx + 64, "y": sy, "button": "left", "buttons": 0, "clickCount": 1})
        wait_raf_settled(cdp, frames=1)
        w_grow = eval_js(cdp, "Math.round(document.querySelector('.left-rail').getBoundingClientRect().width)") or 0
        sx2 = sx + 64
        cdp.call("Input.dispatchMouseEvent", {"type": "mousePressed", "x": sx2, "y": sy, "button": "left", "buttons": 1, "clickCount": 1})
        cdp.call("Input.dispatchMouseEvent", {"type": "mouseMoved", "x": 40, "y": sy, "buttons": 1})
        cdp.call("Input.dispatchMouseEvent", {"type": "mouseReleased", "x": 40, "y": sy, "button": "left", "buttons": 0, "clickCount": 1})
        wait_raf_settled(cdp, frames=1)
        collapsed = bool(eval_js(cdp, "document.querySelector('.shell-3col')?.getAttribute('data-hide-left') === '1'"))
        eval_js(
            cdp,
            "document.querySelector('[data-sash=\"left\"]').dispatchEvent(new MouseEvent('dblclick', { bubbles: true }))",
            return_by_value=False,
        )
        wait_raf_settled(cdp, frames=1)
        after_reset = eval_js(
            cdp,
            "({ restored: document.querySelector('.shell-3col')?.getAttribute('data-hide-left') !== '1', wReset: Math.round(document.querySelector('.left-rail').getBoundingClientRect().width) })",
        ) or {}
        sash_res = {
            "ok": True,
            "w0": sash_box["w0"],
            "wGrow": w_grow,
            "collapsed": collapsed,
            "restored": after_reset.get("restored", False),
            "wReset": after_reset.get("wReset", 0),
        }
    suite2_errs = _check_errors(cdp, base_url, "lab-sash-drag-collapse", failures)
    if (
        not sash_res.get("ok")
        or sash_res.get("wGrow", 0) <= sash_res.get("w0", 999) + 30
        or not sash_res.get("collapsed")
        or not sash_res.get("restored")
    ):
        failures.append(f"lab-sash-drag-collapse: unexpected {sash_res!r}")
        print(f"[FAIL] lab-sash-drag-collapse             -> {sash_res!r}")
    elif not suite2_errs:
        print(f"[PASS] lab-sash-drag-collapse             -> {sash_res['w0']}px -> {sash_res['wGrow']}px -> collapsed -> reset {sash_res['wReset']}px")

    # 5. Card Studio Modal unified sash drag + in-modal DAG navigation + Back stack (0 page reloads)
    navigate_and_wait(cdp, f"{base_url}/t/spectral-gap/graph?card=mixing-time-corollary")
    cm_ready = wait_until(
        cdp,
        "document.querySelector('#card-modal[open] [data-cm-card=\"spectral-gap/mixing-time-corollary\"]') !== null",
        timeout=5.0,
    )
    cm_sash = eval_js(
        cdp,
        """(() => {
              window.__cmNavToken = 'cm-alive-1';
              localStorage.removeItem('autocrank_cm_right_w');
              const right = document.querySelector('#card-modal .cm-right-col');
              const sash = document.getElementById('cm-sash');
              if (!right || !sash) return null;
              const r = sash.getBoundingClientRect();
              return { w0: Math.round(right.getBoundingClientRect().width), sx: r.left + r.width / 2, sy: r.top + 120 };
            })()""",
    )
    cm_w_grow = 0
    if cm_sash:
        sx, sy = cm_sash["sx"], cm_sash["sy"]
        cdp.call("Input.dispatchMouseEvent", {"type": "mousePressed", "x": sx, "y": sy, "button": "left", "buttons": 1, "clickCount": 1})
        cdp.call("Input.dispatchMouseEvent", {"type": "mouseMoved", "x": sx - 80, "y": sy, "buttons": 1})
        cdp.call("Input.dispatchMouseEvent", {"type": "mouseReleased", "x": sx - 80, "y": sy, "button": "left", "buttons": 0, "clickCount": 1})
        wait_raf_settled(cdp, frames=1)
        cm_w_grow = eval_js(cdp, "Math.round(document.querySelector('#card-modal .cm-right-col')?.getBoundingClientRect().width || 0)") or 0
    next_chip = eval_js(
        cdp,
        "document.querySelector('#card-modal .cm-right-col [data-card-modal]')?.getAttribute('data-card-modal') || ''",
    ) or ""
    eval_js(
        cdp,
        "document.querySelector('#card-modal .cm-right-col [data-card-modal]')?.click()",
        return_by_value=False,
    )
    cm_w1 = bool(next_chip) and wait_until(
        cdp,
        f"document.querySelector('#card-modal [data-cm-card=\"{next_chip}\"]') !== null && !document.querySelector('#card-modal [data-cm-back]')?.hidden",
        timeout=5.0,
    )
    eval_js(cdp, "document.querySelector('#card-modal [data-cm-back]')?.click()", return_by_value=False)
    cm_w2 = wait_until(
        cdp,
        "document.querySelector('#card-modal [data-cm-card=\"spectral-gap/mixing-time-corollary\"]') !== null && !!document.querySelector('#card-modal [data-cm-back]')?.hidden",
        timeout=5.0,
    )
    cm_res = eval_js(
        cdp,
        """(() => ({
              token: window.__cmNavToken,
              katex: document.querySelectorAll('#card-modal .katex').length,
              rightW: Math.round(document.querySelector('#card-modal .cm-right-col')?.getBoundingClientRect().width || 0),
              savedW: localStorage.getItem('autocrank_cm_right_w') || '',
              showBoardHidden: !!document.querySelector('#card-modal [data-cm-show-board]')?.hidden,
              strippedQuery: !location.search.includes('card='),
            }))()""",
    ) or {}
    eval_js(cdp, "localStorage.removeItem('autocrank_cm_right_w')", return_by_value=False)
    suite5_errs = _check_errors(cdp, base_url, "card-studio-sash-and-dag-nav", failures)
    if (
        not (cm_ready and cm_w1 and cm_w2 and cm_sash)
        or cm_res.get("token") != "cm-alive-1"
        or cm_w_grow <= cm_sash.get("w0", 999) + 30
        or cm_res.get("katex", 0) < 1
        or not cm_res.get("showBoardHidden")
        or not cm_res.get("strippedQuery")
    ):
        failures.append(f"card-studio-sash-and-dag-nav: ready={cm_ready} waits={(cm_w1, cm_w2)} sash={cm_sash!r} grow={cm_w_grow} res={cm_res!r}")
        print(f"[FAIL] card-studio-sash-and-dag-nav       -> ready={cm_ready} waits={(cm_w1, cm_w2)} grow={cm_w_grow} res={cm_res!r}")
    elif not suite5_errs:
        print(f"[PASS] card-studio-sash-and-dag-nav       -> 0 reloads, sash {cm_sash['w0']}px->{cm_w_grow}px, DAG->{next_chip}->Back ok")

    # 5b. Card modal Compact/Expanded notation toggle (click + Shift+E) and pinned symbol popover
    eval_js(
        cdp,
        "localStorage.removeItem('autocrank_notation_mode')",
        return_by_value=False,
    )
    navigate_and_wait(cdp, f"{base_url}/t/spectral-gap/graph?card=cheeger-inequality")
    not_ready = wait_until(
        cdp,
        "document.querySelector('#card-modal[open] .katex [data-ac-sym^=\"e\"]') !== null "
        "&& document.querySelector('#card-modal [data-ac-notation-toggle]') !== null",
        timeout=5.0,
    )
    not_res = eval_js(
        cdp,
        """(() => {
              const toggle = document.querySelector('#card-modal [data-ac-notation-toggle]');
              const sym = document.querySelector('#card-modal .katex [data-ac-sym^="e"]');
              if (!toggle || !sym) return { ok: false };
              sym.click();
              const pop = document.querySelector('.ac-sym-pop');
              const popShown = !!pop && !pop.hidden && !!pop.querySelector('.ac-sym-pop-exp .katex');
              pop?.querySelector('[data-pop-close]')?.click();
              const popClosed = !pop || pop.hidden;
              const compactPressed = toggle.getAttribute('aria-pressed');
              toggle.click();
              const expandedPressed = toggle.getAttribute('aria-pressed');
              const expandedAttr = document.documentElement.getAttribute('data-notation-mode');
              const katexErrsExp = document.querySelectorAll('#card-modal .katex-error').length;
              document.dispatchEvent(new KeyboardEvent('keydown', { key: 'E', shiftKey: true, bubbles: true }));
              const afterShiftE = toggle.getAttribute('aria-pressed');
              return {
                ok: true, popShown, popClosed, compactPressed, expandedPressed,
                expandedAttr, katexErrsExp, afterShiftE,
              };
            })()""",
    ) or {}
    eval_js(cdp, "localStorage.removeItem('autocrank_notation_mode')", return_by_value=False)
    suite5b_errs = _check_errors(cdp, base_url, "card-modal-notation-toggle-popover", failures)
    if (
        not not_ready
        or not not_res.get("ok")
        or not not_res.get("popShown")
        or not not_res.get("popClosed")
        or not_res.get("compactPressed") != "false"
        or not_res.get("expandedPressed") != "true"
        or not_res.get("expandedAttr") != "expanded"
        or not_res.get("katexErrsExp", 1) != 0
        or not_res.get("afterShiftE") != "false"
    ):
        failures.append(f"card-modal-notation-toggle-popover: ready={not_ready} res={not_res!r}")
        print(f"[FAIL] card-modal-notation-toggle-popover -> ready={not_ready} res={not_res!r}")
    elif not suite5b_errs:
        print("[PASS] card-modal-notation-toggle-popover -> pinned popover, Compact/Expanded click + Shift+E, 0 KaTeX errors")

    # 5c. shellConfig.acConventions present outside #card-modal + Manuscript macro autocomplete
    navigate_and_wait(cdp, f"{base_url}/manuscript/sl2-spectral-gap")
    ms_ac_ready = wait_until(
        cdp,
        "document.querySelector('.ms-card-slab[data-ms-slot]') !== null",
        timeout=5.0,
    )
    ac_res = eval_js(
        cdp,
        """(() => {
              const convs = window.Autocrank?.shellConfig?.acConventions;
              const convCount = Array.isArray(convs) ? convs.length : 0;
              const slab = document.querySelector('.ms-card-slab[data-ms-slot="spectral-gap/cheeger-inequality:statement"]')
                || document.querySelector('.ms-card-slab[data-ms-slot]');
              slab?.click();
              const edBtn = slab?.querySelector('[data-ms-edit-slot]');
              edBtn?.click();
              return { convCount, clickedEdit: !!edBtn };
            })()""",
    ) or {}
    ms_ta_open = wait_until(
        cdp,
        "document.querySelector('.ms-slab-editor:not([hidden]) textarea') !== null",
        timeout=4.0,
    )
    ms_ac_items = 0
    if ms_ta_open:
        eval_js(
            cdp,
            """(() => {
                  const ta = document.querySelector('.ms-slab-editor:not([hidden]) textarea');
                  if (!ta) return;
                  ta.focus();
                  ta.value = 'Check \\\\sg';
                  ta.selectionStart = ta.selectionEnd = ta.value.length;
                  ta.dispatchEvent(new Event('input', { bubbles: true }));
                })()""",
            return_by_value=False,
        )
        wait_until(
            cdp,
            "document.querySelectorAll('#ms-ac-pop:not([hidden]) [data-ms-ac-idx]').length >= 1",
            timeout=3.0,
        )
        ms_ac_items = eval_js(
            cdp,
            """(() => {
                  const n = document.querySelectorAll('#ms-ac-pop:not([hidden]) [data-ms-ac-idx]').length;
                  document.querySelector('.ms-slab-editor:not([hidden]) [data-ms-slot-cancel]')?.click();
                  window.Autocrank.dirty = false;
                  return n;
                })()""",
        ) or 0
    suite5c_errs = _check_errors(cdp, base_url, "shell-ac-conventions-and-manuscript-ac", failures)
    if (
        not ms_ac_ready
        or ac_res.get("convCount", 0) < 6
        or not ms_ta_open
        or ms_ac_items < 1
    ):
        failures.append(
            f"shell-ac-conventions-and-manuscript-ac: ready={ms_ac_ready} ac={ac_res!r} "
            f"ta={ms_ta_open} items={ms_ac_items}"
        )
        print(
            f"[FAIL] shell-ac-conventions-and-manuscript-ac -> ready={ms_ac_ready} ac={ac_res!r} "
            f"ta={ms_ta_open} items={ms_ac_items}"
        )
    elif not suite5c_errs:
        print(
            f"[PASS] shell-ac-conventions-and-manuscript-ac -> shellConfig.acConventions={ac_res['convCount']}, "
            f"Manuscript \\sg autocomplete ({ms_ac_items} hit(s)), 0 JS errors"
        )

    # 6. Card Studio Modal Lean companion tab + navigation to non-Lean card
    navigate_and_wait(cdp, f"{base_url}/t/spectral-gap/graph?card=quasirandom-multiplicity")
    lean_open = wait_until(
        cdp,
        "document.querySelector('#card-modal[open] [data-cm-tab=\"lean\"]') !== null",
        timeout=5.0,
    )
    lean_res = eval_js(
        cdp,
        """(() => {
              document.querySelector('#card-modal [data-cm-tab="lean"]')?.click();
              const lp = document.querySelector('#card-modal [data-cm-panel="lean"]');
              const lr = lp ? lp.getBoundingClientRect() : null;
              return {
                leanShown: !!(lp && !lp.hidden),
                leanW: lr ? Math.round(lr.width) : 0,
                targetLines: document.querySelectorAll('#card-modal [data-cm-panel="lean"] .cm-lean-hl').length,
                katexErrsInLean: document.querySelectorAll('#card-modal [data-cm-panel="lean"] .katex-error, #card-modal [data-cm-panel="lean"] .katex').length,
              };
            })()""",
    ) or {}
    eval_js(cdp, "window.Autocrank.openCardModal('spectral-gap/flattening-lemma')", return_by_value=False)
    lean_w = wait_until(
        cdp,
        "document.querySelector('#card-modal [data-cm-card=\"spectral-gap/flattening-lemma\"]') !== null",
        timeout=5.0,
    )
    lean_fallback = eval_js(
        cdp,
        """(() => ({
              hasLeanBtn: !!document.querySelector('#card-modal [data-cm-tab="lean"]'),
              auditVis: !!document.querySelector('#card-modal [data-cm-panel="audit"]:not([hidden])'),
            }))()""",
    ) or {}
    suite6_errs = _check_errors(cdp, base_url, "card-studio-lean-tab", failures)
    if (
        not (lean_open and lean_w)
        or not lean_res.get("leanShown")
        or lean_res.get("leanW", 0) < 200
        or lean_res.get("targetLines", 0) < 1
        or lean_res.get("katexErrsInLean", 1) != 0
        or lean_fallback.get("hasLeanBtn")
        or not lean_fallback.get("auditVis")
    ):
        failures.append(f"card-studio-lean-tab: open={lean_open} lean_w={lean_w} lean={lean_res!r} fallback={lean_fallback!r}")
        print(f"[FAIL] card-studio-lean-tab               -> lean={lean_res!r} fallback={lean_fallback!r}")
    elif not suite6_errs:
        print(f"[PASS] card-studio-lean-tab               -> Lean tab {lean_res['leanW']}px, {lean_res['targetLines']} highlighted line(s), non-Lean fallback ok")

    # 7. Saved Library split ratio, Library PDF reveal, live appearance API, and Settings trigger hook
    eval_js(cdp, "localStorage.setItem('autocrank_lib_split_pct', '42')", return_by_value=False)
    navigate_and_wait(cdp, f"{base_url}/library/bourgain-gamburd-2008/e/prop-4-1-trace?t=spectral-gap")
    pdf_ready = wait_until(
        cdp,
        "(() => { const c = document.getElementById('lib-doc-canvas'); if (!c) return false; if (c.querySelector('img.lib-pdf-page-img')) return true; const f = c.querySelector('iframe.pdf-frame.is-active'); return !!f && c.querySelector('[data-pdf-ready=\"1\"]') !== null; })()",
    )
    coh_lib = eval_js(
        cdp,
        """(() => {
              const sp = document.getElementById('lib-split-two');
              const splitPct = sp ? sp.style.getPropertyValue('--lib-split-pct').trim() : '';
              const selT = document.querySelector('header.topbar select[data-switch-thread="1"]')?.value || '';
              localStorage.removeItem('autocrank_lib_split_pct');
              return { splitPct, selT, jsBoot: document.documentElement.classList.contains('js-boot') };
            })()""",
    ) or {}
    navigate_and_wait(cdp, f"{base_url}/t/spectral-gap/notes?file=scratch.md")
    coh_app = eval_js(
        cdp,
        """(() => {
              const origTheme = document.documentElement.getAttribute('data-theme') || 'default';
              const origScheme = document.documentElement.getAttribute('data-color-scheme') || 'system';
              const origWidth = document.documentElement.getAttribute('data-preview-width') || 'wide';
              const origEd = document.documentElement.getAttribute('data-editor-default') || 'auto';
              let evFired = false;
              const onEv = () => { evFired = true; };
              document.addEventListener('autocrank:appearance', onEv, { once: true });
              window.Autocrank.applyAppearance({
                theme: 'custom',
                color_scheme: 'light',
                preview_width: 'standard',
                custom_theme: { light: { live: '#2800ff' }, dark: { live: '#00efff' } }
              });
              const styleText = document.getElementById('autocrank-custom-theme')?.textContent || '';
              const metaCs = document.querySelector('meta[name="color-scheme"]')?.getAttribute('content') || '';
              document.querySelector('[data-mode-btn="edit"]')?.click();
              window.Autocrank.applyAppearance({ editor_default: 'preview' });
              const stayedMode = document.getElementById('split-ws')?.getAttribute('data-view-mode') === 'preview';
              window.Autocrank.applyAppearance({
                theme: origTheme, color_scheme: origScheme, preview_width: origWidth, editor_default: origEd, custom_theme: null
              });
              let overlayOpened = false;
              const origOpenOverlay = window.Autocrank.openSettingsOverlay;
              window.Autocrank.dirty = true;
              window.Autocrank.openSettingsOverlay = () => { overlayOpened = true; };
              document.querySelector('[data-settings-trigger="1"]')?.click();
              const keptDirty = window.Autocrank.dirty === true;
              window.Autocrank.openSettingsOverlay = origOpenOverlay;
              window.Autocrank.dirty = false;
              return {
                evFired,
                hasCustomCss: styleText.includes('#2800ff') && styleText.includes('#00efff'),
                metaCs,
                stayedMode,
                overlayOpened,
                keptDirty,
                restoredTheme: document.documentElement.getAttribute('data-theme') === origTheme
              };
            })()""",
    ) or {}
    suite7_errs = _check_errors(cdp, base_url, "cohesion-boot-and-appearance", failures)
    if (
        not pdf_ready
        or coh_lib.get("splitPct") != "42%"
        or coh_lib.get("selT") != "spectral-gap"
        or not coh_lib.get("jsBoot")
        or not coh_app.get("evFired")
        or not coh_app.get("hasCustomCss")
        or coh_app.get("metaCs") != "light"
        or not coh_app.get("stayedMode")
        or not coh_app.get("overlayOpened")
        or not coh_app.get("keptDirty")
        or not coh_app.get("restoredTheme")
    ):
        failures.append(f"cohesion-boot-and-appearance: pdf_ready={pdf_ready} lib={coh_lib!r} app={coh_app!r}")
        print(f"[FAIL] cohesion-boot-and-appearance       -> pdf_ready={pdf_ready} lib={coh_lib!r} app={coh_app!r}")
    elif not suite7_errs:
        print(f"[PASS] cohesion-boot-and-appearance       -> splitPct={coh_lib['splitPct']}, PDF ready, live appearance + settings hook ok")
