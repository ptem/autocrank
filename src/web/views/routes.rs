use super::shell::{AccessMode, page_shell};
use crate::markdown::{escape_html, render_markdown_in_workspace};
use crate::model::RouteStatus;
use crate::workspace::{ThreadData, Workspace};

pub fn render_routes_page(
    ws: &Workspace,
    td: &ThreadData,
    flash: Option<&str>,
    mode: AccessMode,
    csrf_token: &str,
) -> String {
    let slug = escape_html(&td.slug);
    let csrf = escape_html(csrf_token);
    let flash_html = flash
        .map(|m| {
            format!(
                r#"<div class="alert success" style="margin-bottom:14px">{}</div>"#,
                escape_html(m)
            )
        })
        .unwrap_or_default();

    let mut n_active = 0usize;
    let mut n_parked = 0usize;
    let mut n_dead = 0usize;
    let mut n_done = 0usize;
    for r in td.routes.routes.values() {
        match r.status {
            RouteStatus::Active => n_active += 1,
            RouteStatus::Parked => n_parked += 1,
            RouteStatus::DeadEnd => n_dead += 1,
            RouteStatus::Succeeded => n_done += 1,
        }
    }

    let mut rows = String::new();
    for (rid, r) in &td.routes.routes {
        let rid_esc = escape_html(rid);
        let bcls = match r.status {
            RouteStatus::Active => "primary",
            RouteStatus::Parked => "warning",
            RouteStatus::DeadEnd => "error",
            RouteStatus::Succeeded => "success",
        };
        let mut details = String::new();
        if !r.summary.trim().is_empty() {
            details.push_str(&format!(
                r#"<div class="route-note">{}</div>"#,
                render_markdown_in_workspace(&r.summary, ws, &td.slug)
            ));
        }
        if !r.obstacle.trim().is_empty() {
            details.push_str(&format!(
                r#"<div class="small route-note" style="margin-top:4px;color:var(--error)"><strong>Obstacle:</strong> {}</div>"#,
                render_markdown_in_workspace(&r.obstacle, ws, &td.slug)
            ));
        }
        if !r.revisit_when.trim().is_empty() {
            details.push_str(&format!(
                r#"<div class="small muted route-note" style="margin-top:4px"><strong>Revisit when:</strong> {}</div>"#,
                render_markdown_in_workspace(&r.revisit_when, ws, &td.slug)
            ));
        }
        if details.is_empty() {
            details.push_str(r#"<span class="muted small">No notes recorded.</span>"#);
        }

        let claims_col = if r.claims.is_empty() {
            r#"<span class="muted small">None</span>"#.to_string()
        } else {
            r.claims
                .iter()
                .map(|c| {
                    let title = td
                        .claims
                        .get(c)
                        .map_or(c.as_str(), |doc| doc.frontmatter.title.as_str());
                    format!(
                        r#"<a href="/t/{slug}/c/{c}">{t}</a>"#,
                        c = escape_html(c),
                        t = escape_html(title)
                    )
                })
                .collect::<Vec<_>>()
                .join(", ")
        };

        let action_col = if mode.is_read_only() {
            String::new()
        } else {
            let sel = |st: RouteStatus| if r.status == st { " selected" } else { "" };
            format!(
                r#"<td>
  <details>
    <summary class="small" style="cursor:pointer;color:var(--link)">Update</summary>
    <form method="post" action="/t/{slug}/routes/update" class="form-stack" style="margin-top:6px;min-width:220px">
      <input type="hidden" name="csrf" value="{csrf}" />
      <input type="hidden" name="route_id" value="{rid_esc}" />
      <select name="status">
        <option value="active"{s_act}>active</option>
        <option value="parked"{s_prk}>parked</option>
        <option value="dead_end"{s_ded}>dead_end</option>
        <option value="succeeded"{s_suc}>succeeded</option>
      </select>
      <input type="text" name="obstacle" value="{obs}" placeholder="Obstacle / counterexample" />
      <input type="text" name="revisit_when" value="{rev}" placeholder="Revisit condition" />
      <button type="submit">Save</button>
    </form>
  </details>
</td>"#,
                s_act = sel(RouteStatus::Active),
                s_prk = sel(RouteStatus::Parked),
                s_ded = sel(RouteStatus::DeadEnd),
                s_suc = sel(RouteStatus::Succeeded),
                obs = escape_html(&r.obstacle),
                rev = escape_html(&r.revisit_when),
            )
        };

        rows.push_str(&format!(
            r#"<tr>
  <td>
    <div style="font-weight:600">{title}</div>
    <div class="small muted"><code>{rid_esc}</code></div>
  </td>
  <td><span class="badge {bcls}">{st}</span></td>
  <td>{details}</td>
  <td>{claims_col}</td>
  {action_col}
</tr>"#,
            title = escape_html(&r.title),
            st = r.status.label(),
        ));
    }

    let colspan = if mode.is_read_only() { 4 } else { 5 };
    if rows.is_empty() {
        rows.push_str(&format!(
            r#"<tr><td colspan="{colspan}" class="muted" style="text-align:center;padding:18px">No routes or dead ends logged yet. Agents log them via <code>autocrank route add {slug} "..."</code>, or use <strong>+ Log route</strong> above.</td></tr>"#
        ));
    }

    let action_th = if mode.is_read_only() {
        ""
    } else {
        "<th>Actions</th>"
    };

    let claim_opts: String = td
        .claims
        .iter()
        .map(|(cid, doc)| {
            format!(
                r#"<option value="{cid}">{t}</option>"#,
                cid = escape_html(cid),
                t = escape_html(&doc.frontmatter.title)
            )
        })
        .collect();

    let add_popover = if mode.is_read_only() {
        String::new()
    } else {
        format!(
            r#"<details class="pop-wrap">
  <summary class="btn-like" style="padding:5px 10px;border:1px solid var(--border);border-radius:5px;background:var(--card);font-size:13px;font-weight:500">+ Log route</summary>
  <div class="pop-menu right">
    <form method="post" action="/t/{slug}/routes/add" class="form-stack">
      <input type="hidden" name="csrf" value="{csrf}" />
      <input type="text" name="title" placeholder="Approach title..." required />
      <div style="display:flex;gap:6px;min-width:0">
        <select name="status" style="flex:0 0 118px;min-width:0">
          <option value="dead_end">dead_end</option>
          <option value="active">active</option>
          <option value="parked">parked</option>
          <option value="succeeded">succeeded</option>
        </select>
        <select name="claims" style="flex:1;min-width:0">
          <option value="">No linked claim</option>
          {claim_opts}
        </select>
      </div>
      <input type="text" name="obstacle" placeholder="Obstacle / why it failed (optional)" />
      <input type="text" name="summary" placeholder="Short mechanism note (optional)" />
      <input type="text" name="revisit_when" placeholder="Revisit condition (optional)" />
      <button type="submit" class="primary">Save route</button>
    </form>
  </div>
</details>"#
        )
    };

    let body_inner = format!(
        r#"<div class="wide-page"><div class="wide-inner">
  {flash_html}
  <div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:8px;gap:12px;flex-wrap:wrap">
    <div>
      <h1 style="font-size:17px;margin:0">Routes &amp; dead ends</h1>
      <div class="small muted" style="margin-top:2px"><code>threads/{slug}/routes.toml</code> &middot; injected into scout / falsify / develop prompts (hidden from referee)</div>
    </div>
    {add_popover}
  </div>
  <div class="small muted tabular" style="margin-bottom:14px;display:flex;gap:14px;flex-wrap:wrap">
    <span>Active: <strong>{n_active}</strong></span>
    <span>Parked: <strong>{n_parked}</strong></span>
    <span>Dead ends: <strong>{n_dead}</strong></span>
    <span>Succeeded: <strong>{n_done}</strong></span>
  </div>
  <div class="table-wrap">
    <table>
      <thead><tr><th>Route</th><th>Status</th><th>Mechanism, obstacle &amp; revisit condition</th><th>Claims</th>{action_th}</tr></thead>
      <tbody>{rows}</tbody>
    </table>
  </div>
</div></div>"#
    );

    page_shell(
        ws,
        td,
        "routes",
        &format!("{} — Routes & dead ends", td.slug),
        mode,
        csrf_token,
        &body_inner,
    )
}
