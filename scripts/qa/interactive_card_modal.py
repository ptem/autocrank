"""Interactive QA checks for manuscript tooltips, Fisheye section collapse, and the floating Card Modal."""

import json

from qa.cdp import eval_js, wait_until


def check_tooltips_collapse_and_card_modal(cdp, problems: list[str]) -> None:
    """Verify §N section collapse, Edit LaTeX tooltips, and reusable floating #card-modal navigation."""
    # Ensure Gates drawer and Split PDF are closed before testing Loom controls.
    eval_js(
        cdp,
        "document.querySelector('#ms-right:not([hidden]) [data-ms-close-gates]')?.click(); "
        "if (document.getElementById('ms-split-pdf-btn')?.getAttribute('aria-pressed') === 'true') "
        "document.getElementById('ms-split-pdf-btn')?.click();",
        return_by_value=False,
    )
    # 1. Fisheye mode: click §N header button to collapse open section so all sections fold to ribs.
    eval_js(cdp, "document.querySelector('[data-ms-loom-mode=\"fisheye\"]')?.click()", return_by_value=False)
    wait_until(cdp, "document.querySelectorAll('.ms-sec-block:not(.is-rib-folded)').length === 1", timeout=3.0)
    open_sec_id = eval_js(
        cdp,
        "document.querySelector('.ms-sec-block:not(.is-rib-folded)')?.getAttribute('data-ms-sec-id') || ''",
    )
    eval_js(
        cdp,
        "document.querySelector('.ms-sec-block:not(.is-rib-folded) [data-ms-collapse-sec]')?.click()",
        return_by_value=False,
    )
    all_folded = wait_until(
        cdp,
        "document.querySelectorAll('.ms-sec-block:not(.is-rib-folded)').length === 0",
        timeout=3.0,
    )
    if not all_folded:
        problems.append("clicking §N in Fisheye did not collapse the open section to a rib")

    # Click the collapsed rib to re-expand that section (must NOT jump scrollTop or shift section Y).
    sec_q = json.dumps(open_sec_id)
    before_open = eval_js(
        cdp,
        f"""(() => {{
              const sc = document.getElementById('ms-paper-scroll');
              const sec = document.getElementById('ms-sec-' + {sec_q});
              return {{ st: sc ? sc.scrollTop : 0, top: sec ? sec.getBoundingClientRect().top : 0 }};
            }})()""",
    )
    eval_js(
        cdp,
        f"document.querySelector('[data-ms-rib=' + JSON.stringify({sec_q}) + ']')?.click()",
        return_by_value=False,
    )
    reopened = wait_until(
        cdp,
        f"document.querySelector('.ms-sec-block[data-ms-sec-id=' + JSON.stringify({sec_q}) + ']:not(.is-rib-folded)') !== null",
        timeout=3.0,
    )
    if not reopened:
        problems.append("clicking collapsed rib after Fisheye collapse did not re-expand section")
    after_open = eval_js(
        cdp,
        f"""(() => {{
              const sc = document.getElementById('ms-paper-scroll');
              const sec = document.getElementById('ms-sec-' + {sec_q});
              return {{ st: sc ? sc.scrollTop : 0, top: sec ? sec.getBoundingClientRect().top : 0 }};
            }})()""",
    )
    if before_open and after_open and abs(after_open["top"] - before_open["top"]) > 2.0:
        problems.append(
            f"expanding rib shifted section viewport Y (before={before_open}, after={after_open})"
        )

    # Also test expanding the last rib from an all-collapsed outline.
    eval_js(
        cdp,
        "document.querySelector('.ms-sec-block:not(.is-rib-folded) [data-ms-collapse-sec]')?.click()",
        return_by_value=False,
    )
    wait_until(cdp, "document.querySelectorAll('.ms-sec-block:not(.is-rib-folded)').length === 0", timeout=3.0)
    last_sec_id = eval_js(
        cdp,
        "Array.from(document.querySelectorAll('.ms-sec-block')).pop()?.getAttribute('data-ms-sec-id') || ''",
    )
    if last_sec_id:
        last_q = json.dumps(last_sec_id)
        b_last = eval_js(
            cdp,
            f"document.getElementById('ms-sec-' + {last_q})?.getBoundingClientRect().top || 0",
        )
        eval_js(
            cdp,
            f"document.querySelector('[data-ms-rib=' + JSON.stringify({last_q}) + ']')?.click()",
            return_by_value=False,
        )
        wait_until(
            cdp,
            f"document.querySelector('.ms-sec-block[data-ms-sec-id=' + JSON.stringify({last_q}) + ']:not(.is-rib-folded)') !== null",
            timeout=3.0,
        )
        a_last = eval_js(
            cdp,
            f"document.getElementById('ms-sec-' + {last_q})?.getBoundingClientRect().top || 0",
        )
        if abs(a_last - b_last) > 2.0:
            problems.append(f"expanding last rib jumped vertically ({b_last:.1f} -> {a_last:.1f})")

    # 2. Full Stream mode: clicking §N collapses just that section without leaving Full Stream.
    eval_js(cdp, "document.querySelector('[data-ms-loom-mode=\"all\"]')?.click()", return_by_value=False)
    wait_until(cdp, "document.getElementById('ms-paper-doc')?.classList.contains('is-full-stream')", timeout=3.0)
    total_secs = eval_js(cdp, "document.querySelectorAll('.ms-sec-block').length") or 0
    eval_js(
        cdp,
        f"document.querySelector('.ms-sec-block[data-ms-sec-id=' + JSON.stringify({sec_q}) + '] [data-ms-collapse-sec]')?.click()",
        return_by_value=False,
    )
    fs_fold = wait_until(
        cdp,
        """(() => {
              const doc = document.getElementById('ms-paper-doc');
              const folded = document.querySelectorAll('.ms-sec-block.is-rib-folded').length;
              return doc && doc.classList.contains('is-full-stream') && folded === 1;
            })()""",
        timeout=3.0,
    )
    if total_secs >= 2 and not fs_fold:
        problems.append("clicking §N in Full Stream did not fold just that section while staying in Full Stream")
    # Reopen in place via rib click (must remain in Full Stream).
    eval_js(
        cdp,
        f"document.querySelector('[data-ms-rib=' + JSON.stringify({sec_q}) + ']')?.click()",
        return_by_value=False,
    )
    fs_reopen = wait_until(
        cdp,
        """(() => {
              const doc = document.getElementById('ms-paper-doc');
              return doc && doc.classList.contains('is-full-stream')
                && document.querySelectorAll('.ms-sec-block.is-rib-folded').length === 0;
            })()""",
        timeout=3.0,
    )
    if total_secs >= 2 and not fs_reopen:
        problems.append("clicking folded rib in Full Stream did not reopen section in place")

    # 2b. Per-beat collapse (definitions/theorems) & per-proof collapse (view-only, zero jump).
    beat_slot = eval_js(
        cdp,
        "document.querySelector('.ms-card-slab[data-ms-slot] [data-ms-fold-beat]')?.getAttribute('data-ms-fold-beat') || ''",
    )
    if beat_slot:
        bs_q = json.dumps(beat_slot)
        b_top = eval_js(
            cdp,
            f"document.querySelector('.ms-card-slab[data-ms-slot=' + JSON.stringify({bs_q}) + ']')?.getBoundingClientRect().top || 0",
        )
        eval_js(
            cdp,
            f"document.querySelector('.ms-card-slab[data-ms-slot=' + JSON.stringify({bs_q}) + '] [data-ms-fold-beat]')?.click()",
            return_by_value=False,
        )
        beat_folded = wait_until(
            cdp,
            f"""(() => {{
                  const s = document.querySelector('.ms-card-slab[data-ms-slot=' + JSON.stringify({bs_q}) + ']');
                  const body = s && s.querySelector('.ms-card-slab-body');
                  return !!(s && s.classList.contains('is-beat-folded') && body && getComputedStyle(body).display === 'none');
                }})()""",
            timeout=2.0,
        )
        a_top = eval_js(
            cdp,
            f"document.querySelector('.ms-card-slab[data-ms-slot=' + JSON.stringify({bs_q}) + ']')?.getBoundingClientRect().top || 0",
        )
        if not beat_folded or abs(a_top - b_top) > 2.0:
            problems.append(f"per-beat fold failed or jumped (folded={beat_folded}, {b_top:.1f}->{a_top:.1f})")
        # Unfold back cleanly.
        eval_js(
            cdp,
            f"document.querySelector('.ms-card-slab[data-ms-slot=' + JSON.stringify({bs_q}) + '] [data-ms-fold-beat]')?.click()",
            return_by_value=False,
        )
        wait_until(
            cdp,
            f"!document.querySelector('.ms-card-slab[data-ms-slot=' + JSON.stringify({bs_q}) + ']')?.classList.contains('is-beat-folded')",
            timeout=2.0,
        )

    proof_slot = eval_js(
        cdp,
        "document.querySelector('.ms-card-slab[data-ms-slot] [data-ms-fold-proof]')?.getAttribute('data-ms-fold-proof') || ''",
    )
    if proof_slot:
        ps_q = json.dumps(proof_slot)
        eval_js(
            cdp,
            f"document.querySelector('.ms-card-slab[data-ms-slot=' + JSON.stringify({ps_q}) + '] [data-ms-fold-proof]')?.click()",
            return_by_value=False,
        )
        proof_folded = wait_until(
            cdp,
            f"""(() => {{
                  const s = document.querySelector('.ms-card-slab[data-ms-slot=' + JSON.stringify({ps_q}) + ']');
                  const pb = s && s.querySelector('.ms-proof-body');
                  const st = s && s.querySelector('.ms-slab-stmt');
                  return !!(s && s.classList.contains('is-proof-folded')
                    && pb && getComputedStyle(pb).display === 'none'
                    && st && getComputedStyle(st).display !== 'none');
                }})()""",
            timeout=2.0,
        )
        if not proof_folded:
            problems.append("per-proof fold did not hide proof body while keeping statement visible")
        eval_js(
            cdp,
            f"document.querySelector('.ms-card-slab[data-ms-slot=' + JSON.stringify({ps_q}) + '] [data-ms-fold-proof]')?.click()",
            return_by_value=False,
        )
        wait_until(
            cdp,
            f"!document.querySelector('.ms-card-slab[data-ms-slot=' + JSON.stringify({ps_q}) + ']')?.classList.contains('is-proof-folded')",
            timeout=2.0,
        )

    # 3. Click Card button on a focused beat -> opens floating #card-modal with KaTeX + DAG traversal + Back + Esc.
    eval_js(
        cdp,
        "document.querySelector('.ms-card-slab[data-ms-slot=\"spectral-gap/mixing-time-corollary:full\"]')?.click()",
        return_by_value=False,
    )
    wait_until(
        cdp,
        "document.querySelector('.ms-card-slab.is-focused[data-ms-slot=\"spectral-gap/mixing-time-corollary:full\"]') !== null",
        timeout=3.0,
    )
    eval_js(
        cdp,
        "document.querySelector('.ms-card-slab.is-focused [data-card-modal]')?.click()",
        return_by_value=False,
    )
    modal_open = wait_until(
        cdp,
        """(() => {
              const dlg = document.getElementById('card-modal');
              return !!(dlg && dlg.open && dlg.querySelector('[data-cm-card="spectral-gap/mixing-time-corollary"]'));
            })()""",
        timeout=4.0,
    )
    if not modal_open:
        problems.append("clicking Card button in manuscript did not open floating #card-modal")
        return

    modal_stats = eval_js(
        cdp,
        """(() => {
              const dlg = document.getElementById('card-modal');
              return {
                katex: dlg.querySelectorAll('.katex').length,
                boardLink: !!dlg.querySelector('a[href="/t/spectral-gap/graph?select=mixing-time-corollary"]'),
                dagChips: dlg.querySelectorAll('.cm-right-col [data-card-modal]').length,
                hasRefTab: !!dlg.querySelector('[data-cm-tab="referee"]'),
                backHidden: !!dlg.querySelector('[data-cm-back]')?.hidden,
              };
            })()""",
    )
    if not (modal_stats and modal_stats.get("boardLink") and modal_stats.get("katex", 0) >= 1 and modal_stats.get("backHidden")):
        problems.append(f"#card-modal initial content check failed: {modal_stats}")

    # Switch to Referee report tab if present, then back to Audit tab.
    if modal_stats and modal_stats.get("hasRefTab"):
        eval_js(cdp, "document.querySelector('#card-modal [data-cm-tab=\"referee\"]')?.click()", return_by_value=False)
        ref_shown = wait_until(
            cdp,
            "document.querySelector('#card-modal [data-cm-panel=\"referee\"]:not([hidden])') !== null",
            timeout=2.0,
        )
        if not ref_shown:
            problems.append("#card-modal Referee report tab did not reveal referee panel")
        eval_js(cdp, "document.querySelector('#card-modal [data-cm-tab=\"audit\"]')?.click()", return_by_value=False)

    # In-modal DAG traversal: click first upstream/downstream card chip -> loads new card & shows Back button.
    if modal_stats and modal_stats.get("dagChips", 0) >= 1:
        next_ref = eval_js(
            cdp,
            "document.querySelector('#card-modal .cm-right-col [data-card-modal]')?.getAttribute('data-card-modal') || ''",
        )
        eval_js(
            cdp,
            "document.querySelector('#card-modal .cm-right-col [data-card-modal]')?.click()",
            return_by_value=False,
        )
        next_q = json.dumps(next_ref)
        nav_ok = wait_until(
            cdp,
            f"""(() => {{
                  const dlg = document.getElementById('card-modal');
                  const back = dlg && dlg.querySelector('[data-cm-back]');
                  return !!(dlg && dlg.open && dlg.querySelector('[data-cm-card=' + JSON.stringify({next_q}) + ']') && back && !back.hidden);
                }})()""",
            timeout=4.0,
        )
        if not nav_ok:
            problems.append(f"in-modal DAG traversal to {next_ref!r} did not load card or reveal Back button")
        else:
            eval_js(cdp, "document.querySelector('#card-modal [data-cm-back]')?.click()", return_by_value=False)
            back_ok = wait_until(
                cdp,
                """(() => {
                      const dlg = document.getElementById('card-modal');
                      const back = dlg && dlg.querySelector('[data-cm-back]');
                      return !!(dlg && dlg.querySelector('[data-cm-card="spectral-gap/mixing-time-corollary"]') && back && back.hidden);
                    })()""",
                timeout=4.0,
            )
            if not back_ok:
                problems.append("#card-modal Back button did not return to previous card")

    # Close modal cleanly via close button.
    eval_js(cdp, "document.querySelector('#card-modal [data-cm-close]')?.click()", return_by_value=False)
    closed = wait_until(cdp, "!document.getElementById('card-modal')?.open", timeout=2.0)
    if not closed:
        problems.append("#card-modal close button did not close dialog")

    # 4. Edit LaTeX drawer: hover tooltips, Split preview visibility & nested lists, metadata layout, \ref{ autocomplete, and Ctrl+Z undo.
    eval_js(
        cdp,
        "document.querySelector('.ms-card-slab.is-focused [data-ms-edit-slot]')?.click()",
        return_by_value=False,
    )
    ed_opened = wait_until(cdp, "document.querySelector('.ms-card-slab.is-editing .ms-slab-editor') !== null", timeout=4.0)
    if not ed_opened:
        problems.append("Edit LaTeX drawer did not open")
    eval_js(
        cdp,
        "document.querySelector('.ms-card-slab.is-editing [data-ms-toggle-split-edit]')?.click()",
        return_by_value=False,
    )
    ed_checks = eval_js(
        cdp,
        """(() => {
              const ed = document.querySelector('.ms-card-slab.is-editing .ms-slab-editor');
              if (!ed) return null;
              const comp = ed.querySelector('[data-ms-inbeat-companion]');
              const tips = [
                ['Split preview', '.ms-card-slab.is-editing [data-ms-toggle-split-edit]'],
                ['Live preview', '.ms-card-slab.is-editing [data-ms-split-tab$="|preview"]'],
                ['Canonical', '.ms-card-slab.is-editing [data-ms-split-tab$="|canonical"]'],
                ['Diff', '.ms-card-slab.is-editing [data-ms-split-tab$="|diff"]'],
                ['Card modal trigger', '.ms-card-slab.is-focused [data-card-modal]'],
                ['Section collapse', '[data-ms-collapse-sec]'],
              ].filter(([, sel]) => {
                const el = document.querySelector(sel);
                return !el || !(el.getAttribute('title') || '').trim();
              }).map(([name]) => name);
              const er = ed.querySelector('[data-ms-slot-env]').getBoundingClientRect();
              const tr = ed.querySelector('[data-ms-slot-title]').getBoundingClientRect();
              const or = ed.querySelector('.ms-slab-meta-grid label.ms-setup-chk').getBoundingClientRect();
              const br = ed.querySelector('.ms-backing-lbl > span').getBoundingClientRect();
              const topBtns = Array.from(ed.querySelectorAll('.ms-edit-topbar-right > button')).map((b) => Math.round(b.getBoundingClientRect().height));
              const topbarDrift = topBtns.length ? (Math.max(...topBtns) - Math.min(...topBtns)) : 0;
              const clippedTas = Array.from(ed.querySelectorAll('textarea.ms-tex-ta')).filter((ta) => ta.scrollHeight > ta.clientHeight + 2).length;
              return {
                splitVisible: !!(comp && !comp.hidden),
                missingTips: tips,
                rowDrift: Math.round(Math.max(Math.abs(er.top - tr.top), Math.abs(er.top - or.top))),
                backLblH: Math.round(br.height),
                topbarDrift,
                clippedTas,
              };
            })()""",
    )
    if not ed_checks or not ed_checks["splitVisible"]:
        problems.append(f"Split preview toggle did not reveal live preview pane: {ed_checks}")
    if ed_checks and ed_checks["missingTips"]:
        problems.append(f"missing title tooltips on: {ed_checks['missingTips']}")
    if not ed_checks or ed_checks["rowDrift"] > 2 or ed_checks["backLblH"] > 24:
        problems.append(f"Edit LaTeX metadata row misaligned or wrapped: {ed_checks}")
    if not ed_checks or ed_checks["topbarDrift"] > 0:
        problems.append(f"Edit LaTeX topbar buttons have height drift: {ed_checks}")
    if not ed_checks or ed_checks["clippedTas"] > 0:
        problems.append(f"Edit LaTeX textareas clipped after Split preview toggle: {ed_checks}")

    # Test Split preview renders nested \begin{enumerate} / \begin{itemize} cleanly via server preview
    # AND undo-safe ref insert + autocomplete.
    injected_ok = eval_js(
        cdp,
        r"""(() => {
              const ed = document.querySelector('.ms-card-slab.is-editing .ms-slab-editor');
              const ta = ed && ed.querySelector('[data-ms-slot-stmt]');
              if (!ta) return false;
              const orig = ta.value;
              const sample = orig + '\n\\begin{enumerate}\\item \\textbf{(Part $1$)} A\\begin{itemize}\\item B\\end{itemize}\\item C\\end{enumerate} ';
              ta.focus();
              ta.setSelectionRange(0, ta.value.length);
              window.Autocrank.insertTextareaText(ta, 0, ta.value.length, sample);
              return true;
            })()""",
    )
    has_list = bool(injected_ok) and wait_until(
        cdp,
        r"""(() => {
              const prev = document.querySelector('.ms-card-slab.is-editing .ms-slab-editor [data-ms-split-pane$="|preview"]');
              return !!(prev && prev.querySelector('ol') && prev.querySelector('ul') && !prev.textContent.includes('\\begin{enumerate}'));
            })()""",
        timeout=4.0,
    )
    undo_and_preview = eval_js(
        cdp,
        r"""(() => {
              const ed = document.querySelector('.ms-card-slab.is-editing .ms-slab-editor');
              const ta = ed && ed.querySelector('[data-ms-slot-stmt]');
              if (!ta) return { ok: false, reason: 'no stmt ta' };
              // Type \ref{ to open autocomplete, accept first option, then undo with execCommand('undo')!
              const beforeRef = ta.value;
              window.Autocrank.insertTextareaText(ta, ta.value.length, ta.value.length, '\\ref{');
              const acOpen = !document.getElementById('ms-ac-pop')?.hidden;
              const firstOpt = document.querySelector('#ms-ac-pop [data-ms-ac-idx="0"]');
              if (firstOpt) firstOpt.dispatchEvent(new MouseEvent('mousedown', { bubbles: true, cancelable: true }));
              const afterAccept = ta.value;
              const accepted = afterAccept.length > beforeRef.length + 5 && afterAccept.endsWith('}');
              ta.focus();
              document.execCommand('undo');
              const afterUndo1 = ta.value;
              document.execCommand('undo');
              const afterUndo2 = ta.value;
              const undoWorked = afterUndo1 !== afterAccept && (afterUndo1 === beforeRef || afterUndo2 === beforeRef);
              return { ok: true, acOpen, accepted, undoWorked };
            })()""",
    )
    if not (
        has_list
        and undo_and_preview
        and undo_and_preview.get("acOpen")
        and undo_and_preview.get("accepted")
        and undo_and_preview.get("undoWorked")
    ):
        problems.append(
            f"Split preview / autocomplete / undo-safe ref insert check failed: has_list={has_list}, {undo_and_preview}"
        )

    eval_js(
        cdp,
        "document.querySelector('.ms-card-slab.is-editing [data-ms-slot-cancel]')?.click()",
        return_by_value=False,
    )
    wait_until(cdp, "document.querySelector('.ms-card-slab.is-editing') === null", timeout=3.0)

    # 6. / Jump dropdown opens on typing without hijacking scroll, ArrowDown + Enter jumps & unfolds a folded beat.
    eval_js(
        cdp,
        "document.querySelector('.ms-card-slab[data-ms-slot=\"spectral-gap/mixing-time-corollary:full\"] [data-ms-fold-beat]')?.click()",
        return_by_value=False,
    )
    wait_until(
        cdp,
        "document.querySelector('.ms-card-slab[data-ms-slot=\"spectral-gap/mixing-time-corollary:full\"]')?.classList.contains('is-beat-folded')",
        timeout=2.0,
    )
    jump_res = eval_js(
        cdp,
        """(() => {
              const inp = document.getElementById('ms-quick-jump');
              if (!inp) return { ok: false };
              inp.focus();
              inp.value = 'mixing-time';
              inp.dispatchEvent(new Event('input', { bubbles: true }));
              const pop = document.getElementById('ms-jump-pop');
              const rows = pop ? pop.querySelectorAll('.ms-jump-row').length : 0;
              const stillFoldedWhileTyping = document.querySelector('.ms-card-slab[data-ms-slot="spectral-gap/mixing-time-corollary:full"]')?.classList.contains('is-beat-folded');
              inp.dispatchEvent(new KeyboardEvent('keydown', { key: 'Enter', bubbles: true, cancelable: true }));
              const unfoldedAfterEnter = !document.querySelector('.ms-card-slab[data-ms-slot="spectral-gap/mixing-time-corollary:full"]')?.classList.contains('is-beat-folded');
              return { ok: true, rows, stillFoldedWhileTyping, unfoldedAfterEnter, popClosed: !!(pop && pop.hidden) };
            })()""",
    )
    if not (
        jump_res
        and jump_res.get("rows", 0) >= 1
        and jump_res.get("stillFoldedWhileTyping")
        and jump_res.get("unfoldedAfterEnter")
        and jump_res.get("popClosed")
    ):
        problems.append(f"/ Jump palette check failed: {jump_res}")

    # 7. Stash popover: every row clips cleanly before + Restore / × buttons (zero overlap, no horizontal scroll).
    stash_geom = eval_js(
        cdp,
        """(() => {
              const btn = document.getElementById('ms-stash-btn');
              if (!btn) return { ok: false, missingBtn: true };
              btn.click();
              const pop = document.getElementById('ms-stash-pop');
              const rows = pop ? Array.from(pop.querySelectorAll('.ms-stash-row')) : [];
              if (!pop || pop.hidden || !rows.length) return { ok: false };
              let maxOverlap = -999;
              rows.forEach((row) => {
                const tr = row.querySelector('.ms-stash-text').getBoundingClientRect();
                const ar = row.querySelector('.ms-stash-acts')?.getBoundingClientRect();
                if (ar) maxOverlap = Math.max(maxOverlap, Math.round(tr.right - ar.left));
              });
              const katex = pop.querySelectorAll('.katex').length;
              const ok = maxOverlap <= 1 && pop.scrollWidth <= pop.clientWidth + 1 && katex >= 1;
              return { ok, rows: rows.length, katex, overlap: maxOverlap, sw: pop.scrollWidth, cw: pop.clientWidth };
            })()""",
    )
    eval_js(cdp, "document.getElementById('ms-stash-btn')?.click()", return_by_value=False)
    if not (stash_geom and stash_geom.get("ok")):
        problems.append(f"Stash popover check failed: {stash_geom}")
