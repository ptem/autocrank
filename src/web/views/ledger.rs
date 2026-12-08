use super::shell::{AccessMode, page_shell};
use crate::markdown::{escape_html, render_markdown_in_workspace, render_markdown_with_math};
use crate::workspace::{ThreadData, Workspace};

pub fn render_ledger_page(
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

    let conv_colspan = if mode.is_read_only() { 5 } else { 6 };
    let conv_action_th = if mode.is_read_only() {
        ""
    } else {
        "<th>Actions</th>"
    };

    // 1. Shared workspace-root conventions (`conventions.toml`)
    let mut shared_rows = String::new();
    for (key, cv) in &ws.conventions.symbols {
        let k_esc = escape_html(key);
        let shadowed = td.conventions.symbols.contains_key(key);
        let shadow_tag = if shadowed {
            r#" <span class="badge warning" title="Overridden by thread conventions.toml">shadowed in thread</span>"#
        } else {
            ""
        };
        let mut used: Vec<(String, String)> = Vec::new();
        for (ot_slug, otd) in &ws.threads {
            for (oid, oc) in &otd.claims {
                if oc.frontmatter.conventions.iter().any(|x| x == key) {
                    used.push((ot_slug.clone(), oid.clone()));
                }
            }
        }
        let macro_col = cv.katex_macro.as_ref().map_or_else(
            || r#"<span class="muted">None</span>"#.into(),
            |(k, v)| format!("<code>{} &rarr; {}</code>", escape_html(k), escape_html(v)),
        );
        let macro_val = cv
            .katex_macro
            .as_ref()
            .map(|(k, v)| format!("{k}={v}"))
            .unwrap_or_default();
        let src_note_html = cv
            .source_notation
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|s| {
                format!(
                    r#"<div class="small muted" style="margin-top:4px">Source notation: {}</div>"#,
                    render_markdown_in_workspace(s.trim(), ws, &td.slug)
                )
            })
            .unwrap_or_default();
        let action_col = if mode.is_read_only() {
            String::new()
        } else {
            format!(
                r#"<td>
  <details>
    <summary class="small" style="cursor:pointer;color:var(--link)">Edit</summary>
    <form method="post" action="/t/{slug}/conventions/save" class="form-stack" style="margin-top:6px;min-width:250px">
      <input type="hidden" name="csrf" value="{csrf}" />
      <input type="hidden" name="scope" value="shared" />
      <input type="hidden" name="key" value="{k_esc}" />
      <input type="text" name="symbol" value="{sym_v}" placeholder="Symbol (e.g. $G$)" required />
      <textarea name="definition" rows="2" required>{def_v}</textarea>
      <input type="text" name="source_notation" value="{src_v}" placeholder="Source paper notation (optional)" />
      <input type="text" name="katex_macro" value="{mac_v}" placeholder="KaTeX macro e.g. \cO=\mathcal{{O}}" />
      <button type="submit" class="primary">Save shared</button>
    </form>
  </details>
</td>"#,
                sym_v = escape_html(&cv.symbol),
                def_v = escape_html(&cv.definition),
                src_v = escape_html(cv.source_notation.as_deref().unwrap_or("")),
                mac_v = escape_html(&macro_val),
            )
        };
        let used_html = if used.is_empty() {
            "unused".into()
        } else {
            used.iter()
                .map(|(ot, u)| {
                    let lbl = if ot == &td.slug {
                        u.clone()
                    } else {
                        format!("{ot}/{u}")
                    };
                    format!(
                        r#"<a href="/t/{ot}/c/{u}"><code>{lbl}</code></a>"#,
                        ot = escape_html(ot),
                        u = escape_html(u),
                        lbl = escape_html(&lbl)
                    )
                })
                .collect::<Vec<_>>()
                .join(", ")
        };
        shared_rows.push_str(&format!(
            r#"<tr id="shared-conv-{k_esc}">
  <td><code>{k_esc}</code>{shadow_tag}</td>
  <td>{sym}</td>
  <td>{def}{src_note_html}</td>
  <td>{macro_col}</td>
  <td class="muted">{used_html}</td>
  {action_col}
</tr>"#,
            sym = render_markdown_with_math(&cv.symbol),
            def = render_markdown_in_workspace(&cv.definition, ws, &td.slug),
        ));
    }
    if shared_rows.is_empty() {
        shared_rows.push_str(&format!(
            r#"<tr><td colspan="{conv_colspan}" class="muted" style="text-align:center;padding:14px">No workspace-wide shared conventions in <code>conventions.toml</code> yet.</td></tr>"#
        ));
    }
    let add_shared_pop = if mode.is_read_only() {
        String::new()
    } else {
        format!(
            r#"<details class="pop-wrap">
  <summary class="btn">+ Add shared convention</summary>
  <div class="pop-menu pop-right" style="min-width:340px">
    <form method="post" action="/t/{slug}/conventions/save" class="form-stack">
      <input type="hidden" name="csrf" value="{csrf}" />
      <input type="hidden" name="scope" value="shared" />
      <input type="text" name="key" placeholder="Key slug (e.g. g_grp)" required />
      <input type="text" name="symbol" placeholder="Symbol (e.g. $G$)" required />
      <textarea name="definition" rows="2" placeholder="Definition shared across all threads (KaTeX supported)" required></textarea>
      <input type="text" name="source_notation" placeholder="Source notation (optional)" />
      <input type="text" name="katex_macro" placeholder="KaTeX macro (optional, e.g. \cO=\mathcal{{O}})" />
      <button type="submit" class="primary">Save shared convention</button>
    </form>
  </div>
</details>"#
        )
    };

    // 2. Thread-local conventions (`threads/<slug>/conventions.toml`)
    let mut conv_rows = String::new();
    for (key, cv) in &td.conventions.symbols {
        let k_esc = escape_html(key);
        let overrides_tag = if ws.conventions.symbols.contains_key(key) {
            r#" <span class="scope-pill">overrides shared</span>"#
        } else {
            ""
        };
        let used: Vec<&str> = td
            .claims
            .iter()
            .filter(|(_, c)| c.frontmatter.conventions.iter().any(|x| x == key))
            .map(|(id, _)| id.as_str())
            .collect();
        let macro_col = cv.katex_macro.as_ref().map_or_else(
            || r#"<span class="muted">None</span>"#.into(),
            |(k, v)| format!("<code>{} &rarr; {}</code>", escape_html(k), escape_html(v)),
        );
        let macro_val = cv
            .katex_macro
            .as_ref()
            .map(|(k, v)| format!("{k}={v}"))
            .unwrap_or_default();
        let src_note_html = cv
            .source_notation
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|s| {
                format!(
                    r#"<div class="small muted" style="margin-top:4px">Source notation: {}</div>"#,
                    render_markdown_in_workspace(s.trim(), ws, &td.slug)
                )
            })
            .unwrap_or_default();
        let action_col = if mode.is_read_only() {
            String::new()
        } else {
            format!(
                r#"<td>
  <details>
    <summary class="small" style="cursor:pointer;color:var(--link)">Edit</summary>
    <form method="post" action="/t/{slug}/conventions/save" class="form-stack" style="margin-top:6px;min-width:250px">
      <input type="hidden" name="csrf" value="{csrf}" />
      <input type="hidden" name="key" value="{k_esc}" />
      <input type="text" name="symbol" value="{sym_v}" placeholder="Symbol (e.g. $L$)" required />
      <textarea name="definition" rows="2" required>{def_v}</textarea>
      <input type="text" name="source_notation" value="{src_v}" placeholder="Source paper notation (optional)" />
      <input type="text" name="katex_macro" value="{mac_v}" placeholder="KaTeX macro e.g. \cO=\mathcal{{O}}" />
      <button type="submit" class="primary">Save</button>
    </form>
  </details>
</td>"#,
                sym_v = escape_html(&cv.symbol),
                def_v = escape_html(&cv.definition),
                src_v = escape_html(cv.source_notation.as_deref().unwrap_or("")),
                mac_v = escape_html(&macro_val),
            )
        };
        conv_rows.push_str(&format!(
            r#"<tr id="conv-{k_esc}">
  <td><code>{k_esc}</code>{overrides_tag}</td>
  <td>{sym}</td>
  <td>{def}{src_note_html}</td>
  <td>{macro_col}</td>
  <td class="muted">{used}</td>
  {action_col}
</tr>"#,
            sym = render_markdown_with_math(&cv.symbol),
            def = render_markdown_in_workspace(&cv.definition, ws, &td.slug),
            used = if used.is_empty() {
                "unused".into()
            } else {
                used.iter()
                    .map(|u| {
                        format!(
                            r#"<a href="/t/{slug}/c/{u}"><code>{u}</code></a>"#,
                            u = escape_html(u)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        ));
    }
    if conv_rows.is_empty() {
        conv_rows.push_str(&format!(
            r#"<tr><td colspan="{conv_colspan}" class="muted" style="text-align:center;padding:18px">No thread-local conventions defined in <code>threads/{slug}/conventions.toml</code> yet.</td></tr>"#
        ));
    }
    let add_conv_pop = if mode.is_read_only() {
        String::new()
    } else {
        format!(
            r#"<details class="pop-wrap">
  <summary class="btn">+ Add thread convention</summary>
  <div class="pop-menu pop-right" style="min-width:340px">
    <form method="post" action="/t/{slug}/conventions/save" class="form-stack">
      <input type="hidden" name="csrf" value="{csrf}" />
      <input type="text" name="key" placeholder="Key slug (e.g. split_field)" required />
      <input type="text" name="symbol" placeholder="Symbol (e.g. $L$)" required />
      <textarea name="definition" rows="2" placeholder="Definition (KaTeX supported)" required></textarea>
      <input type="text" name="source_notation" placeholder="Source notation (optional, e.g. D in kott5 §8)" />
      <input type="text" name="katex_macro" placeholder="KaTeX macro (optional, e.g. \cO=\mathcal{{O}})" />
      <button type="submit" class="primary">Save convention</button>
    </form>
  </div>
</details>"#
        )
    };

    let mut src_rows = String::new();
    for (sid, s) in &td.sources.sources {
        let bcls = if s.provenance.is_tainted() {
            "warning"
        } else {
            "muted"
        };
        let action_col = if let Some(ref p) = s.path {
            if p.ends_with(".pdf") {
                format!(
                    r#"<div>{}</div><a href="/t/{slug}/pdf/{p}" target="_blank">Open PDF in browser</a>"#,
                    escape_html(&s.ref_note),
                    p = escape_html(p)
                )
            } else {
                format!(
                    "{} (<code>{}</code>)",
                    escape_html(&s.ref_note),
                    escape_html(p)
                )
            }
        } else {
            escape_html(&s.ref_note)
        };
        src_rows.push_str(&format!(
            r#"<tr>
  <td><code>{sid}</code></td>
  <td>{cit}</td>
  <td><span class="badge {bcls}">{prov}</span></td>
  <td>{act}</td>
</tr>"#,
            sid = escape_html(sid),
            cit = escape_html(&s.citation),
            prov = s.provenance.label(),
            act = action_col,
        ));
    }
    if src_rows.is_empty() {
        src_rows.push_str(
            r#"<tr><td colspan="4" class="muted" style="text-align:center;padding:18px">No load-bearing sources registered in <code>sources.toml</code> yet.</td></tr>"#,
        );
    }

    let body_inner = format!(
        r#"<div class="wide-page"><div class="wide-inner">
  {flash_html}
  <div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:10px;gap:12px;flex-wrap:wrap">
    <div>
      <h1 style="font-size:17px;margin:0">Shared workspace conventions</h1>
      <div class="small muted" style="margin-top:2px"><code>conventions.toml</code> &middot; inherited by all threads (thread conventions override on key collision)</div>
    </div>
    {add_shared_pop}
  </div>
  <div class="table-wrap" style="margin-bottom:28px">
    <table>
      <thead><tr><th>Key</th><th>Symbol</th><th>Definition</th><th>KaTeX macro</th><th>Used by</th>{conv_action_th}</tr></thead>
      <tbody>{shared_rows}</tbody>
    </table>
  </div>

  <div style="display:flex;justify-content:space-between;align-items:center;margin-bottom:10px;gap:12px;flex-wrap:wrap">
    <div>
      <h1 style="font-size:17px;margin:0">Thread conventions</h1>
      <div class="small muted" style="margin-top:2px"><code>threads/{slug}/conventions.toml</code></div>
    </div>
    {add_conv_pop}
  </div>
  <div class="table-wrap" style="margin-bottom:28px">
    <table>
      <thead><tr><th>Key</th><th>Symbol</th><th>Definition</th><th>KaTeX macro</th><th>Used by</th>{conv_action_th}</tr></thead>
      <tbody>{conv_rows}</tbody>
    </table>
  </div>

  <div style="display:flex;justify-content:space-between;align-items:baseline;margin-bottom:10px">
    <h1 style="font-size:17px;margin:0">Load-bearing sources</h1>
    <span class="small muted"><code>threads/{slug}/sources.toml</code></span>
  </div>
  <div class="table-wrap">
    <table>
      <thead><tr><th>Source ID</th><th>Citation</th><th>Provenance</th><th>Reference / PDF</th></tr></thead>
      <tbody>{src_rows}</tbody>
    </table>
  </div>
</div></div>"#
    );

    page_shell(
        ws,
        td,
        "ledger",
        &format!("{} — Conventions & sources", td.slug),
        mode,
        csrf_token,
        &body_inner,
    )
}
