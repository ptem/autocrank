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
    """Verify Calm Editorial manuscript flows: Compact (O) fold, rail toggles, inline prose edit,
    stash-or-delete modal, upstream diff drawer + sync, TeX/PDF tab switches, and Format modal."""
    suite = "flow-g-manuscript-workbench"
    navigate_and_wait(cdp, f"{base_url}/manuscript/sl2-spectral-gap")
    wait_raf_settled(cdp, frames=2)

    problems: list[str] = []

    # 1. Verify Compact (O) lens toggles smoothly and returns to expanded view.
    eval_js(cdp, "document.getElementById('ms-compact-btn').click()", return_by_value=False)
    compact_on = bool(
        eval_js(
            cdp,
            "document.getElementById('ms-paper-doc').classList.contains('is-compact') && document.getElementById('ms-compact-btn').getAttribute('aria-pressed') === 'true'",
        )
    )
    eval_js(cdp, "document.getElementById('ms-compact-btn').click()", return_by_value=False)
    compact_off = bool(
        eval_js(cdp, "!document.getElementById('ms-paper-doc').classList.contains('is-compact')")
    )
    if not (compact_on and compact_off):
        problems.append(f"compact toggle failed (on={compact_on}, off={compact_off})")

    # 2. Verify collapsible left/right rails via integrated header buttons.
    eval_js(cdp, "document.querySelector('[data-ms-toggle-rail=\"left\"]').click()", return_by_value=False)
    left_collapsed = bool(eval_js(cdp, "document.getElementById('ms-shell').getAttribute('data-hide-left') === '1'"))
    eval_js(cdp, "document.querySelector('[data-ms-toggle-rail=\"left\"]').click()", return_by_value=False)
    left_restored = bool(eval_js(cdp, "document.getElementById('ms-shell').getAttribute('data-hide-left') !== '1'"))
    if not (left_collapsed and left_restored):
        problems.append(f"rail collapse toggle failed (collapsed={left_collapsed}, restored={left_restored})")

    # 3. Verify collapsed-by-default diff drawer opens on demand + switches Unified/Side-by-side.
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

    # 4. Inline prose edit persists to paper.tex on disk.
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

    # 5. Stash-or-delete modal guard when removing prose block -> Stash saves into stash.toml.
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

    # 6. Paper formatting modal opens and saves cleanly.
    eval_js(cdp, "document.querySelector('[data-ms-open-format]').click()", return_by_value=False)
    fmt_open = bool(eval_js(cdp, "document.getElementById('ms-format-dialog').open"))
    if not fmt_open:
        problems.append("paper formatting modal did not open")
    else:
        eval_js(
            cdp,
            """(() => {
                  const sel = document.querySelector('#ms-format-form select[name="font_size"]');
                  if (sel) sel.value = '12pt';
                  document.querySelector('#ms-format-form button[type="submit"]').click();
                })()""",
            return_by_value=False,
        )
        fmt_closed = wait_until(cdp, "!document.getElementById('ms-format-dialog').open", timeout=4.0)
        if not fmt_closed or "12pt" not in tex_path.read_text(encoding="utf-8"):
            problems.append("paper formatting modal did not update paper.tex preamble")

    # 7. TeX and PDF representation tabs render cleanly.
    eval_js(cdp, "document.querySelector('[data-ms-view=\"tex\"]').click()", return_by_value=False)
    tex_vis = bool(eval_js(cdp, "!document.querySelector('[data-ms-panel=\"tex\"]').hidden"))
    eval_js(cdp, "document.querySelector('[data-ms-view=\"pdf\"]').click()", return_by_value=False)
    pdf_vis = bool(
        eval_js(
            cdp,
            "!document.querySelector('[data-ms-panel=\"pdf\"]').hidden && !!document.getElementById('ms-pdf-frame')",
        )
    )
    if not (tex_vis and pdf_vis):
        problems.append(f"view tab switching failed (tex={tex_vis}, pdf={pdf_vis})")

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
            f"[PASS] {suite:34s} -> Compact (O), rail collapse, on-demand diff, inline prose, stash modal, Format modal, TeX/PDF ok"
        )
