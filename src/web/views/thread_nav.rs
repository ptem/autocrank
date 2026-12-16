use super::shell::AccessMode;
use crate::markdown::escape_html;
use crate::model::ThreadStatus;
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
          <option value="hybrid">hybrid (Python/Sage + optional Lean 4)</option>
          <option value="informal">informal (computational + referee)</option>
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

pub(super) fn render_board_lanes_and_edges(
    layout: &crate::graph::DagLayout,
    shift_x: f64,
    shift_y: f64,
    mode: AccessMode,
) -> (String, String) {
    let mut lanes_html = String::new();
    for lane in &layout.lanes {
        lanes_html.push_str(&super::project_map::render_workspace_lane_html(
            lane, shift_x, shift_y, mode,
        ));
    }

    let mut edges_svg = String::new();
    for e in &layout.edges {
        let mut cls = format!("cb-edge {}", e.severity.css_class());
        if e.is_cross_thread {
            cls.push_str(" edge-cross");
        }
        if e.is_cycle {
            cls.push_str(" edge-cycle");
        }
        if e.is_source {
            cls.push_str(" edge-source");
        }
        if e.is_suspect_source {
            cls.push_str(" edge-suspect-source");
        }
        let marker = match e.severity {
            crate::graph::EdgeSeverity::Blocker => "url(#cb-arr-blocker)",
            crate::graph::EdgeSeverity::Clean => "url(#cb-arr-clean)",
            crate::graph::EdgeSeverity::Warn => "url(#cb-arr-warn)",
            crate::graph::EdgeSeverity::Muted => "url(#cb-arr-muted)",
        };
        edges_svg.push_str(&format!(
            r#"<path class="{cls}" data-from="{from}" data-to="{to}" d="{d}" marker-end="{marker}" />"#,
            from = escape_html(&e.from),
            to = escape_html(&e.to),
            d = e.path_d,
        ));
    }
    (lanes_html, edges_svg)
}
