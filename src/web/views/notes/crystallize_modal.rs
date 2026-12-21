use crate::markdown::escape_html;
use crate::web::types::{AccessMode, LabScriptItem};
use crate::workspace::ThreadData;

pub(super) fn render_lab_modals(
    td: &ThreadData,
    active_file: &str,
    scripts: &[LabScriptItem],
    mode: AccessMode,
) -> String {
    if mode.is_read_only() {
        return String::new();
    }
    let single = render_single_card_modal(td, active_file, scripts);
    let spawn = render_spawn_trail_modal(td, active_file);
    let batch = render_batch_crystallize_modal(td, active_file);
    format!("{single}\n{spawn}\n{batch}")
}

fn render_single_card_modal(
    td: &ThreadData,
    active_file: &str,
    scripts: &[LabScriptItem],
) -> String {
    let mut script_opts = String::from(r#"<option value="">None (prose / pure math)</option>"#);
    for s in scripts {
        script_opts.push_str(&format!(
            r#"<option value="{r}">notes/scripts/{r} (copy as sanity check)</option>"#,
            r = escape_html(&s.rel)
        ));
    }
    format!(
        r#"<dialog id="lab-single-modal" class="lab-modal" aria-labelledby="lab-single-title">
  <form id="lab-single-form" class="lab-modal-shell" data-no-dirty="1" data-js-submit="1" data-thread="{slug}" data-trail="{file}">
    <div class="lab-modal-head">
      <h2 id="lab-single-title">Create Board card from trail</h2>
      <button type="button" class="lab-mini-btn" data-lab-close-modal="lab-single-modal" aria-label="Close">Esc</button>
    </div>
    <div class="lab-modal-body">
      <div id="lab-single-err" class="alert inline error" hidden></div>
      <div class="lab-field-row">
        <label class="lab-field">
          <span class="small muted">Kind</span>
          <select name="kind" id="lab-single-kind">
            <option value="claim">Claim (theorem / lemma)</option>
            <option value="definition">Definition (setup / construction)</option>
            <option value="example">Example (worked case / script)</option>
            <option value="dead_end">Dead end (counterexample / obstruction)</option>
          </select>
        </label>
        <label class="lab-field" style="flex:1.4">
          <span class="small muted">Slug (optional)</span>
          <input type="text" name="slug" id="lab-single-slug" placeholder="auto-derived from title" />
        </label>
      </div>
      <div id="lab-single-src-hint" class="lab-calm-hint small muted">Already a published result? Store as <code>SRC</code> in Library instead.</div>
      <label class="lab-field">
        <span class="small muted">Title (clean prose)</span>
        <input type="text" name="title" id="lab-single-title-inp" placeholder="e.g. Parity lower bound for unitary twists" required />
      </label>
      <label class="lab-field">
        <span class="small muted">Statement</span>
        <textarea name="statement" id="lab-single-stmt" rows="6" placeholder="Card statement (plain Markdown + KaTeX)..." required></textarea>
      </label>
      <div id="lab-single-route-note" class="lab-calm-hint small" hidden></div>
      <label class="lab-field">
        <span class="small muted">Unhashed <code>## Notes</code> (optional)</span>
        <textarea name="notes" id="lab-single-notes" rows="2" placeholder="Working intuition, scratch context, or routed dead-end refs..."></textarea>
      </label>
      <label class="lab-field">
        <span class="small muted">Attach script as a check (optional)</span>
        <select name="attach_script" id="lab-single-script">{script_opts}</select>
      </label>
      <input type="hidden" name="line_end" id="lab-single-line-end" value="" />
    </div>
    <div class="lab-modal-foot">
      <span class="small muted">Adds <code>&crarr; On Board: [[slug]]</code> backlink in <code>notes/{file}</code></span>
      <div class="lab-modal-actions">
        <button type="button" data-lab-close-modal="lab-single-modal">Cancel</button>
        <button type="submit" class="primary" id="lab-single-submit">Create on Board</button>
      </div>
    </div>
  </form>
</dialog>"#,
        slug = escape_html(&td.slug),
        file = escape_html(active_file),
    )
}

fn render_spawn_trail_modal(td: &ThreadData, active_file: &str) -> String {
    format!(
        r#"<dialog id="lab-spawn-modal" class="lab-modal" aria-labelledby="lab-spawn-title">
  <form id="lab-spawn-form" class="lab-modal-shell" data-no-dirty="1" data-js-submit="1" data-thread="{slug}" data-source="{file}">
    <div class="lab-modal-head">
      <h2 id="lab-spawn-title">New exploration trail</h2>
      <button type="button" class="lab-mini-btn" data-lab-close-modal="lab-spawn-modal" aria-label="Close">Esc</button>
    </div>
    <div class="lab-modal-body">
      <div id="lab-spawn-err" class="alert inline error" hidden></div>
      <label class="lab-field">
        <span class="small muted">Trail title</span>
        <input type="text" name="title" id="lab-spawn-title-inp" placeholder="e.g. Parity twist sweep" required />
      </label>
      <label class="lab-field">
        <span class="small muted">Filename hint (creates <code>notes/explore-&lt;slug&gt;.md</code>)</span>
        <input type="text" name="slug_hint" id="lab-spawn-slug-inp" placeholder="parity-twist" />
      </label>
      <label class="lab-field">
        <span class="small muted">Seed text moved from <code>notes/{file}</code></span>
        <textarea name="selected_text" id="lab-spawn-text" rows="5" placeholder="Optional initial hunch or selected scratch lines..."></textarea>
      </label>
    </div>
    <div class="lab-modal-foot">
      <span class="small muted">Leaves a backlink in <code>notes/{file}</code></span>
      <div class="lab-modal-actions">
        <button type="button" data-lab-close-modal="lab-spawn-modal">Cancel</button>
        <button type="submit" class="primary" id="lab-spawn-submit">Create trail</button>
      </div>
    </div>
  </form>
</dialog>"#,
        slug = escape_html(&td.slug),
        file = escape_html(active_file),
    )
}

fn render_batch_crystallize_modal(td: &ThreadData, active_file: &str) -> String {
    format!(
        r#"<dialog id="lab-batch-modal" class="lab-modal wide" aria-labelledby="lab-batch-title">
  <form id="lab-batch-form" class="lab-modal-shell" data-no-dirty="1" data-js-submit="1" data-thread="{slug}" data-trail="{file}">
    <div class="lab-modal-head">
      <div>
        <h2 id="lab-batch-title">Review staged crystallize plan</h2>
        <div id="lab-batch-sub" class="small muted">Staged for <code>notes/{file}</code></div>
      </div>
      <button type="button" class="lab-mini-btn" data-lab-close-modal="lab-batch-modal" aria-label="Close">Esc</button>
    </div>
    <div class="lab-modal-body" id="lab-batch-body">
      <div id="lab-batch-err" class="alert inline error" hidden></div>
      <div id="lab-batch-triage-bar" class="lab-calm-hint small" hidden></div>
      <div id="lab-batch-blockers" class="alert inline error" hidden></div>
      <div id="lab-batch-rows" class="lab-batch-rows"></div>
      <div id="lab-batch-suspect-wrap" class="lab-suspect-override" hidden>
        <label class="small">
          <input type="checkbox" id="lab-batch-allow-suspect" />
          <span>Human override: allow citing flagged <code>suspect</code> excerpt in this batch</span>
        </label>
      </div>
    </div>
    <div class="lab-modal-foot">
      <button type="button" id="lab-batch-dismiss-btn">Dismiss plan</button>
      <div class="lab-modal-actions">
        <button type="button" data-lab-close-modal="lab-batch-modal">Cancel</button>
        <button type="submit" class="primary" id="lab-batch-apply-btn">Create on Board</button>
      </div>
    </div>
  </form>
</dialog>"#,
        slug = escape_html(&td.slug),
        file = escape_html(active_file),
    )
}
