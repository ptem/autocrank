use crate::markdown::escape_html;
use crate::model::ThreadStatus;
use crate::web::types::AccessMode;
use crate::workspace::{ThreadData, Workspace};

pub(super) fn render_new_thread_popover(
    ws: &Workspace,
    mode: AccessMode,
    csrf_token: &str,
) -> String {
    if mode.is_read_only() {
        return String::new();
    }
    let mut import_opts = String::from(r#"<option value="">None</option>"#);
    for want in [ThreadStatus::Settled, ThreadStatus::Active] {
        for (slug, td) in &ws.threads {
            if td.config.status != want {
                continue;
            }
            let tag = if want == ThreadStatus::Settled {
                " [settled]"
            } else {
                ""
            };
            import_opts.push_str(&format!(
                r#"<option value="{s}">{s}{tag}</option>"#,
                s = escape_html(slug),
            ));
        }
    }
    let import_field = if ws.threads.is_empty() {
        String::new()
    } else {
        format!(
            r#"<label>Import foundation thread (optional)
        <select name="import_thread">{import_opts}</select>
      </label>"#
        )
    };
    format!(
        r#"<details class="pop-wrap">
  <summary class="btn" title="Create new thread">+</summary>
  <div class="pop-menu">
    <form method="post" action="/threads/new" class="form-stack" data-no-dirty="1">
      <input type="hidden" name="csrf" value="{csrf}" />
      <label>Thread title
        <input type="text" name="title" placeholder="e.g. Sphere packing bounds" required />
      </label>
      <label>Verification mode
        <select name="mode">
          <option value="informal" selected>informal (computational + referee)</option>
          <option value="hybrid">hybrid (Python/Sage + optional Lean 4)</option>
          <option value="formal">formal (Lean 4 required)</option>
        </select>
      </label>
      <label>Research question (optional)
        <input type="text" name="question" placeholder="Main question for this thread" />
      </label>
      {import_field}
      <button type="submit" class="primary">Create thread</button>
    </form>
  </div>
</details>"#,
        csrf = escape_html(csrf_token)
    )
}

pub(super) fn render_grouped_thread_options(ws: &Workspace, active_slug: &str) -> String {
    let has_non_active = ws
        .threads
        .values()
        .any(|td| td.config.status != ThreadStatus::Active);
    let render_opt = |slug: &str, td: &ThreadData| {
        let sel = if slug == active_slug { " selected" } else { "" };
        let suffix = match td.config.status {
            ThreadStatus::Active => "",
            ThreadStatus::Settled => " · settled",
            ThreadStatus::Parked => " · parked",
        };
        format!(
            r#"<option value="{s}" data-mode="{m}"{sel}>{s} ({m}{suffix})</option>"#,
            s = escape_html(slug),
            m = td.config.mode,
        )
    };
    if !has_non_active {
        return ws
            .threads
            .iter()
            .map(|(slug, td)| render_opt(slug, td))
            .collect();
    }
    let mut out = String::new();
    for (label, want) in [
        ("Active", ThreadStatus::Active),
        ("Settled foundations", ThreadStatus::Settled),
        ("Parked", ThreadStatus::Parked),
    ] {
        let group_opts: String = ws
            .threads
            .iter()
            .filter(|(_, td)| td.config.status == want)
            .map(|(slug, td)| render_opt(slug, td))
            .collect();
        if !group_opts.is_empty() {
            out.push_str(&format!(
                r#"<optgroup label="{label}">{group_opts}</optgroup>"#
            ));
        }
    }
    out
}
