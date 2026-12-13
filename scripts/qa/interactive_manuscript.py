"""Interactive browser suite for the dedicated Manuscript workbench (/manuscript)."""

from __future__ import annotations

from pathlib import Path

from qa.cdp import (
    SimpleCDPClient,
    drain_cdp_errors,
    eval_js,
    navigate_and_wait,
    wait_raf_settled,
    wait_until,
)


def run_manuscript_interactive_suite(
    cdp: SimpleCDPClient,
    base_url: str,
    mut_ws: Path,
    failures: list[str],
) -> None:
    """Verify Manuscript flows: Editor/Outline subbar, SVG grips, section drag-and-drop with live
    drop indicator, rail collapse, on-demand diff, inline prose edit, stash modal, TeX block jump,
    raw TeX card-edit warning modal, Format modal, and PDF tab."""
    suite = "flow-g-manuscript-workbench"
    navigate_and_wait(cdp, f"{base_url}/manuscript/sl2-spectral-gap")
    wait_raf_settled(cdp, frames=2)

    problems: list[str] = []

    # 1. Verify Paper subbar Editor/Outline toggle + crisp SVG drag handles (no raw Unicode dots).
    grip_ok = bool(
        eval_js(
            cdp,
            "document.querySelectorAll('.ms-grip-svg').length >= 6 && !document.getElementById('ms-paper-doc').textContent.includes('\\u22ee')",
        )
    )
    if not grip_ok:
        problems.append("SVG drag grip icons missing or Unicode ellipsis grip still present")

    eval_js(cdp, "document.querySelector('[data-ms-density=\"outline\"]').click()", return_by_value=False)
    outline_on = bool(
        eval_js(
            cdp,
            "document.getElementById('ms-paper-doc').classList.contains('is-compact') && document.querySelector('[data-ms-density=\"outline\"]').classList.contains('is-active')",
        )
    )
    eval_js(cdp, "document.querySelector('[data-ms-density=\"editor\"]').click()", return_by_value=False)
    outline_off = bool(
        eval_js(
            cdp,
            "!document.getElementById('ms-paper-doc').classList.contains('is-compact') && document.querySelector('[data-ms-density=\"editor\"]').classList.contains('is-active')",
        )
    )
    if not (outline_on and outline_off):
        problems.append(f"Editor/Outline subbar toggle failed (on={outline_on}, off={outline_off})")

    # 2. Verify live drag-and-drop section reordering shows .ms-drop-indicator and reorders paper.toml.
    dnd_indicator_seen = bool(
        eval_js(
            cdp,
            """(() => {
                  const heads = document.querySelectorAll('#ms-paper-doc > section.ms-sec-block > .ms-sec-head');
                  if (heads.length < 2) return false;
                  const dt = new DataTransfer();
                  heads[1].dispatchEvent(new DragEvent('dragstart', { bubbles: true, cancelable: true, dataTransfer: dt }));
                  const r0 = heads[0].closest('section').getBoundingClientRect();
                  heads[0].dispatchEvent(new DragEvent('dragover', { bubbles: true, cancelable: true, clientY: r0.top + 4, dataTransfer: dt }));
                  const hasInd = !!document.querySelector('#ms-paper-doc .ms-drop-indicator');
                  heads[0].dispatchEvent(new DragEvent('drop', { bubbles: true, cancelable: true, clientY: r0.top + 4, dataTransfer: dt }));
                  heads[1].dispatchEvent(new DragEvent('dragend', { bubbles: true, dataTransfer: dt }));
                  return hasInd;
                })()""",
        )
    )
    sec_reordered = wait_until(
        cdp,
        "document.querySelector('#ms-paper-doc > section.ms-sec-block')?.getAttribute('data-ms-sec-id') === 'sec-2'",
        timeout=4.0,
    )
    if not (dnd_indicator_seen and sec_reordered):
        problems.append(f"section drag-and-drop failed (indicator={dnd_indicator_seen}, reordered={sec_reordered})")

    # 3. Verify collapsible left/right rails via integrated header buttons.
    eval_js(cdp, "document.querySelector('[data-ms-toggle-rail=\"left\"]').click()", return_by_value=False)
    left_collapsed = bool(eval_js(cdp, "document.getElementById('ms-shell').getAttribute('data-hide-left') === '1'"))
    eval_js(cdp, "document.querySelector('[data-ms-toggle-rail=\"left\"]').click()", return_by_value=False)
    left_restored = bool(eval_js(cdp, "document.getElementById('ms-shell').getAttribute('data-hide-left') !== '1'"))
    if not (left_collapsed and left_restored):
        problems.append(f"rail collapse toggle failed (collapsed={left_collapsed}, restored={left_restored})")

    # 4. Verify collapsed-by-default diff drawer opens on demand + switches Unified/Side-by-side.
    diff_closed_initially = bool(
        eval_js(
            cdp,
            "Array.from(document.querySelectorAll('[data-ms-diff-slot]')).every(el => el.hidden === true)",
        )
    )
    if not diff_closed_initially:
        problems.append("diff drawer should be collapsed by default")
    eval_js(
        cdp,
        "document.querySelector('[data-ms-toggle-diff=\"spectral-gap/flattening-lemma:full\"]').click()",
        return_by_value=False,
    )
    diff_loaded = wait_until(
        cdp,
        "!!document.querySelector('[data-ms-diff-slot=\"spectral-gap/flattening-lemma:full\"] .ms-diff-drawer')",
        timeout=4.0,
    )
    if not diff_loaded:
        problems.append("on-demand diff drawer did not load")
    else:
        eval_js(
            cdp,
            "document.querySelector('[data-ms-diff-slot=\"spectral-gap/flattening-lemma:full\"] [data-ms-dmode=\"split\"]').click()",
            return_by_value=False,
        )
        split_visible = bool(
            eval_js(
                cdp,
                "!document.querySelector('[data-ms-diff-slot=\"spectral-gap/flattening-lemma:full\"] [data-ms-dview=\"split\"]').hidden",
            )
        )
        if not split_visible:
            problems.append("side-by-side diff view did not open")

    # 5. Inline prose edit persists to paper.tex on disk.
    eval_js(
        cdp,
        """(() => {
              const blk = document.querySelector('.ms-prose-block[data-ms-prose-id="prose-sec2"]');
              blk.querySelector('.ms-prose-rendered[data-ms-open-prose]').click();
              const ta = blk.querySelector('textarea[data-ms-prose-ta="prose-sec2"]');
              ta.value = ta.value + ' QA_PROSE_EDIT_OK';
              ta.dispatchEvent(new Event('input', { bubbles: true }));
              blk.querySelector('[data-ms-prose-done="prose-sec2"]').click();
            })()""",
        return_by_value=False,
    )
    prose_saved = wait_until(
        cdp,
        "!document.querySelector('.ms-prose-block[data-ms-prose-id=\"prose-sec2\"]').classList.contains('is-editing')",
        timeout=4.0,
    )
    tex_path = mut_ws / "manuscripts" / "sl2-spectral-gap" / "paper.tex"
    if not prose_saved or "QA_PROSE_EDIT_OK" not in tex_path.read_text(encoding="utf-8"):
        problems.append("inline prose save did not persist to paper.tex")

    # 6. Stash-or-delete modal guard when removing prose block -> Stash saves into stash.toml.
    eval_js(
        cdp,
        "document.querySelector('.ms-prose-block[data-ms-prose-id=\"prose-sec2\"] [data-ms-ask-del-prose]').click()",
        return_by_value=False,
    )
    modal_open = bool(
        eval_js(
            cdp,
            "document.getElementById('ms-confirm-dialog').open && !document.getElementById('ms-confirm-stash').hidden",
        )
    )
    if not modal_open:
        problems.append("delete/stash confirm modal did not open with Stash button")
    else:
        eval_js(cdp, "document.getElementById('ms-confirm-stash').click()", return_by_value=False)
        stashed_ok = wait_until(
            cdp,
            "document.querySelector('.ms-prose-block[data-ms-prose-id=\"prose-sec2\"]') === null",
            timeout=4.0,
        )
        stash_path = mut_ws / "manuscripts" / "sl2-spectral-gap" / "stash.toml"
        if not stashed_ok or "QA_PROSE_EDIT_OK" not in stash_path.read_text(encoding="utf-8"):
            problems.append("stash prose action did not move snippet into stash.toml")

    # 7. .tex jump highlights the entire card block + shows jump chip + clears cleanly.
    eval_js(
        cdp,
        "document.querySelector('[data-ms-jump-slot-tex=\"spectral-gap/cayley-laplacian-def:full\"]').click()",
        return_by_value=False,
    )
    jump_ok = bool(
        eval_js(
            cdp,
            "document.getElementById('ms-code-pane').classList.contains('has-jump-target') && document.querySelectorAll('#ms-code-pane .ms-code-line.is-jump-target').length >= 3 && !document.getElementById('ms-jump-chip').hidden",
        )
    )
    eval_js(cdp, "document.getElementById('ms-jump-clear').click()", return_by_value=False)
    jump_cleared = bool(
        eval_js(
            cdp,
            "!document.getElementById('ms-code-pane').classList.contains('has-jump-target') && document.getElementById('ms-jump-chip').hidden",
        )
    )
    if not (jump_ok and jump_cleared):
        problems.append(f"TeX block jump highlight failed (ok={jump_ok}, cleared={jump_cleared})")

    # 8. Edit Raw TeX modifying a synced card block pops #ms-raw-card-dialog before writing;
    #    confirming saves as local paper wording without modifying card files under threads/.
    card_path = mut_ws / "threads" / "spectral-gap" / "cards" / "cayley-laplacian-def.md"
    card_before = card_path.read_text(encoding="utf-8")
    eval_js(
        cdp,
        r"""(() => {
              document.getElementById('ms-raw-edit-toggle').click();
              const ta = document.getElementById('ms-raw-source-ta');
              ta.value = ta.value.replace('Normalized Laplacian on Cay(SL\\_2(F\\_p), S)', 'Normalized Laplacian (Paper Wording)');
              document.getElementById('ms-raw-save-btn').click();
            })()""",
        return_by_value=False,
    )
    raw_warn_open = wait_until(
        cdp,
        "document.getElementById('ms-raw-card-dialog').open && document.querySelectorAll('#ms-raw-card-list li').length === 1",
        timeout=4.0,
    )
    if not raw_warn_open:
        problems.append("raw TeX card-edit confirmation modal did not open")
    else:
        if "Paper Wording" in tex_path.read_text(encoding="utf-8"):
            problems.append("raw TeX edit wrote to paper.tex before confirmation")
        eval_js(cdp, "document.getElementById('ms-raw-card-confirm').click()", return_by_value=False)
        raw_saved = wait_until(
            cdp,
            "!document.getElementById('ms-raw-card-dialog').open && document.getElementById('ms-raw-source-ta').hidden",
            timeout=4.0,
        )
        if (
            not raw_saved
            or "Paper Wording" not in tex_path.read_text(encoding="utf-8")
            or card_path.read_text(encoding="utf-8") != card_before
        ):
            problems.append("raw TeX local override confirm did not persist safely")

    # 9. Paper formatting modal opens and saves cleanly (switching to strict AMS journal 12pt
    #    updates paper.tex preamble and narrows measure to 5.0in so wide display math flags overfull).
    eval_js(cdp, "document.querySelector('[data-ms-open-format]').click()", return_by_value=False)
    fmt_open = bool(eval_js(cdp, "document.getElementById('ms-format-dialog').open"))
    if not fmt_open:
        problems.append("paper formatting modal did not open")
    else:
        eval_js(
            cdp,
            """(() => {
                  const p = document.querySelector('#ms-format-form select[name="preset"]');
                  if (p) p.value = 'amsjournal';
                  const sel = document.querySelector('#ms-format-form select[name="font_size"]');
                  if (sel) sel.value = '12pt';
                  document.querySelector('#ms-format-form button[type="submit"]').click();
                })()""",
            return_by_value=False,
        )
        fmt_closed = wait_until(cdp, "!document.getElementById('ms-format-dialog').open", timeout=4.0)
        if not fmt_closed or "12pt" not in tex_path.read_text(encoding="utf-8"):
            problems.append("paper formatting modal did not update paper.tex preamble")

    # 10. Navigation pane alignment, inline + subsection/subsubsection, split-seam, and promote/demote.
    eval_js(cdp, "document.querySelector('[data-ms-view=\"paper\"]').click(); document.querySelector('[data-ms-ltab=\"map\"]').click()", return_by_value=False)
    nav_diag = eval_js(
        cdp,
        """(() => {
              const tab = document.querySelector('[data-ms-ltab="map"]');
              const l1 = document.querySelector('#ms-nav-list .ms-nav-row.is-l1 button.ms-nav-jump');
              const l2 = document.querySelector('#ms-nav-list .ms-nav-row.is-l2 button.ms-nav-jump');
              const n1 = l1?.querySelector('.ms-nav-num');
              const n2 = l2?.querySelector('.ms-nav-num');
              if (!tab || !l1 || !l2 || !n1 || !n2) return { ok: false, missing: true };
              const r1 = l1.getBoundingClientRect();
              const r2 = l2.getBoundingClientRect();
              const nr1 = n1.getBoundingClientRect();
              const nr2 = n2.getBoundingClientRect();
              const leftAligned = (nr1.left - r1.left) <= 4 && (nr2.left - r2.left) <= 4;
              return {
                ok: tab.textContent.includes('Navigation') && leftAligned && nr2.left > nr1.left + 8 && r1.height > 0 && r1.height <= 34,
                tab: tab.textContent.trim(),
                nr1Left: Math.round(nr1.left),
                nr2Left: Math.round(nr2.left),
                r1Left: Math.round(r1.left),
                r1H: Math.round(r1.height)
              };
            })()""",
    )
    if not isinstance(nav_diag, dict) or not nav_diag.get("ok"):
        problems.append(f"Navigation pane alignment or indentation check failed ({nav_diag})")

    # Add a level-3 subsubsection inline from Navigation pane on sub-sec-2-1, then promote it via Shift+Tab and demote via Tab.
    eval_js(
        cdp,
        "document.querySelector('#ms-nav-list [data-ms-add-child=\"sub-sec-2-1|3\"]')?.click()",
        return_by_value=False,
    )
    subsub_added = wait_until(
        cdp,
        "document.querySelectorAll('#ms-paper-doc > section.ms-sec-block.is-l3').length === 1",
        timeout=4.0,
    )
    if not subsub_added or "\\subsubsection{" not in tex_path.read_text(encoding="utf-8"):
        problems.append("inline Navigation + did not add level-3 subsubsection to paper.tex")
    else:
        eval_js(
            cdp,
            """(() => {
                  const inp = document.querySelector('#ms-paper-doc > section.ms-sec-block.is-l3 input[data-ms-sec-title]');
                  if (!inp) return;
                  inp.focus();
                  inp.dispatchEvent(new KeyboardEvent('keydown', { key: 'Tab', shiftKey: true, bubbles: true, cancelable: true }));
                })()""",
            return_by_value=False,
        )
        promoted_ok = wait_until(
            cdp,
            "document.querySelectorAll('#ms-paper-doc > section.ms-sec-block.is-l3').length === 0",
            timeout=4.0,
        )
        if not promoted_ok:
            problems.append("Shift+Tab on heading title did not promote level-3 heading to level 2")
        else:
            eval_js(
                cdp,
                "document.querySelector('#ms-paper-doc [data-ms-split-heading^=\"sec:sec-1|1|2\"]')?.click()",
                return_by_value=False,
            )
            split_ok = wait_until(
                cdp,
                "document.querySelectorAll('#ms-paper-doc > section.ms-sec-block.is-l2').length >= 4",
                timeout=4.0,
            )
            if not split_ok:
                problems.append("hover-seam split_heading did not create a new subsection in sec-1")

    # 11. PDF representation tab renders cleanly, and overfull display-math markers survive
    #     soft-refresh while hidden on the PDF tab + returning to Paper.
    eval_js(cdp, "document.querySelector('[data-ms-view=\"pdf\"]').click()", return_by_value=False)
    pdf_vis = bool(
        eval_js(
            cdp,
            "!document.querySelector('[data-ms-panel=\"pdf\"]').hidden && !!document.getElementById('ms-pdf-frame')",
        )
    )
    if not pdf_vis:
        problems.append("PDF view tab did not show iframe")

    eval_js(
        cdp,
        "window.__msSoftRefDone = false; "
        "fetch('/manuscript/sl2-spectral-gap/partial', {headers:{Accept:'application/json'},cache:'no-store'})"
        ".then(function(){ window.autocrankSoftRefreshManuscript && window.autocrankSoftRefreshManuscript(); })"
        ".finally(function(){ setTimeout(function(){ window.__msSoftRefDone = true; }, 120); })",
        return_by_value=False,
    )
    wait_until(cdp, "window.__msSoftRefDone === true", timeout=4.0)
    eval_js(cdp, "document.querySelector('[data-ms-view=\"paper\"]').click()", return_by_value=False)
    overfull_persisted = wait_until(
        cdp,
        "document.querySelectorAll('#ms-paper-doc .katex-display.is-overfull').length >= 1",
        timeout=4.0,
    )
    if not overfull_persisted:
        problems.append("overfull display-math indicator disappeared after soft-refresh on PDF tab")

    # 12. Right Rail Export tab -> one-way Gerby fileset export writes document.tex + tags/tags.
    eval_js(cdp, "document.querySelector('[data-ms-rtab=\"export\"]')?.click()", return_by_value=False)
    wait_until(cdp, "!!document.getElementById('ms-gerby-btn') && !document.querySelector('[data-ms-rpanel=\"export\"]').hidden", timeout=4.0)
    eval_js(cdp, "document.getElementById('ms-gerby-btn')?.click()", return_by_value=False)
    gerby_ok = wait_until(
        cdp,
        "(document.getElementById('ms-gerby-status')?.textContent || '').includes('Exported Gerby fileset')",
        timeout=4.0,
    )
    gerby_dir = mut_ws / "manuscripts" / "sl2-spectral-gap" / "gerby"
    if not (gerby_ok and (gerby_dir / "document.tex").is_file() and (gerby_dir / "tags" / "tags").is_file()):
        st_txt = eval_js(cdp, "document.getElementById('ms-gerby-status')?.textContent || ''")
        problems.append(
            f"Gerby fileset export from Manuscript Export tab failed (status={st_txt!r}, doc={(gerby_dir / 'document.tex').is_file()}, tags={(gerby_dir / 'tags' / 'tags').is_file()})"
        )

    net_errs, js_errs = drain_cdp_errors(cdp, base_url)
    if net_errs:
        problems.append(f"network errors: {net_errs}")
    if js_errs:
        problems.append(f"js errors: {js_errs}")

    if problems:
        for p in problems:
            failures.append(f"{suite}: {p}")
            print(f"[FAIL] {suite:34s} -> {p}")
    else:
        print(
            f"[PASS] {suite:34s} -> Editor/Outline subbar, SVG grips, section DnD, diff, inline prose, stash, TeX jump, raw-card modal, Format, PDF ok"
        )
