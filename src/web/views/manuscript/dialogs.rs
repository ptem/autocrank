use crate::manuscript::{NotationStyle, ResolvedManuscriptFormat};
use crate::markdown::escape_html;
use crate::web::types::AccessMode;
use crate::web::views::ui::render_manuscript_format_selects;

use crate::workspace::Workspace;

pub(super) fn render_new_manuscript_form(
    ws: &Workspace,
    csrf_token: &str,
    form_class: &str,
    slug_placeholder: &str,
    cancel_dialog_id: Option<&str>,
    submit_label: &str,
) -> String {
    let csrf = escape_html(csrf_token);
    let mut thread_opts = String::from(r#"<option value="">None (empty draft)</option>"#);
    for (ts, td) in &ws.threads {
        thread_opts.push_str(&format!(
            r#"<option value="{ts_esc}">{ts_esc} &mdash; {title_esc}</option>"#,
            ts_esc = escape_html(ts),
            title_esc = escape_html(&td.config.title),
        ));
    }
    let actions = if let Some(did) = cancel_dialog_id {
        format!(
            r#"<div class="confirm-dialog-actions">
      <button type="button" class="btn" data-ms-close-dialog="{did}">Cancel</button>
      <button type="submit" class="btn primary">{submit_label}</button>
    </div>"#
        )
    } else {
        format!(r#"<div><button type="submit" class="btn primary">{submit_label}</button></div>"#)
    };
    format!(
        r##"<form method="post" action="/manuscript/new" class="{form_class}" data-no-dirty="1">
    <input type="hidden" name="csrf" value="{csrf}" />
    <label>Paper title
      <input type="text" name="title" placeholder="e.g. Uniform Spectral Gaps in Cayley Graphs" required />
    </label>
    <label>Slug (optional)
      <input type="text" name="slug" placeholder="{slug_placeholder}" />
    </label>
    <label>Authors (comma-separated, optional)
      <input type="text" name="authors" placeholder="A. Author, B. Collaborator" />
    </label>
    <div class="ms-fmt-grid">
      <label>Starting preset
        <select name="preset">
          <option value="paper" selected>Paper (amsart &middot; abstract)</option>
          <option value="notes">Notes (article &middot; no abstract)</option>
        </select>
      </label>
      <label>Engine
        <select name="engine">
          <option value="tex" selected>LaTeX (paper.tex)</option>
          <option value="typst">Typst (paper.typ)</option>
        </select>
      </label>
    </div>
    <div class="ms-fmt-grid">
      <label>Seed from thread (optional)
        <select name="seed_thread">{thread_opts}</select>
      </label>
      <label>Or seed card with prerequisites (optional)
        <input type="text" name="seed_for" class="mono" placeholder="thread/card-slug" />
      </label>
    </div>
    {actions}
  </form>"##
    )
}

pub(super) fn render_manuscript_dialogs(
    ws: &Workspace,
    mode: AccessMode,
    csrf_token: &str,
    insp: &crate::manuscript::ManuscriptInspection,
    inherited_fmt: &ResolvedManuscriptFormat,
) -> String {
    if mode.is_read_only() {
        return String::new();
    }
    let slug = insp.slug.as_str();
    let paper_fmt = insp.manifest.format.as_ref();
    let paper_notation = insp.manifest.effective_notation();
    let lang = if insp.manifest.engine == crate::manuscript::ManuscriptEngine::Typst {
        "Typst"
    } else {
        "TeX"
    };
    let csrf = escape_html(csrf_token);
    let mut out = String::new();

    // 1. Universal delete / stash guard modal (distinct IDs from shell #unlink-dialog).
    out.push_str(
        r##"<dialog id="ms-confirm-dialog" class="confirm-dialog" aria-labelledby="ms-confirm-title">
  <h2 id="ms-confirm-title">Remove item?</h2>
  <p id="ms-confirm-body"></p>
  <div class="confirm-dialog-actions">
    <button type="button" id="ms-confirm-cancel" class="btn">Cancel</button>
    <button type="button" id="ms-confirm-stash" class="btn primary" hidden>Stash prose</button>
    <button type="button" id="ms-confirm-delete" class="btn-danger">Delete permanently</button>
  </div>
</dialog>"##,
    );

    // 1b. Raw source card-block edit notice modal (warns without forcing rigid DAG invalidation).
    out.push_str(&format!(
        r##"<dialog id="ms-raw-card-dialog" class="confirm-dialog ms-modal-wide" aria-labelledby="ms-raw-card-title">
  <h2 id="ms-raw-card-title">Save edits inside synced card block?</h2>
  <p id="ms-raw-card-lead" class="small muted"></p>
  <ul id="ms-raw-card-list" class="ms-raw-card-list"></ul>
  <p id="ms-raw-card-note" class="small muted">Card files under <code class="mono">threads/</code> and downstream Merkle hashes stay untouched. Modified block(s) will be marked as local paper wording so bulk card sync does not overwrite your wording, and you can diff or revert to the canonical card anytime.</p>
  <div class="confirm-dialog-actions">
    <button type="button" id="ms-raw-card-cancel" class="btn">Back to {lang} editor</button>
    <button type="button" id="ms-raw-card-confirm" class="btn primary">Save as local paper wording</button>
  </div>
</dialog>"##
    ));

    // 2. Create new manuscript modal (data-no-dirty="1" so cancelling never marks page dirty).
    let new_form = render_new_manuscript_form(
        ws,
        csrf_token,
        "form-stack",
        "auto-derived from title (e.g. sl2-spectral-gap)",
        Some("ms-new-dialog"),
        "Create manuscript",
    );
    out.push_str(&format!(
        r##"<dialog id="ms-new-dialog" class="confirm-dialog ms-modal-wide" aria-labelledby="ms-new-title">
  <h2 id="ms-new-title">New manuscript</h2>
  {new_form}
</dialog>"##
    ));

    // 3. Per-paper format override modal (inherits Global <- Project <- Paper).
    {
        let cur = paper_fmt.cloned().unwrap_or_default();
        let slug_esc = escape_html(slug);
        let opts = render_manuscript_format_selects(&cur, inherited_fmt);
        let not_compact_sel = if paper_notation == NotationStyle::Compact {
            " selected"
        } else {
            ""
        };
        let not_expanded_sel = if paper_notation == NotationStyle::Expanded {
            " selected"
        } else {
            ""
        };

        out.push_str(&format!(
            r##"<dialog id="ms-format-dialog" class="confirm-dialog ms-modal-wide" aria-labelledby="ms-format-title">
  <h2 id="ms-format-title">Paper formatting ({slug_esc})</h2>
  <p class="small muted">Overrides project and global paper layout defaults for this manuscript, and sets compiled preamble notation independently of the browser reading toggle. Saving refreshes the fenced preamble without touching prose or cards.</p>
  <form method="post" action="/manuscript/{slug_esc}/format" id="ms-format-form" class="form-stack" data-no-dirty="1">
    <input type="hidden" name="csrf" value="{csrf}" />
    <div class="ms-fmt-grid">
      <label>Document class preset
        <select name="preset">{preset_opts}</select>
      </label>
      <label>Font size
        <select name="font_size">{fsize_opts}</select>
      </label>
      <label>Page margins
        <select name="margins">{margin_opts}</select>
      </label>
      <label>Equation numbers
        <select name="eq_numbering">{eq_opts}</select>
      </label>
      <label>Theorem numbering
        <select name="thm_numbering">{thm_opts}</select>
      </label>
      <label>Bibliography style
        <select name="bib_style">{bib_opts}</select>
      </label>
      <label>Compiled preamble notation
        <select name="notation">
          <option value="compact"{not_compact_sel}>Compact (short shorthand macros)</option>
          <option value="expanded"{not_expanded_sel}>Expanded (full expanded notation)</option>
        </select>
      </label>
    </div>
    <label>Extra preamble lines (optional)
      <textarea name="extra_preamble" rows="4" class="mono" placeholder="\usepackage{{microtype}}">{extra_val}</textarea>
    </label>
    <div class="confirm-dialog-actions">
      <button type="button" class="btn" data-ms-close-dialog="ms-format-dialog">Cancel</button>
      <button type="submit" class="btn primary">Save formatting</button>
    </div>
  </form>
</dialog>"##,
            preset_opts = opts.preset,
            fsize_opts = opts.font_size,
            margin_opts = opts.margins,
            eq_opts = opts.eq_numbering,
            thm_opts = opts.thm_numbering,
            bib_opts = opts.bib_style,
            extra_val = opts.extra_preamble,
        ));
    }

    out
}
