"""Read-only browser interactive suites 1 through 6 (Board HUD, sash, Library, Workbench, Lean)."""

from __future__ import annotations

from qa.cdp import (
    SimpleCDPClient,
    drain_cdp_errors,
    eval_js,
    navigate_and_wait,
    wait_raf_settled,
    wait_until,
)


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


def run_nav_suites(cdp: SimpleCDPClient, base_url: str, failures: list[str]) -> None:
    """Run read-only interactive Suites 1 through 6 against `base_url`."""
    # 1. Board HUD, Layer -1 stacks, preview drawer, and hotkeys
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

    # 2. IDE drag-resizable sash + snap-collapse + double-click reset on Workbench
    navigate_and_wait(cdp, f"{base_url}/t/spectral-gap/c/mixing-time-corollary")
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
    suite2_errs = _check_errors(cdp, base_url, "workbench-sash-drag-collapse", failures)
    if (
        not sash_res.get("ok")
        or sash_res.get("wGrow", 0) <= sash_res.get("w0", 999) + 30
        or not sash_res.get("collapsed")
        or not sash_res.get("restored")
    ):
        failures.append(f"workbench-sash-drag-collapse: unexpected {sash_res!r}")
        print(f"[FAIL] workbench-sash-drag-collapse       -> {sash_res!r}")
    elif not suite2_errs:
        print(f"[PASS] workbench-sash-drag-collapse       -> {sash_res['w0']}px -> {sash_res['wGrow']}px -> collapsed -> reset {sash_res['wReset']}px")

    # 3. Unified collapsible Library tree status filters (All | Todo | Susp | Clean)
    navigate_and_wait(cdp, f"{base_url}/library/bourgain-gamburd-2008/e/prop-4-1-trace")
    lib_res = eval_js(
        cdp,
        """(() => {
              const allCards = document.querySelectorAll('.lib-ex-card').length;
              document.querySelector('[data-lib-filter="clean"]').click();
              const cleanVis = Array.from(document.querySelectorAll('.lib-ex-card')).filter(el => !el.hidden).length;
              document.querySelector('[data-lib-filter="todo"]').click();
              const todoVis = Array.from(document.querySelectorAll('.lib-ex-card')).filter(el => !el.hidden).length;
              document.querySelector('[data-lib-filter="suspect"]').click();
              const suspVis = Array.from(document.querySelectorAll('.lib-ex-card')).filter(el => !el.hidden).length;
              document.querySelector('[data-lib-filter="all"]').click();
              const restoredVis = Array.from(document.querySelectorAll('.lib-ex-card')).filter(el => !el.hidden).length;
              const previewPost = document.querySelector('textarea[name="raw_text"]')?.getAttribute('hx-post') || '';
              const previewText = document.getElementById('ex-preview')?.textContent || '';
              return { allCards, cleanVis, todoVis, suspVis, restoredVis, previewPost, hasRawFm: previewText.includes('+++') };
            })()""",
    ) or {}
    suite3_errs = _check_errors(cdp, base_url, "library-tree-filters", failures)
    if (
        lib_res.get("allCards", 0) < 6
        or lib_res.get("cleanVis", 0) < 5
        or lib_res.get("todoVis", 0) < 1
        or lib_res.get("suspVis", 0) < 1
        or lib_res.get("restoredVis") != lib_res.get("allCards")
        or not str(lib_res.get("previewPost", "")).endswith("/api/preview-excerpt")
        or lib_res.get("hasRawFm", True)
    ):
        failures.append(f"library-tree-filters: unexpected {lib_res!r}")
        print(f"[FAIL] library-tree-filters               -> {lib_res!r}")
    elif not suite3_errs:
        print(f"[PASS] library-tree-filters               -> all={lib_res['allCards']} clean={lib_res['cleanVis']} todo={lib_res['todoVis']} susp={lib_res['suspVis']}")

    # 4. Zero-reload Library excerpt + source switching, persistent PDF iframe, and popstate Back
    eval_js(
        cdp,
        """(() => {
              window.__navToken = 'lib-alive-1';
              const f = document.querySelector('#lib-pdf-stage iframe.pdf-frame.is-active');
              if (f) f.__origFrame = true;
              document.querySelector('.lib-ex-card[data-lib-source="bourgain-gamburd-2008"][data-lib-excerpt="sec-2-setup"]').click();
            })()""",
        return_by_value=False,
    )
    lib_w1 = wait_until(
        cdp,
        "location.pathname === '/library/bourgain-gamburd-2008/e/sec-2-setup'"
        " && document.querySelector('.lib-ex-card.active')?.getAttribute('data-lib-excerpt') === 'sec-2-setup'"
        " && document.querySelectorAll('#lib-pdf-stage iframe.pdf-frame').length === 1"
        " && (document.querySelector('#lib-pdf-stage iframe.pdf-frame.is-active')?.getAttribute('src') || '').includes('page=2')",
    )
    lib_nav1 = eval_js(
        cdp,
        """({
              token: window.__navToken,
              path: location.pathname,
              mode: document.getElementById('lib-pane')?.getAttribute('data-lib-mode'),
              h1: document.querySelector('#lib-head-slot h1')?.textContent || '',
              katex: document.querySelectorAll('#lib-left-slot .katex').length,
              activeEx: document.querySelector('.lib-ex-card.active')?.getAttribute('data-lib-excerpt'),
              activeFrames: document.querySelectorAll('#lib-pdf-stage iframe.pdf-frame.is-active').length,
              totalFrames: document.querySelectorAll('#lib-pdf-stage iframe.pdf-frame').length
            })""",
    ) or {}
    eval_js(
        cdp,
        """(() => {
              const f = document.querySelector('#lib-pdf-stage iframe.pdf-frame.is-active');
              if (f) f.__beforeSource = true;
              document.querySelector('#lib-head-slot .lib-breadcrumb a[href="/library/bourgain-gamburd-2008"]').click();
            })()""",
        return_by_value=False,
    )
    lib_w2 = wait_until(cdp, "document.getElementById('lib-pane')?.getAttribute('data-lib-mode') === 'source'")
    lib_nav2 = eval_js(
        cdp,
        """({
              token: window.__navToken,
              path: location.pathname,
              mode: document.getElementById('lib-pane')?.getAttribute('data-lib-mode'),
              sameIframe: !!(document.querySelector('#lib-pdf-stage iframe.pdf-frame.is-active')?.__beforeSource)
            })""",
    ) or {}
    eval_js(cdp, "history.back()", return_by_value=False)
    lib_w3 = wait_until(cdp, "location.pathname === '/library/bourgain-gamburd-2008/e/sec-2-setup'")
    lib_back = eval_js(
        cdp,
        "({ token: window.__navToken, path: location.pathname, mode: document.getElementById('lib-pane')?.getAttribute('data-lib-mode') })",
    ) or {}
    suite4_errs = _check_errors(cdp, base_url, "library-zero-reload-nav", failures)
    if (
        not (lib_w1 and lib_w2 and lib_w3)
        or lib_nav1.get("token") != "lib-alive-1"
        or lib_nav1.get("path") != "/library/bourgain-gamburd-2008/e/sec-2-setup"
        or lib_nav1.get("activeEx") != "sec-2-setup"
        or lib_nav1.get("katex", 0) < 1
        or lib_nav1.get("activeFrames") != 1
        or lib_nav1.get("totalFrames") != 1
        or lib_nav2.get("token") != "lib-alive-1"
        or lib_nav2.get("mode") != "source"
        or not lib_nav2.get("sameIframe")
        or lib_back.get("token") != "lib-alive-1"
        or lib_back.get("path") != "/library/bourgain-gamburd-2008/e/sec-2-setup"
    ):
        failures.append(f"library-zero-reload-nav: waits={(lib_w1, lib_w2, lib_w3)} nav1={lib_nav1!r} nav2={lib_nav2!r} back={lib_back!r}")
        print(f"[FAIL] library-zero-reload-nav            -> waits={(lib_w1, lib_w2, lib_w3)} nav1={lib_nav1!r} nav2={lib_nav2!r} back={lib_back!r}")
    elif not suite4_errs:
        print("[PASS] library-zero-reload-nav            -> 0 reloads, same-PDF iframe preserved, popstate ok")

    # 5. Zero-reload Workbench card switching
    navigate_and_wait(cdp, f"{base_url}/t/spectral-gap/c/mixing-time-corollary")
    eval_js(
        cdp,
        """(() => {
              window.__navToken = 'wb-alive-1';
              setRailWidth('right', 368, false);
              document.querySelector('.left-rail a.scard[data-card-key="spectral-gap/cheeger-inequality"]').click();
            })()""",
        return_by_value=False,
    )
    wb_w1 = wait_until(cdp, "location.pathname === '/t/spectral-gap/c/cheeger-inequality' && document.querySelector('.left-rail a.scard.active')?.getAttribute('data-card-key') === 'spectral-gap/cheeger-inequality'")
    wb_nav1 = eval_js(
        cdp,
        """({
              token: window.__navToken,
              path: location.pathname,
              h1: document.querySelector('#wb-center h1')?.textContent || '',
              katex: document.querySelectorAll('#wb-center .katex').length,
              activeKey: document.querySelector('.left-rail a.scard.active')?.getAttribute('data-card-key'),
              rightW: Math.round(document.getElementById('wb-right')?.getBoundingClientRect().width || 0)
            })""",
    ) or {}
    eval_js(cdp, "history.back()", return_by_value=False)
    wb_w2 = wait_until(cdp, "location.pathname === '/t/spectral-gap/c/mixing-time-corollary' && document.querySelector('.left-rail a.scard.active')?.getAttribute('data-card-key') === 'spectral-gap/mixing-time-corollary'")
    wb_back = eval_js(
        cdp,
        """({
              token: window.__navToken,
              path: location.pathname,
              activeKey: document.querySelector('.left-rail a.scard.active')?.getAttribute('data-card-key'),
              rightW: Math.round(document.getElementById('wb-right')?.getBoundingClientRect().width || 0)
            })""",
    ) or {}
    suite5_errs = _check_errors(cdp, base_url, "workbench-zero-reload-nav", failures)
    if (
        not (wb_w1 and wb_w2)
        or wb_nav1.get("token") != "wb-alive-1"
        or wb_nav1.get("path") != "/t/spectral-gap/c/cheeger-inequality"
        or wb_nav1.get("activeKey") != "spectral-gap/cheeger-inequality"
        or wb_nav1.get("katex", 0) < 1
        or abs(wb_nav1.get("rightW", 0) - 368) > 2
        or wb_back.get("token") != "wb-alive-1"
        or wb_back.get("path") != "/t/spectral-gap/c/mixing-time-corollary"
        or wb_back.get("activeKey") != "spectral-gap/mixing-time-corollary"
        or abs(wb_back.get("rightW", 0) - 368) > 2
    ):
        failures.append(f"workbench-zero-reload-nav: waits={(wb_w1, wb_w2)} nav1={wb_nav1!r} back={wb_back!r}")
        print(f"[FAIL] workbench-zero-reload-nav          -> waits={(wb_w1, wb_w2)} nav1={wb_nav1!r} back={wb_back!r}")
    elif not suite5_errs:
        print(f"[PASS] workbench-zero-reload-nav          -> 0 reloads, right rail {wb_nav1['rightW']}px preserved, popstate ok")

    # 6. Side-by-side Workbench Lean pane + soft-nav fallback to non-Lean card
    navigate_and_wait(cdp, f"{base_url}/t/spectral-gap/c/quasirandom-multiplicity")
    lean_res = eval_js(
        cdp,
        """(() => {
              window.__leanNavToken = 'lean-alive-1';
              document.querySelector('.lean-inspect-btn').click();
              const ws = document.getElementById('split-ws');
              const prev = document.querySelector('.ws-preview-col');
              const lean = document.querySelector('.ws-lean-col');
              const ed = document.querySelector('.ws-editor-col');
              const pr = prev ? prev.getBoundingClientRect() : null;
              const lr = lean ? lean.getBoundingClientRect() : null;
              return {
                mode: ws?.getAttribute('data-view-mode') || '',
                prevW: pr ? Math.round(pr.width) : 0,
                leanW: lr ? Math.round(lr.width) : 0,
                edHidden: !ed || getComputedStyle(ed).display === 'none',
                targetLines: document.querySelectorAll('.ws-lean-col .lean-line.is-target').length,
                katexErrsInLean: document.querySelectorAll('.ws-lean-col .katex-error, .ws-lean-col .katex').length,
              };
            })()""",
    ) or {}
    eval_js(
        cdp,
        "document.querySelector('.left-rail a.scard[data-card-key=\"spectral-gap/flattening-lemma\"]').click()",
        return_by_value=False,
    )
    lean_w = wait_until(cdp, "location.pathname === '/t/spectral-gap/c/flattening-lemma' && document.querySelector('.left-rail a.scard.active')?.getAttribute('data-card-key') === 'spectral-gap/flattening-lemma'")
    lean_fallback = eval_js(
        cdp,
        """(() => {
              const ws = document.getElementById('split-ws');
              const ed = document.querySelector('.ws-editor-col');
              const prev = document.querySelector('.ws-preview-col');
              return {
                token: window.__leanNavToken,
                mode: ws?.getAttribute('data-view-mode') || '',
                hasLeanBtn: !!document.querySelector('[data-mode-btn="lean"]'),
                edW: ed ? Math.round(ed.getBoundingClientRect().width) : 0,
                prevW: prev ? Math.round(prev.getBoundingClientRect().width) : 0,
              };
            })()""",
    ) or {}
    suite6_errs = _check_errors(cdp, base_url, "workbench-lean-pane", failures)
    if (
        not lean_w
        or lean_res.get("mode") != "lean"
        or lean_res.get("prevW", 0) < 200
        or lean_res.get("leanW", 0) < 200
        or not lean_res.get("edHidden")
        or lean_res.get("targetLines", 0) < 1
        or lean_res.get("katexErrsInLean", 1) != 0
        or lean_fallback.get("token") != "lean-alive-1"
        or lean_fallback.get("mode") == "lean"
        or lean_fallback.get("hasLeanBtn")
        or lean_fallback.get("edW", 0) < 200
        or lean_fallback.get("prevW", 0) < 200
    ):
        failures.append(f"workbench-lean-pane: lean_w={lean_w} lean={lean_res!r} fallback={lean_fallback!r}")
        print(f"[FAIL] workbench-lean-pane                -> lean_w={lean_w} lean={lean_res!r} fallback={lean_fallback!r}")
    elif not suite6_errs:
        print(f"[PASS] workbench-lean-pane                -> side-by-side {lean_res['prevW']}px|{lean_res['leanW']}px, {lean_res['targetLines']} target line(s), soft-nav fallback={lean_fallback['mode']}")

    # 7. Pre-paint boot rail width, Library PDF reveal, live appearance API, and Settings trigger hook
    eval_js(cdp, "localStorage.setItem('autocrank_lib_w', '340')", return_by_value=False)
    navigate_and_wait(cdp, f"{base_url}/library/bourgain-gamburd-2008/e/prop-4-1-trace?t=spectral-gap")
    pdf_ready = wait_until(
        cdp,
        "document.getElementById('lib-pdf-stage')?.getAttribute('data-pdf-ready') === '1'"
        " && parseFloat(getComputedStyle(document.querySelector('#lib-pdf-stage iframe.pdf-frame.is-active')).opacity) >= 0.99",
    )
    coh_lib = eval_js(
        cdp,
        """(() => {
              const rail = document.querySelector('.shell-lib > .left-rail');
              const libW = rail ? Math.round(rail.getBoundingClientRect().width) : 0;
              const selT = document.querySelector('header.topbar select[aria-label="Select thread"]')?.value || '';
              localStorage.removeItem('autocrank_lib_w');
              return { libW, selT, jsBoot: document.documentElement.classList.contains('js-boot') };
            })()""",
    ) or {}
    navigate_and_wait(cdp, f"{base_url}/t/spectral-gap/c/mixing-time-corollary")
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
              window.autocrankApplyAppearance({
                theme: 'custom',
                color_scheme: 'light',
                preview_width: 'standard',
                custom_theme: { light: { live: '#2800ff' }, dark: { live: '#00efff' } }
              });
              const styleText = document.getElementById('autocrank-custom-theme')?.textContent || '';
              const metaCs = document.querySelector('meta[name="color-scheme"]')?.getAttribute('content') || '';
              setViewMode('diff', false);
              window.autocrankApplyAppearance({ editor_default: 'preview' });
              const stayedDiff = document.getElementById('split-ws')?.getAttribute('data-view-mode') === 'diff';
              window.autocrankApplyAppearance({
                theme: origTheme, color_scheme: origScheme, preview_width: origWidth, editor_default: origEd, custom_theme: null
              });
              let overlayOpened = false;
              const origOpenOverlay = window.autocrankOpenSettingsOverlay;
              window.AUTOCRANK_DIRTY = true;
              window.autocrankOpenSettingsOverlay = () => { overlayOpened = true; };
              document.querySelector('[data-settings-trigger="1"]')?.click();
              const keptDirty = window.AUTOCRANK_DIRTY === true;
              window.autocrankOpenSettingsOverlay = origOpenOverlay;
              window.AUTOCRANK_DIRTY = false;
              return {
                evFired,
                hasCustomCss: styleText.includes('#2800ff') && styleText.includes('#00efff'),
                metaCs,
                stayedDiff,
                overlayOpened,
                keptDirty,
                restoredTheme: document.documentElement.getAttribute('data-theme') === origTheme
              };
            })()""",
    ) or {}
    suite7_errs = _check_errors(cdp, base_url, "cohesion-boot-and-appearance", failures)
    if (
        not pdf_ready
        or abs(coh_lib.get("libW", 0) - 340) > 2
        or coh_lib.get("selT") != "spectral-gap"
        or not coh_lib.get("jsBoot")
        or not coh_app.get("evFired")
        or not coh_app.get("hasCustomCss")
        or coh_app.get("metaCs") != "light"
        or not coh_app.get("stayedDiff")
        or not coh_app.get("overlayOpened")
        or not coh_app.get("keptDirty")
        or not coh_app.get("restoredTheme")
    ):
        failures.append(f"cohesion-boot-and-appearance: pdf_ready={pdf_ready} lib={coh_lib!r} app={coh_app!r}")
        print(f"[FAIL] cohesion-boot-and-appearance       -> pdf_ready={pdf_ready} lib={coh_lib!r} app={coh_app!r}")
    elif not suite7_errs:
        print(f"[PASS] cohesion-boot-and-appearance       -> libW={coh_lib['libW']}px, PDF ready, live appearance + settings hook ok")
