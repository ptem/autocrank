"""Interactive browser suite for the Manuscript editor (/manuscript)."""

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
from qa.interactive_card_modal import check_tooltips_collapse_and_card_modal


def run_manuscript_interactive_suite(
    cdp: SimpleCDPClient,
    base_url: str,
    mut_ws: Path,
    failures: list[str],
) -> None:
    """Verify Manuscript editor flows: Fisheye/Full Stream, zero-jump beat focus + SVG brackets,
    zero-shift Floating Pin Stack, Ghosts placement + Undo/Redo, pointer drag ghost,
    on-demand diff, inline prose + stash, Edit LaTeX + Split preview, Section TeX,
    Raw TeX card-edit guard, Format modal + overfull math, Split PDF Follow, and Gates/Gerby."""
    suite = "flow-g-manuscript-workbench"
    navigate_and_wait(cdp, f"{base_url}/manuscript/sl2-spectral-gap")
    wait_raf_settled(cdp, frames=2)

    problems: list[str] = []
    tex_path = mut_ws / "manuscripts" / "sl2-spectral-gap" / "paper.tex"

    # 1. Crisp SVG drag grips (no Unicode ellipsis) + Fisheye / Full Stream toggle + rib click.
    grip_ok = bool(
        eval_js(
            cdp,
            "document.querySelectorAll('.ms-grip-svg').length >= 6 && !document.getElementById('ms-paper-doc').textContent.includes('\\u22ee')",
        )
    )
    if not grip_ok:
        problems.append("SVG drag grip icons missing or Unicode ellipsis grip still present")

    eval_js(cdp, "document.querySelector('[data-ms-loom-mode=\"all\"]').click()", return_by_value=False)
    full_on = bool(
        eval_js(
            cdp,
            "document.getElementById('ms-paper-doc').classList.contains('is-full-stream') && document.querySelector('[data-ms-loom-mode=\"all\"]').classList.contains('is-active')",
        )
    )
    eval_js(cdp, "document.querySelector('[data-ms-loom-mode=\"fisheye\"]').click()", return_by_value=False)
    rib_folded = bool(eval_js(cdp, "document.querySelectorAll('section.ms-sec-block.is-rib-folded').length >= 3"))
    eval_js(cdp, "document.querySelector('[data-ms-rib=\"sec-3\"]')?.click()", return_by_value=False)
    rib_switched = bool(
        eval_js(cdp, "!document.getElementById('ms-sec-sec-3').classList.contains('is-rib-folded')")
    )
    if not (full_on and rib_folded and rib_switched):
        problems.append(f"Fisheye/Full Stream or rib click failed (full={full_on}, folded={rib_folded}, switched={rib_switched})")

    # 1b. Verify Indent § visibly shifts section bodies & nested subsections, and toggles cleanly off/on.
    indent_diag = eval_js(
        cdp,
        """(() => {
              document.querySelector('[data-ms-loom-mode="all"]')?.click();
              const sec1Head = document.querySelector('#ms-sec-sec-1 > .ms-sec-head');
              const sec1Body = document.querySelector('#ms-sec-sec-1 > .ms-sec-body');
              const sub21 = document.getElementById('ms-sec-sub-sec-2-1');
              const btn = document.getElementById('ms-indent-btn');
              if (!sec1Head || !sec1Body || !sub21 || !btn) return { ok: false, missing: true };
              const onBodyDx = Math.round(sec1Body.getBoundingClientRect().left - sec1Head.getBoundingClientRect().left);
              const onSubDx = Math.round(sub21.getBoundingClientRect().left - sec1Head.getBoundingClientRect().left);
              btn.click();
              const offBodyDx = Math.round(sec1Body.getBoundingClientRect().left - sec1Head.getBoundingClientRect().left);
              const offSubDx = Math.round(sub21.getBoundingClientRect().left - sec1Head.getBoundingClientRect().left);
              btn.click();
              return { ok: onBodyDx >= 12 && onSubDx >= 20 && offBodyDx === 0 && offSubDx === 0, onBodyDx, onSubDx, offBodyDx, offSubDx };
            })()""",
    )
    if not isinstance(indent_diag, dict) or not indent_diag.get("ok"):
        problems.append(f"Indent § toggle did not shift section bodies and subsections ({indent_diag})")

    # 2. Zero-vertical-jump beat focus + orthogonal SVG loom brackets + zero-shift Floating Pin Stack.
    eval_js(cdp, "document.querySelector('[data-ms-loom-mode=\"all\"]').click()", return_by_value=False)
    wait_raf_settled(cdp, frames=2)
    focus_diag = eval_js(
        cdp,
        """(() => {
              const sc = document.getElementById('ms-paper-scroll');
              const slab = document.querySelector('.ms-card-slab[data-ms-slot="spectral-gap/mixing-time-corollary:full"]');
              if (!sc || !slab) return { ok: false, missing: true };
              slab.scrollIntoView({ block: 'center' });
              const beforeTop = slab.getBoundingClientRect().top;
              slab.click();
              const afterTop = slab.getBoundingClientRect().top;
              const delta = Math.abs(afterTop - beforeTop);
              return { ok: slab.classList.contains('is-focused') && delta <= 2.5, delta: Math.round(delta * 10) / 10 };
            })()""",
    )
    if not isinstance(focus_diag, dict) or not focus_diag.get("ok"):
        problems.append(f"zero-jump card focus failed ({focus_diag})")

    wait_raf_settled(cdp, frames=2)
    brackets_ok = bool(eval_js(cdp, "document.querySelectorAll('#ms-loom-svg path').length >= 2"))
    if not brackets_ok:
        problems.append("orthogonal SVG loom brackets did not render")

    # 2a. Focus dim defaults OFF; toggling it ON activates blue/green neighbor cues, prose & unrelated section dim, and Esc unfocuses.
    dim_diag = eval_js(cdp, """(() => {
      const fadeBtn = document.getElementById('ms-fade-btn');
      const prose = document.querySelector('.ms-prose-block[data-ms-prose-id="prose-intro"]');
      const defaultOff = !!fadeBtn && fadeBtn.getAttribute('aria-pressed') === 'false' && !prose?.classList.contains('is-faded');
      if (fadeBtn) fadeBtn.click();
      const upRel = !!document.querySelector('.ms-card-slab.is-rel-up');
      const secFaded = !!document.querySelector('#ms-sec-sec-2 > .ms-sec-head')?.classList.contains('is-faded');
      const proseFaded = !!prose?.classList.contains('is-faded');
      document.dispatchEvent(new KeyboardEvent('keydown', { key: 'Escape', bubbles: true }));
      const okCleared = !document.querySelector('.ms-card-slab.is-focused') && !document.querySelector('.ms-card-slab.is-rel-up') && !prose?.classList.contains('is-faded');
      document.querySelector('.ms-card-slab[data-ms-slot="spectral-gap/mixing-time-corollary:full"]')?.click();
      return { ok: defaultOff && upRel && secFaded && proseFaded && okCleared, defaultOff, upRel, secFaded, proseFaded, okCleared };
    })()""")
    if not isinstance(dim_diag, dict) or not dim_diag.get("ok"):
        problems.append(f"Focus dim consistency or Esc unfocus failed ({dim_diag})")

    pin_diag = eval_js(cdp, """(() => {
      const doc = document.getElementById('ms-paper-doc'), beforeLeft = doc.getBoundingClientRect().left;
      const pinBtn = document.querySelector('[data-ms-pin-slot="spectral-gap/cayley-laplacian-def:full"]');
      if (!pinBtn) return { ok: false, missingBtn: true };
      pinBtn.click();
      const dock = document.getElementById('ms-float-dock'), afterLeft = doc.getBoundingClientRect().left;
      return { ok: !!dock && !dock.hidden && Math.abs(afterLeft - beforeLeft) <= 1.0 && dock.querySelectorAll('.ms-pin-item').length === 1, shift: Math.round((afterLeft - beforeLeft) * 10) / 10 };
    })()""")
    if not isinstance(pin_diag, dict) or not pin_diag.get("ok"):
        problems.append(f"zero-shift Floating Pin Stack check failed ({pin_diag})")

    # 2b. Resizable Pin pane sash + Editor width cycler + zero overlap when widened.
    resize_diag = eval_js(cdp, """(() => {
      const dock = document.getElementById('ms-float-dock'), pinSash = dock?.querySelector('[data-ms-resize-pin]');
      const edSash = document.querySelector('[data-ms-resize-editor="right"]'), canvas = document.getElementById('ms-loom-canvas'), doc = document.getElementById('ms-paper-doc');
      if (!dock || !pinSash || !edSash || !canvas || !doc) return { ok: false, missing: true };
      const pinW0 = dock.getBoundingClientRect().width, pr = pinSash.getBoundingClientRect();
      pinSash.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, cancelable: true, button: 0, pointerId: 2, clientX: pr.left + 3, clientY: pr.top + 40 }));
      window.dispatchEvent(new PointerEvent('pointermove', { bubbles: true, cancelable: true, pointerId: 2, clientX: pr.left - 180, clientY: pr.top + 40 }));
      window.dispatchEvent(new PointerEvent('pointerup', { bubbles: true, cancelable: true, pointerId: 2, clientX: pr.left - 180, clientY: pr.top + 40 }));
      const pinW1 = dock.getBoundingClientRect().width;
      document.getElementById('ms-width-btn')?.click();
      const wideW = canvas.getBoundingClientRect().width, noOverlap = doc.getBoundingClientRect().right <= dock.getBoundingClientRect().left + 2;
      pinSash.dispatchEvent(new MouseEvent('dblclick', { bubbles: true }));
      edSash.dispatchEvent(new MouseEvent('dblclick', { bubbles: true }));
      const pinReset = dock.getBoundingClientRect().width, pageReset = document.getElementById('ms-width-btn')?.textContent === 'Width: Page';
      return { ok: pinW1 > pinW0 + 140 && wideW > 950 && noOverlap && Math.abs(pinReset - pinW0) <= 2 && pageReset, pinW0: Math.round(pinW0), pinW1: Math.round(pinW1), wideW: Math.round(wideW), noOverlap, pageReset };
    })()""")
    if not isinstance(resize_diag, dict) or not resize_diag.get("ok"):
        problems.append(f"resizable editor/pin pane check failed ({resize_diag})")
    eval_js(cdp, "document.querySelector('[data-ms-clear-pins=\"1\"]')?.click()", return_by_value=False)

    # 3. Pointer drag with live floating ghost reorders sections, then server Undo/Redo reverses & replays it.
    eval_js(cdp, "document.querySelector('[data-ms-loom-mode=\"fisheye\"]').click(); document.querySelector('[data-ms-rib=\"sec-3\"]')?.click()", return_by_value=False)
    wait_raf_settled(cdp, frames=2)
    drag_diag = eval_js(
        cdp,
        """(() => {
              const sc = document.getElementById('ms-paper-scroll');
              if (sc) sc.scrollTop = 0;
              const handle = document.querySelector('#ms-sec-sec-2 .ms-rib-row .ms-drag-grip');
              const dstRib = document.querySelector('#ms-sec-sec-1 .ms-rib-row');
              if (!handle || !dstRib) return { ok: false, missing: true };
              const hr = handle.getBoundingClientRect();
              const dr = dstRib.getBoundingClientRect();
              handle.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, cancelable: true, button: 0, pointerId: 1, clientX: hr.left + 4, clientY: hr.top + 4 }));
              window.dispatchEvent(new PointerEvent('pointermove', { bubbles: true, cancelable: true, pointerId: 1, clientX: dr.left + 60, clientY: dr.top + 10 }));
              const hasGhost = !!document.querySelector('.ms-drag-ghost');
              window.dispatchEvent(new PointerEvent('pointerup', { bubbles: true, cancelable: true, pointerId: 1, clientX: dr.left + 60, clientY: dr.top + 10 }));
              return { ok: hasGhost };
            })()""",
    )
    sec_reordered = wait_until(
        cdp,
        "document.querySelector('#ms-paper-doc > section.ms-sec-block')?.getAttribute('data-ms-sec-id') === 'sec-2'",
        timeout=4.0,
    )
    eval_js(cdp, "document.querySelector('[data-ms-loom-mode=\"all\"]').click()", return_by_value=False)
    if not isinstance(drag_diag, dict) or not drag_diag.get("ok") or not sec_reordered:
        problems.append(f"pointer drag-and-drop with ghost failed (diag={drag_diag}, reordered={sec_reordered})")
    else:
        # Undo restores sec-1 to index 0; Redo moves sec-2 back; Undo restores clean order.
        eval_js(cdp, "document.getElementById('ms-undo-btn').click()", return_by_value=False)
        undone = wait_until(
            cdp,
            "document.querySelector('#ms-paper-doc > section.ms-sec-block')?.getAttribute('data-ms-sec-id') === 'sec-1' && !document.getElementById('ms-redo-btn').disabled",
            timeout=4.0,
        )
        eval_js(cdp, "document.getElementById('ms-redo-btn').click()", return_by_value=False)
        redone = wait_until(
            cdp,
            "document.querySelector('#ms-paper-doc > section.ms-sec-block')?.getAttribute('data-ms-sec-id') === 'sec-2'",
            timeout=4.0,
        )
        eval_js(cdp, "document.getElementById('ms-undo-btn').click()", return_by_value=False)
        wait_until(
            cdp,
            "document.querySelector('#ms-paper-doc > section.ms-sec-block')?.getAttribute('data-ms-sec-id') === 'sec-1'",
            timeout=4.0,
        )
        if not (undone and redone):
            problems.append(f"Undo/Redo failed after drag reorder (undone={undone}, redone={redone})")

    # 3b. Click-Move labeled .ms-move-slot bands + compact strip, and drag edge auto-scroll.
    move_ui_diag = eval_js(cdp, """(() => {
      const sc = document.getElementById('ms-paper-scroll'); if (sc) sc.scrollTop = 0;
      const moveBtn = document.querySelector('.ms-card-slab[data-ms-slot="spectral-gap/cayley-laplacian-def:full"] [data-ms-start-move]');
      if (!moveBtn) return { ok: false, missingBtn: true };
      moveBtn.click();
      const hasStrip = !!document.querySelector('.ms-moving-strip');
      const slotLbls = document.querySelectorAll('.ms-prose-seam.is-move-slot .ms-move-slot-lbl').length;
      const noops = document.querySelectorAll('.ms-prose-seam.is-move-noop').length;
      document.querySelector('[data-ms-cancel-move]')?.click();
      const cleanAfter = !document.querySelector('.ms-moving-strip') && document.querySelectorAll('.ms-move-slot-lbl').length === 0;
      return { ok: hasStrip && slotLbls >= 3 && noops >= 1 && cleanAfter, hasStrip, slotLbls, noops, cleanAfter };
    })()""")
    if not isinstance(move_ui_diag, dict) or not move_ui_diag.get("ok"):
        problems.append(f"click-Move labeled drop slots check failed ({move_ui_diag})")

    # Verify drag edge auto-scroll scrolls #ms-paper-scroll down when dragging near bottom edge.
    eval_js(
        cdp,
        """(() => {
              const sc = document.getElementById('ms-paper-scroll');
              if (sc) sc.scrollTop = 0;
              const grip = document.querySelector('.ms-card-slab[data-ms-slot="spectral-gap/cayley-laplacian-def:full"] .ms-drag-grip');
              if (!sc || !grip) return;
              const gr = grip.getBoundingClientRect();
              const sr = sc.getBoundingClientRect();
              grip.dispatchEvent(new PointerEvent('pointerdown', { bubbles: true, cancelable: true, button: 0, pointerId: 9, clientX: gr.left + 4, clientY: gr.top + 4 }));
              window.dispatchEvent(new PointerEvent('pointermove', { bubbles: true, cancelable: true, pointerId: 9, clientX: sr.left + 200, clientY: sr.bottom - 12 }));
            })()""",
        return_by_value=False,
    )
    autoscrolled = wait_until(cdp, "(document.getElementById('ms-paper-scroll')?.scrollTop || 0) > 20", timeout=2.0)
    eval_js(cdp, "window.dispatchEvent(new PointerEvent('pointercancel', { bubbles: true, pointerId: 9 }))", return_by_value=False)
    if not autoscrolled:
        problems.append("pointer drag near bottom edge did not auto-scroll #ms-paper-scroll")

    # 4. Ghosts popover projects unplaced cards and places one cleanly, then Undo removes it.
    eval_js(cdp, "document.getElementById('ms-ghosts-btn')?.click()", return_by_value=False)
    eval_js(cdp, "document.querySelector('[data-ms-ghost-strand=\"all\"]')?.click()", return_by_value=False)
    ghost_count_before = eval_js(cdp, "document.querySelectorAll('.ms-ghost-beat').length") or 0
    if ghost_count_before < 1:
        problems.append("Ghosts 'All unplaced' strand did not project any inline Ghost Beats")
    else:
        slabs_before = eval_js(cdp, "document.querySelectorAll('.ms-card-slab').length") or 0
        eval_js(cdp, "document.querySelector('.ms-ghost-beat [data-ms-place-dep]')?.click()", return_by_value=False)
        placed_ok = wait_until(
            cdp,
            f"document.querySelectorAll('.ms-card-slab').length === {slabs_before + 1}",
            timeout=4.0,
        )
        if not placed_ok:
            problems.append("Ghost Beat '+ Place here' did not add card to manuscript")
        else:
            eval_js(cdp, "document.getElementById('ms-undo-btn').click()", return_by_value=False)
            wait_until(cdp, f"document.querySelectorAll('.ms-card-slab').length === {slabs_before}", timeout=4.0)
    eval_js(cdp, "document.getElementById('ms-ghosts-btn')?.click(); document.querySelector('[data-ms-ghost-strand=\"none\"]')?.click()", return_by_value=False)

    # 5. On-demand diff drawer opens + switches Unified / Side-by-side.
    eval_js(
        cdp,
        """(() => {
              const s = document.querySelector('.ms-card-slab[data-ms-slot="spectral-gap/flattening-lemma:full"]');
              if (s) s.click();
              document.querySelector('[data-ms-toggle-diff="spectral-gap/flattening-lemma:full"]')?.click();
            })()""",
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
            "document.querySelector('[data-ms-diff-slot=\"spectral-gap/flattening-lemma:full\"] [data-ms-dmode=\"split\"]')?.click()",
            return_by_value=False,
        )
        split_vis = bool(
            eval_js(
                cdp,
                "!document.querySelector('[data-ms-diff-slot=\"spectral-gap/flattening-lemma:full\"] [data-ms-dview=\"split\"]').hidden",
            )
        )
        if not split_vis:
            problems.append("side-by-side diff view did not open")

    # 6. Inline prose edit persists to paper.tex, then Stash modal moves it into stash.toml.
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
    if not prose_saved or "QA_PROSE_EDIT_OK" not in tex_path.read_text(encoding="utf-8"):
        problems.append("inline prose save did not persist to paper.tex")

    eval_js(
        cdp,
        "document.querySelector('.ms-prose-block[data-ms-prose-id=\"prose-sec2\"] [data-ms-ask-del-prose]').click()",
        return_by_value=False,
    )
    if not bool(eval_js(cdp, "document.getElementById('ms-confirm-dialog').open && !document.getElementById('ms-confirm-stash').hidden")):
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

    # 7. Structured Section TeX unfurl & save (Edit LaTeX + Split preview tested in interactive_card_modal.py).
    eval_js(cdp, "document.querySelector('[data-ms-sec-unfurl=\"sec-3\"]')?.click()", return_by_value=False)
    sec_tex_open = bool(eval_js(cdp, "!document.querySelector('[data-ms-sec-tex=\"sec-3\"]').hidden"))
    if not sec_tex_open:
        problems.append("structured Section TeX unfurl did not open")
    else:
        eval_js(
            cdp,
            """(() => {
                  const ta = document.querySelector('[data-ms-sec-tex="sec-3"] [data-ms-stex-id="prose-sec3"] textarea');
                  if (ta) ta.value = ta.value + ' QA_SECTEX_OK';
                  document.querySelector('[data-ms-sec-tex-save="sec-3"]')?.click();
                })()""",
            return_by_value=False,
        )
        sec_tex_saved = wait_until(
            cdp,
            "document.querySelector('[data-ms-sec-tex=\"sec-3\"]').hidden",
            timeout=4.0,
        )
        if not sec_tex_saved or "QA_SECTEX_OK" not in tex_path.read_text(encoding="utf-8"):
            problems.append("structured Section TeX save did not persist to paper.tex")

    # 8. Raw TeX edit on a synced card triggers #ms-raw-card-dialog and preserves threads/ card files.
    card_path = mut_ws / "threads" / "spectral-gap" / "cards" / "cayley-laplacian-def.md"
    card_before = card_path.read_text(encoding="utf-8")
    eval_js(
        cdp,
        r"""(() => {
              document.getElementById('ms-raw-toggle-btn').click();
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
    eval_js(cdp, "document.getElementById('ms-raw-toggle-btn')?.click()", return_by_value=False)

    # 9. Format modal (AMS journal 12pt) + Split PDF toggle & Follow + overfull math after soft-refresh.
    eval_js(cdp, "document.querySelector('[data-ms-open-format]').click()", return_by_value=False)
    if not bool(eval_js(cdp, "document.getElementById('ms-format-dialog').open")):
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

    eval_js(cdp, "document.getElementById('ms-split-pdf-btn')?.click()", return_by_value=False)
    pdf_open = wait_until(
        cdp,
        "!document.getElementById('ms-split-pdf-pane').hidden && !!document.querySelector('#ms-pdf-stage iframe.pdf-frame.is-active')",
        timeout=4.0,
    )
    if not pdf_open:
        problems.append("Split PDF pane did not open active PDF iframe")
    elif (mut_ws / "manuscripts" / "sl2-spectral-gap" / "paper.aux").is_file():
        eval_js(
            cdp,
            "document.querySelector('.ms-card-slab[data-ms-slot=\"spectral-gap/mixing-time-corollary:full\"]')?.click()",
            return_by_value=False,
        )
        pdf_jumped = wait_until(
            cdp,
            """(() => {
                  const loc = document.getElementById('ms-pdf-loc')?.textContent || '';
                  const frames = Array.from(document.querySelectorAll('#ms-pdf-stage iframe.pdf-frame'));
                  const hasTarget = frames.some(f => /#(nameddest|page)=/.test(f.getAttribute('src') || ''));
                  return loc.includes('p. ') && hasTarget;
                })()""",
            timeout=4.0,
        )
        if not pdf_jumped:
            loc_txt = eval_js(cdp, "document.getElementById('ms-pdf-loc')?.textContent || ''")
            src_txt = eval_js(cdp, "document.querySelector('#ms-pdf-stage iframe.pdf-frame')?.getAttribute('src') || ''")
            problems.append(f"Split PDF Follow selection did not jump on card click (loc={loc_txt!r}, src={src_txt!r})")

    prev_ref_seq = int(eval_js(cdp, "parseInt(document.getElementById('ms-shell')?.dataset.msRefreshSeq || '0', 10) || 0") or 0)
    eval_js(
        cdp,
        "document.querySelectorAll('#ms-paper-doc .katex-display.is-overfull').forEach((n) => n.classList.remove('is-overfull')); "
        "window.Autocrank.softRefreshManuscript && window.Autocrank.softRefreshManuscript();",
        return_by_value=False,
    )
    soft_ref_ok = wait_until(
        cdp,
        f"(parseInt(document.getElementById('ms-shell')?.dataset.msRefreshSeq || '0', 10) || 0) > {prev_ref_seq}",
        timeout=4.0,
    )
    overfull_ok = soft_ref_ok and wait_until(
        cdp,
        "document.querySelectorAll('#ms-paper-doc .katex-display.is-overfull').length >= 1",
        timeout=4.0,
    )
    if not overfull_ok:
        problems.append(f"overfull display-math indicator missing after AMS journal narrow measure + soft-refresh (refreshed={soft_ref_ok})")

    # 10. Slide-over Gates drawer -> Export tab -> Gerby fileset export.
    eval_js(cdp, "document.getElementById('ms-gates-btn')?.click()", return_by_value=False)
    eval_js(cdp, "document.querySelector('[data-ms-rtab=\"export\"]')?.click()", return_by_value=False)
    wait_until(cdp, "!document.getElementById('ms-right').hidden && !document.querySelector('[data-ms-rpanel=\"export\"]').hidden", timeout=4.0)
    eval_js(cdp, "document.getElementById('ms-gerby-btn')?.click()", return_by_value=False)
    gerby_ok = wait_until(
        cdp,
        "(document.getElementById('ms-gerby-status')?.textContent || '').includes('Exported Gerby fileset')",
        timeout=4.0,
    )
    gerby_dir = mut_ws / "manuscripts" / "sl2-spectral-gap" / "gerby"
    if not (gerby_ok and (gerby_dir / "document.tex").is_file() and (gerby_dir / "tags" / "tags").is_file()):
        st_txt = eval_js(cdp, "document.getElementById('ms-gerby-status')?.textContent || ''")
        problems.append(f"Gerby fileset export failed (status={st_txt!r})")

    # 10b. Hover tooltips, Fisheye/Full Stream §N section collapse, and reusable floating Card Modal.
    check_tooltips_collapse_and_card_modal(cdp, problems)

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
            f"[PASS] {suite:34s} -> Manuscript Fisheye/Full, zero-jump focus, brackets, pins, drag+Undo/Redo, Ghosts, Section TeX, Split PDF, Gates/Gerby ok"
        )
