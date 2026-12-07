use crate::drivers::{DriverConfig, DriversFile};
use crate::markdown::{escape_html, render_markdown_with_math};
use crate::merkle::{ThreadEvaluation, is_check_receipt_current, sha256_bytes};
use crate::model::*;
use crate::workspace::{ThreadData, Workspace};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessMode {
    LocalEdit,
    ReadOnly,
}

impl AccessMode {
    pub fn is_read_only(self) -> bool {
        matches!(self, AccessMode::ReadOnly)
    }
}

pub fn badge_class(tone: BadgeTone) -> &'static str {
    match tone {
        BadgeTone::Success => "success",
        BadgeTone::Primary => "primary",
        BadgeTone::Warning => "warning",
        BadgeTone::Error => "error",
        BadgeTone::Muted => "muted",
    }
}

fn katex_macros_json(td: &ThreadData) -> String {
    let mut map: BTreeMap<String, String> = BTreeMap::new();
    for cv in td.conventions.symbols.values() {
        if let Some((ref k, ref v)) = cv.katex_macro {
            map.insert(k.clone(), v.clone());
        }
    }
    serde_json::to_string(&map)
        .unwrap_or_else(|_| "{}".into())
        .replace("</", "<\\/")
}

pub fn page_shell(
    ws: &Workspace,
    active_thread: &ThreadData,
    active_tab: &str,
    title: &str,
    mode: AccessMode,
    csrf_token: &str,
    body_inner: &str,
) -> String {
    let thread_opts: String = ws
        .threads
        .iter()
        .map(|(slug, td)| {
            let sel = if slug == &active_thread.slug {
                " selected"
            } else {
                ""
            };
            format!(
                r#"<option value="{s}"{sel}>{s} ({m})</option>"#,
                s = escape_html(slug),
                m = td.config.mode
            )
        })
        .collect();

    let slug_esc = escape_html(&active_thread.slug);
    let cook_nav = if mode.is_read_only() {
        String::new()
    } else {
        format!(
            r#"<a href="/t/{slug_esc}/runs" class="{cls}">Cook</a>"#,
            cls = if active_tab == "runs" { "active" } else { "" }
        )
    };

    let ro_strip = if mode.is_read_only() {
        r#"<div class="ro-strip">Read-only mode active. Mutating routes and cook controls are disabled at the server router.</div>"#
    } else {
        ""
    };

    let hx_headers = if mode.is_read_only() {
        String::new()
    } else {
        format!(
            r#" hx-headers='{{"X-Autocrank-Csrf":"{}"}}'"#,
            escape_html(csrf_token)
        )
    };

    let macros_json = katex_macros_json(active_thread);

    format!(
        r#"<!DOCTYPE html>
<html lang="en">
<head>
  <meta charset="UTF-8" />
  <meta name="viewport" content="width=device-width, initial-scale=1.0" />
  <title>{title} — autocrank</title>
  <link rel="stylesheet" href="/assets/katex.min.css" />
  <link rel="stylesheet" href="/assets/app.css" />
  <script src="/assets/htmx.min.js" defer></script>
  <script src="/assets/katex.min.js" defer></script>
  <script src="/assets/auto-render.min.js" defer></script>
  <script>
    window.AUTOCRANK_MACROS = {macros_json};
    function renderAutocrankMath(root) {{
      if (typeof window.renderMathInElement !== "function") return;
      try {{
        window.renderMathInElement(root || document.body, {{
          delimiters: [
            {{ left: "$$", right: "$$", display: true }},
            {{ left: "\\[", right: "\\]", display: true }},
            {{ left: "$", right: "$", display: false }},
            {{ left: "\\(", right: "\\)", display: false }}
          ],
          macros: window.AUTOCRANK_MACROS || {{}},
          throwOnError: false
        }});
      }} catch (_) {{}}
    }}
    function setViewMode(mode) {{
      var el = document.getElementById("split-ws");
      if (!el) return;
      el.setAttribute("data-view-mode", mode);
      document.querySelectorAll("[data-mode-btn]").forEach(function (b) {{
        b.classList.toggle("active", b.getAttribute("data-mode-btn") === mode);
      }});
      try {{ localStorage.setItem("autocrank_view_mode", mode); }} catch (_) {{}}
    }}
    document.addEventListener("DOMContentLoaded", function () {{
      renderAutocrankMath(document.body);
      var ws = document.getElementById("split-ws");
      if (ws && !ws.hasAttribute("data-readonly")) {{
        try {{
          var saved = localStorage.getItem("autocrank_view_mode");
          if (saved === "split" || saved === "preview" || saved === "edit") setViewMode(saved);
        }} catch (_) {{}}
      }}
    }});
    document.addEventListener("htmx:afterSwap", function (e) {{ renderAutocrankMath(e.detail && e.detail.target); }});
  </script>
</head>
<body{hx_headers}>
  <div class="app-frame">
    <header class="topbar">
      <div class="topbar-left">
        <a href="/t/{slug_esc}" class="brand">autocrank</a>
        <span class="vsep"></span>
        <select aria-label="Select thread" onchange="window.location='/t/' + encodeURIComponent(this.value)">
          {thread_opts}
        </select>
        <nav class="nav" aria-label="Main navigation">
          <a href="/t/{slug_esc}" class="{wb_cls}">Workbench</a>
          <a href="/t/{slug_esc}/ledger" class="{led_cls}">Conventions &amp; sources</a>
          {cook_nav}
        </nav>
      </div>
      <div class="topbar-right small muted tabular">
        <span>{tmode}</span>
        <span>&middot;</span>
        <span>{mode_label}</span>
      </div>
    </header>
    {ro_strip}
    {body_inner}
  </div>
</body>
</html>"#,
        title = escape_html(title),
        macros_json = macros_json,
        hx_headers = hx_headers,
        slug_esc = slug_esc,
        thread_opts = thread_opts,
        wb_cls = if active_tab == "workbench" { "active" } else { "" },
        led_cls = if active_tab == "ledger" { "active" } else { "" },
        cook_nav = cook_nav,
        tmode = active_thread.config.mode,
        mode_label = if mode.is_read_only() {
            "read-only"
        } else {
            "local"
        },
        ro_strip = ro_strip,
        body_inner = body_inner,
    )
}

/// Shared left rail: filterable claims list + notes/scratch list, always visible in 16:9 Workbench.
fn render_left_rail(
    td: &ThreadData,
    eval: &ThreadEvaluation,
    active_claim: Option<&str>,
    active_note: Option<&str>,
    filter: &str,
    show_inactive: bool,
    mode: AccessMode,
    csrf_token: &str,
) -> String {
    let slug = escape_html(&td.slug);
    let inact_q = if show_inactive { "&inactive=1" } else { "" };

    let mut claim_items = String::new();
    for (id, doc) in &td.claims {
        if !show_inactive && doc.frontmatter.lifecycle != Lifecycle::Active {
            continue;
        }
        let st = &eval.states[id];
        let keep = match filter {
            "attention" => matches!(
                st.state,
                EpistemicState::Untested
                    | EpistemicState::NeedsReferee
                    | EpistemicState::RefereeGap
                    | EpistemicState::Stale
                    | EpistemicState::Falsified
            ),
            "verified" => st.is_clean_green,
            "stale" => st.state == EpistemicState::Stale || !st.taints.is_empty(),
            _ => true,
        };
        if !keep {
            continue;
        }
        let is_act = active_claim == Some(id.as_str());
        let act_cls = if is_act { " active" } else { "" };
        claim_items.push_str(&format!(
            r#"<a href="/t/{slug}/c/{cid}?filter={f}{inact_q}" class="rail-item{act_cls}">
  <div class="rail-item-title">{title}</div>
  <div class="rail-item-meta">
    <span class="badge {bcls}">{label}</span>
    <span class="muted tabular"><code>{hash}</code></span>
  </div>
</a>"#,
            cid = escape_html(id),
            f = escape_html(filter),
            title = escape_html(&doc.frontmatter.title),
            bcls = badge_class(st.tone),
            label = escape_html(&st.label),
            hash = escape_html(&st.short_hash),
        ));
    }
    if claim_items.is_empty() {
        claim_items.push_str(r#"<div class="small muted" style="padding:6px 4px">No matching claims.</div>"#);
    }

    let new_claim_form = if mode.is_read_only() {
        String::new()
    } else {
        format!(
            r#"<form method="post" action="/t/{slug}/claims/new" class="quick-add">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="text" name="title" placeholder="New claim title..." required />
  <button type="submit">+</button>
</form>"#,
            csrf = escape_html(csrf_token)
        )
    };

    let mut note_items = String::new();
    for n in &td.notes {
        let is_act = active_note == Some(n.slug.as_str());
        let act_cls = if is_act { " active" } else { "" };
        note_items.push_str(&format!(
            r#"<a href="/t/{slug}/notes?file={f}" class="rail-item{act_cls}">
  <div class="rail-item-title">{f}</div>
</a>"#,
            f = escape_html(&n.slug),
        ));
    }
    if note_items.is_empty() {
        note_items.push_str(r#"<div class="small muted" style="padding:4px">No notes yet.</div>"#);
    }

    let new_note_form = if mode.is_read_only() {
        String::new()
    } else {
        format!(
            r#"<form method="post" action="/t/{slug}/notes/new" class="quick-add">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="text" name="name" placeholder="New note (.md or .tex)..." required />
  <button type="submit">+</button>
</form>"#,
            csrf = escape_html(csrf_token)
        )
    };

    let toggle_inact = if show_inactive { "" } else { "&inactive=1" };
    let inact_txt = if show_inactive { "Hide archived" } else { "Show archived" };

    format!(
        r#"<aside class="left-rail">
  <div class="rail-section">
    <div class="rail-head">
      <span>Claims</span>
      <a class="small muted" href="/t/{slug}?filter={f_cur}{toggle_inact}">{inact_txt}</a>
    </div>
    <div class="rail-filters">
      <a href="/t/{slug}?filter=all{inact_q}" class="{f_all}">All</a>
      <a href="/t/{slug}?filter=attention{inact_q}" class="{f_att}">Todo</a>
      <a href="/t/{slug}?filter=verified{inact_q}" class="{f_ver}">Clean</a>
      <a href="/t/{slug}?filter=stale{inact_q}" class="{f_st}">Taint</a>
    </div>
    <div class="rail-list">{claim_items}</div>
    {new_claim_form}
  </div>
  <div class="rail-section" style="border-bottom:0">
    <div class="rail-head"><span>Notes &amp; scratch</span></div>
    <div class="rail-list">{note_items}</div>
    {new_note_form}
  </div>
</aside>"#,
        f_cur = escape_html(filter),
        f_all = if filter == "all" { "active" } else { "" },
        f_att = if filter == "attention" { "active" } else { "" },
        f_ver = if filter == "verified" { "active" } else { "" },
        f_st = if filter == "stale" { "active" } else { "" },
    )
}

/// Full 16:9 three-column claim workbench (no prompt copying; direct actions in right rail).
#[allow(clippy::too_many_arguments)]
pub fn render_claim_workbench(
    ws: &Workspace,
    td: &ThreadData,
    eval: &ThreadEvaluation,
    drivers: &DriversFile,
    claim_id: Option<&str>,
    filter: &str,
    show_inactive: bool,
    flash: Option<&str>,
    active_job_id: Option<&str>,
    mode: AccessMode,
    csrf_token: &str,
) -> String {
    let left_rail = render_left_rail(
        td,
        eval,
        claim_id,
        None,
        filter,
        show_inactive,
        mode,
        csrf_token,
    );

    let Some(cid_raw) = claim_id.filter(|id| td.claims.contains_key(*id)) else {
        let slug = escape_html(&td.slug);
        let empty_center = format!(
            r#"<section class="center-pane" style="padding:36px 28px">
  <div class="prose" style="margin:0 auto">
    <h1 style="margin:0 0 8px">{title}</h1>
    <p class="muted">{q}</p>
    <p>No active claims in this thread yet. Add a claim from the left rail or run <code>autocrank new-claim {slug} "Your claim title"</code>.</p>
  </div>
</section>
<aside class="right-rail">
  <div class="rail-block">
    <h2>Thread info</h2>
    <div class="small muted">Mode: <code>{m}</code></div>
    <div class="small muted" style="margin-top:4px">Tools: {tools}</div>
  </div>
</aside>"#,
            title = escape_html(&td.config.title),
            q = escape_html(&td.config.question),
            m = td.config.mode,
            tools = if td.config.tools.is_empty() {
                "none".into()
            } else {
                escape_html(&td.config.tools.join(", "))
            },
        );
        let body_inner = format!(r#"<div class="shell-3col">{left_rail}{empty_center}</div>"#);
        return page_shell(ws, td, "workbench", &td.slug, mode, csrf_token, &body_inner);
    };

    let doc = &td.claims[cid_raw];
    let st = &eval.states[cid_raw];
    let ev = td.evidence.get(cid_raw);
    let slug = escape_html(&td.slug);
    let cid = escape_html(cid_raw);
    let raw_sha = sha256_bytes(doc.raw_text.as_bytes());
    let rendered_body = render_markdown_with_math(&doc.body);

    let mut diags_html = String::new();
    if !eval.diagnostics.is_empty() {
        diags_html.push_str(r#"<div class="alert warning"><strong>Workspace diagnostics:</strong> "#);
        diags_html.push_str(&escape_html(&eval.diagnostics.join(" | ")));
        diags_html.push_str("</div>");
    }

    let flash_html = flash
        .map(|m| format!(r#"<div class="alert success">{}</div>"#, escape_html(m)))
        .unwrap_or_default();

    let job_stream_html = if let Some(jid) = active_job_id {
        let jid_esc = escape_html(jid);
        format!(
            r#"<div style="border-bottom:1px solid var(--border);background:var(--surface)">
  <div class="col-bar">
    <span>Live job stream (<code>{jid_esc}</code>)</span>
    <span id="job-live-status">Running...</span>
  </div>
  <pre id="job-live-log" class="log-out" style="min-height:80px;max-height:220px"></pre>
</div>
<script>
  (function () {{
    var pre = document.getElementById("job-live-log");
    var st = document.getElementById("job-live-status");
    var es = new EventSource("/api/jobs/{jid_esc}/stream");
    es.onmessage = function (e) {{
      pre.textContent += e.data + "\n";
      pre.scrollTop = pre.scrollHeight;
      if (e.data.indexOf("[done]") === 0) {{
        st.textContent = "Finished — refreshing...";
        es.close();
        setTimeout(function () {{ window.location = "/t/{slug}/c/{cid}"; }}, 500);
      }} else if (e.data.indexOf("[error]") === 0) {{
        st.textContent = "Failed";
        es.close();
      }}
    }};
    es.onerror = function () {{ es.close(); }};
  }})();
</script>"#
        )
    } else {
        String::new()
    };

    // Opt-in PDF drawer (for explicit pdf_file or proof_file .tex/.typ)
    let pdf_rel: Option<String> = doc.frontmatter.pdf_file.clone().or_else(|| {
        doc.frontmatter.proof_file.as_ref().map(|pf| {
            std::path::Path::new(pf)
                .with_extension("pdf")
                .to_string_lossy()
                .to_string()
        })
    });
    let tex_source: Option<String> = doc
        .frontmatter
        .proof_file
        .clone()
        .filter(|pf| pf.ends_with(".tex") || pf.ends_with(".typ"));

    let pdf_drawer = if let Some(ref prel) = pdf_rel {
        let prel_esc = escape_html(prel);
        let compile_btn = if !mode.is_read_only() {
            if let Some(ref ts) = tex_source {
                format!(
                    r##"<button type="button" hx-post="/t/{slug}/compile-pdf" hx-vals='{{"source":"{ts}"}}' hx-target="#pdf-compile-msg">Compile TeX / Typst</button>"##,
                    ts = escape_html(ts)
                )
            } else {
                String::new()
            }
        } else {
            String::new()
        };
        format!(
            r#"<details class="pdf-drawer">
  <summary class="col-bar" style="cursor:pointer">
    <span>PDF preview: <code>{prel_esc}</code></span>
    <span>Expand in browser</span>
  </summary>
  <div style="padding:8px 16px;display:flex;gap:8px;align-items:center;border-bottom:1px solid var(--border)">
    {compile_btn}
    <a class="btn" href="/t/{slug}/pdf/{prel_esc}" target="_blank">Open raw PDF</a>
    <span id="pdf-compile-msg" class="small muted"></span>
  </div>
  <iframe class="pdf-frame" src="/t/{slug}/pdf/{prel_esc}" title="PDF preview"></iframe>
</details>"#
        )
    } else {
        String::new()
    };

    let taint_badge = if st.taints.is_empty() {
        String::new()
    } else {
        format!(
            r#"<span class="badge warning">Tainted: {}</span>"#,
            st.taints.len()
        )
    };

    let view_toggle = if mode.is_read_only() {
        String::new()
    } else {
        r#"<div class="seg" aria-label="Editor layout">
  <button type="button" data-mode-btn="split" class="active" onclick="setViewMode('split')">Split</button>
  <button type="button" data-mode-btn="preview" onclick="setViewMode('preview')">Preview</button>
  <button type="button" data-mode-btn="edit" onclick="setViewMode('edit')">Edit</button>
</div>"#
            .to_string()
    };

    let split_area = if mode.is_read_only() {
        format!(
            r#"<div id="split-ws" class="split-workspace" data-view-mode="preview" data-readonly="1">
  <div class="ws-preview-col"><div class="prose">{rendered_body}</div></div>
</div>"#
        )
    } else {
        format!(
            r##"<form method="post" action="/t/{slug}/c/{cid}/save" id="split-ws" class="split-workspace" data-view-mode="split">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="hidden" name="expected_sha256" value="{raw_sha}" />
  <div class="ws-editor-col">
    <div class="col-bar">
      <span><code>claims/{cid}.md</code> (frontmatter + Markdown/math)</span>
      <button type="submit" class="primary">Save</button>
    </div>
    <textarea name="raw_text" class="code-ed" spellcheck="false"
      hx-post="/t/{slug}/api/preview"
      hx-trigger="keyup changed delay:250ms"
      hx-target="#live-preview-wrap"
      hx-swap="innerHTML">{raw_esc}</textarea>
  </div>
  <div class="ws-preview-col">
    <div id="live-preview-wrap">
      <div class="prose">{rendered_body}</div>
    </div>
  </div>
</form>"##,
            csrf = escape_html(csrf_token),
            raw_sha = raw_sha,
            raw_esc = escape_html(&doc.raw_text),
            rendered_body = rendered_body,
        )
    };

    let center_pane = format!(
        r#"<section class="center-pane">
  <div class="center-head">
    <div style="min-width:0">
      <div style="display:flex;flex-wrap:wrap;align-items:center;gap:8px;margin-bottom:2px">
        <span class="badge {bcls}">{label}</span>
        {taint_badge}
        <span class="small muted tabular"><code>{short_hash}</code> &middot; {lc}{pf_meta}</span>
      </div>
      <h1>{title}</h1>
    </div>
    {view_toggle}
  </div>
  {diags_html}
  {flash_html}
  {job_stream_html}
  {pdf_drawer}
  <div class="center-body">{split_area}</div>
</section>"#,
        bcls = badge_class(st.tone),
        label = escape_html(&st.label),
        short_hash = escape_html(&st.short_hash),
        lc = doc.frontmatter.lifecycle,
        pf_meta = doc
            .frontmatter
            .proof_file
            .as_ref()
            .map(|p| format!(" &middot; <code>{}</code>", escape_html(p)))
            .unwrap_or_default(),
        title = escape_html(&doc.frontmatter.title),
    );

    // ---------- Right Rail: Direct Actions, Checks, Referee/Sign-off, 1-hop Deps ----------
    let mut actions_block = String::new();
    if !mode.is_read_only() {
        let mut ref_opts = String::new();
        let default_ref = ws.config.default_referee_driver.as_deref().unwrap_or("");
        for (name, cfg) in &drivers.drivers {
            let sel = if name == default_ref { " selected" } else { "" };
            let kind_lbl = match cfg {
                DriverConfig::Cli { .. } => "CLI",
                DriverConfig::OpenAiCompat { .. } => "API/local",
                DriverConfig::Anthropic { .. } => "API",
            };
            ref_opts.push_str(&format!(
                r#"<option value="{n}"{sel}>{n} ({kind_lbl})</option>"#,
                n = escape_html(name)
            ));
        }

        actions_block.push_str(&format!(
            r#"<div class="rail-block">
  <h2>Actions</h2>
  <form method="post" action="/t/{slug}/c/{cid}/run-referee" style="display:flex;gap:6px;margin-bottom:8px">
    <input type="hidden" name="csrf" value="{csrf}" />
    <select name="driver" aria-label="Referee driver" style="flex:1;min-width:0">{ref_opts}</select>
    <button type="submit" class="primary">Run referee</button>
  </form>
  <div class="small muted">Or ask your agent directly in this repo (it reads <code>AGENTS.md</code>).</div>
</div>"#,
            csrf = escape_html(csrf_token)
        ));
    }

    // Bound Checks block
    let mut checks_html = String::new();
    for ch in &doc.frontmatter.checks {
        let rec = ev.and_then(|e| e.checks.get(&ch.id));
        let kind_label = match ch.kind {
            CheckKind::Falsification => "Falsification",
            CheckKind::Sanity => "Sanity (non-proving)",
            CheckKind::FormalProof => "Formal (Lean 4)",
        };
        let status_html = match rec {
            None => r#"<span class="badge muted">Unrun</span>"#.to_string(),
            Some(r) if !is_check_receipt_current(td, ch, r, &st.merkle_hash) => {
                format!(
                    r#"<span class="badge warning">Stale ({})</span>"#,
                    if r.passed { "pass" } else { "fail" }
                )
            }
            Some(r) if r.passed => r#"<span class="badge success">PASS</span>"#.to_string(),
            Some(_) => r#"<span class="badge error">FAIL</span>"#.to_string(),
        };
        let run_btn = if mode.is_read_only() {
            String::new()
        } else {
            format!(
                r#"<form method="post" action="/t/{slug}/c/{cid}/run-check" style="display:inline">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="hidden" name="check_id" value="{chid}" />
  <button type="submit">Run</button>
</form>"#,
                csrf = escape_html(csrf_token),
                chid = escape_html(&ch.id)
            )
        };
        let lean_block = rec
            .and_then(|r| {
                if r.lean_axioms.is_none() && r.lean_signature.is_none() {
                    return None;
                }
                let mut s = String::new();
                if let Some(ref ax) = r.lean_axioms {
                    s.push_str(&format!(
                        r#"<div class="small muted" style="margin-top:4px">Axioms: <code>{}</code></div>"#,
                        escape_html(&ax.join(", "))
                    ));
                }
                if let Some(ref sig) = r.lean_signature {
                    s.push_str(&format!(
                        r#"<pre class="log-out" style="margin-top:4px;border:1px solid var(--border);border-radius:4px;font-size:11px">{}</pre>"#,
                        escape_html(sig)
                    ));
                }
                Some(s)
            })
            .unwrap_or_default();
        let tail_block = rec
            .filter(|r| !r.stdout_tail.trim().is_empty() || !r.stderr_tail.trim().is_empty())
            .map(|r| {
                let txt = if r.stderr_tail.trim().is_empty() {
                    r.stdout_tail.trim().to_string()
                } else {
                    format!(
                        "{}\n--- stderr ---\n{}",
                        r.stdout_tail.trim(),
                        r.stderr_tail.trim()
                    )
                };
                format!(
                    r#"<details style="margin-top:4px"><summary class="small muted" style="cursor:pointer">Output (exit {}, {}ms)</summary><pre class="log-out" style="margin-top:4px;border:1px solid var(--border);border-radius:4px;font-size:11px;max-height:180px">{}</pre></details>"#,
                    r.exit_code,
                    r.duration_ms,
                    escape_html(&txt)
                )
            })
            .unwrap_or_default();

        checks_html.push_str(&format!(
            r#"<div class="check-row">
  <div style="display:flex;justify-content:space-between;align-items:center;gap:6px">
    <strong>{kind_label}</strong>
    <div style="display:flex;gap:6px;align-items:center">{status_html}{run_btn}</div>
  </div>
  <div class="muted" style="margin-top:2px;word-break:break-all"><code>{path}</code>{target}</div>
  {lean_block}
  {tail_block}
</div>"#,
            path = escape_html(&ch.path),
            target = ch
                .target
                .as_ref()
                .map(|t| format!(" :: <code>{}</code>", escape_html(t)))
                .unwrap_or_default(),
        ));
    }
    if checks_html.is_empty() {
        checks_html.push_str(r#"<div class="small muted">No checks bound in frontmatter.</div>"#);
    }

    // Referee & Sign-off block
    let mut ref_html = String::new();
    if let Some(r) = ev.and_then(|e| e.referee.as_ref()) {
        if st.referee_stale {
            ref_html.push_str(&format!(
                r#"<div class="alert inline warning">Outdated: bound to <code>{}</code>, current hash is <code>{}</code>.</div>"#,
                escape_html(&r.claim_hash[..7.min(r.claim_hash.len())]),
                escape_html(&st.short_hash)
            ));
        }
        ref_html.push_str(&format!(
            r#"<div style="display:flex;justify-content:space-between;gap:8px;margin-bottom:4px;font-size:12px">
  <strong>Verdict: {}</strong>
  <span class="muted">{}</span>
</div>
<div class="small" style="white-space:pre-wrap;margin-bottom:8px">{}</div>"#,
            r.verdict,
            escape_html(&r.reviewer),
            escape_html(&r.notes)
        ));
    } else {
        ref_html.push_str(r#"<div class="small muted" style="margin-bottom:8px">No referee record yet.</div>"#);
    }

    if let Some(hs) = ev.and_then(|e| e.human_signoff.as_ref()) {
        let hs_label = if st.human_current {
            format!("Signed on <code>{}</code>", escape_html(&st.short_hash))
        } else {
            "Invalidated by edit".to_string()
        };
        ref_html.push_str(&format!(
            r#"<div class="small muted" style="padding-top:6px;border-top:1px solid var(--border)">Human sign-off: {hs_label}{}</div>"#,
            if hs.note.is_empty() {
                String::new()
            } else {
                format!(" ({})", escape_html(&hs.note))
            }
        ));
    }

    if !mode.is_read_only() {
        let mut override_warns = Vec::new();
        if !st.referee_current {
            override_warns.push("no current referee pass");
        }
        if st.has_failed_check {
            override_warns.push("a bound check failed");
        }
        if !st.taints.is_empty() {
            override_warns.push("upstream/source taint present");
        }
        let warn_box = if override_warns.is_empty() {
            String::new()
        } else {
            format!(
                r#"<div class="alert inline warning">Override: {}. Badge stays tainted until cleared.</div>"#,
                override_warns.join(", ")
            )
        };
        ref_html.push_str(&format!(
            r#"<details style="margin-top:8px;padding-top:8px;border-top:1px solid var(--border)">
  <summary class="small" style="cursor:pointer;font-weight:600">Verify (human sign-off)</summary>
  {warn_box}
  <form method="post" action="/t/{slug}/c/{cid}/verify" class="form-stack" style="margin-top:6px">
    <input type="hidden" name="csrf" value="{csrf}" />
    <input type="text" name="note" placeholder="{ph}" {req_attr} />
    <button type="submit" class="primary">Stamp sign-off ({h})</button>
  </form>
</details>
<details style="margin-top:8px;padding-top:8px;border-top:1px solid var(--border)">
  <summary class="small muted" style="cursor:pointer">Record manual referee verdict</summary>
  <form method="post" action="/t/{slug}/c/{cid}/referee" class="form-stack" style="margin-top:6px">
    <input type="hidden" name="csrf" value="{csrf}" />
    <select name="verdict">
      <option value="PASS">PASS</option>
      <option value="GAP">GAP</option>
      <option value="FAIL">FAIL</option>
      <option value="AUTO">Auto-parse pasted verdict</option>
    </select>
    <input type="text" name="reviewer" value="human" required />
    <textarea name="notes" rows="3" required placeholder="Findings..."></textarea>
    <button type="submit">Record verdict</button>
  </form>
</details>"#,
            csrf = escape_html(csrf_token),
            h = escape_html(&st.short_hash),
            ph = if override_warns.is_empty() {
                "Optional sign-off note"
            } else {
                "Override reason (required)"
            },
            req_attr = if override_warns.is_empty() { "" } else { "required" },
        ));
    }

    // 1-hop Dependencies block
    let mut deps_html = String::new();
    if !doc.frontmatter.deps.is_empty() {
        deps_html.push_str(r#"<div class="small muted" style="margin-bottom:3px">Upstream claims</div>"#);
        for d in &doc.frontmatter.deps {
            if let Some(dst) = eval.states.get(d) {
                deps_html.push_str(&format!(
                    r#"<div class="small" style="margin-bottom:3px"><a href="/t/{slug}/c/{dep}"><code>{dep}</code></a> <span class="muted">({})</span></div>"#,
                    escape_html(&dst.label),
                    dep = escape_html(d)
                ));
            } else {
                deps_html.push_str(&format!(
                    r#"<div class="small" style="color:var(--error)"><code>{}</code> (missing)</div>"#,
                    escape_html(d)
                ));
            }
        }
    }
    if !doc.frontmatter.sources.is_empty() {
        deps_html.push_str(r#"<div class="small muted" style="margin:8px 0 3px">Cited sources</div>"#);
        for sid in &doc.frontmatter.sources {
            if let Some(src) = td.sources.sources.get(sid) {
                let pcls = if src.provenance.is_tainted() { "warning" } else { "muted" };
                let pdf_link = src
                    .path
                    .as_ref()
                    .filter(|p| p.ends_with(".pdf"))
                    .map(|p| {
                        format!(
                            r#" <a href="/t/{slug}/pdf/{}" target="_blank">PDF</a>"#,
                            escape_html(p)
                        )
                    })
                    .unwrap_or_default();
                deps_html.push_str(&format!(
                    r#"<div class="small" style="display:flex;justify-content:space-between;gap:6px;margin:3px 0"><span><code>{}</code>{pdf_link}</span><span class="badge {pcls}">{}</span></div>"#,
                    escape_html(sid),
                    src.provenance.label()
                ));
            } else {
                deps_html.push_str(&format!(
                    r#"<div class="small" style="color:var(--error)"><code>{}</code> (undefined)</div>"#,
                    escape_html(sid)
                ));
            }
        }
    }
    if !doc.frontmatter.conventions.is_empty() {
        deps_html.push_str(r#"<div class="small muted" style="margin:8px 0 3px">Conventions</div><div class="small">"#);
        for k in &doc.frontmatter.conventions {
            deps_html.push_str(&format!(r#"<code style="margin-right:6px">{}</code>"#, escape_html(k)));
        }
        deps_html.push_str("</div>");
    }
    let downstream: Vec<&String> = td
        .claims
        .iter()
        .filter(|(_, other)| other.frontmatter.deps.iter().any(|x| x == cid_raw))
        .map(|(oid, _)| oid)
        .collect();
    if !downstream.is_empty() {
        deps_html.push_str(r#"<div class="small muted" style="margin:8px 0 3px">Downstream (staled on edit)</div>"#);
        for oid in downstream {
            deps_html.push_str(&format!(
                r#"<div class="small"><a href="/t/{slug}/c/{o}"><code>{o}</code></a></div>"#,
                o = escape_html(oid)
            ));
        }
    }
    if deps_html.is_empty() {
        deps_html.push_str(r#"<div class="small muted">No upstream or downstream links.</div>"#);
    }

    let right_rail = format!(
        r#"<aside class="right-rail">
  {actions_block}
  <div class="rail-block">
    <h2>Bound checks</h2>
    {checks_html}
  </div>
  <div class="rail-block">
    <h2>Referee &amp; sign-off</h2>
    {ref_html}
  </div>
  <div class="rail-block">
    <h2>Dependencies (1-hop)</h2>
    {deps_html}
  </div>
</aside>"#
    );

    let body_inner = format!(r#"<div class="shell-3col">{left_rail}{center_pane}{right_rail}</div>"#);
    page_shell(
        ws,
        td,
        "workbench",
        &format!("{} — {}", doc.frontmatter.title, td.slug),
        mode,
        csrf_token,
        &body_inner,
    )
}

/// Note / Scratch editor inside the exact same 16:9 left-rail shell.
pub fn render_notes_workbench(
    ws: &Workspace,
    td: &ThreadData,
    eval: &ThreadEvaluation,
    selected_file: Option<&str>,
    flash: Option<&str>,
    mode: AccessMode,
    csrf_token: &str,
) -> String {
    let active_note = selected_file
        .and_then(|f| td.notes.iter().find(|n| n.slug == f))
        .or_else(|| td.notes.first());
    let active_slug = active_note.map(|n| n.slug.as_str());
    let left_rail = render_left_rail(td, eval, None, active_slug, "all", false, mode, csrf_token);
    let slug = escape_html(&td.slug);

    let flash_html = flash
        .map(|m| format!(r#"<div class="alert success">{}</div>"#, escape_html(m)))
        .unwrap_or_default();

    let (title_str, center_main) = if let Some(note) = active_note {
        let f_esc = escape_html(&note.slug);
        if note.is_tex {
            let pdf_rel = format!(
                "notes/{}",
                std::path::Path::new(&note.slug)
                    .with_extension("pdf")
                    .to_string_lossy()
            );
            let pdf_esc = escape_html(&pdf_rel);
            let compile_btn = if mode.is_read_only() {
                String::new()
            } else {
                format!(
                    r##"<button type="button" hx-post="/t/{slug}/compile-pdf" hx-vals='{{"source":"notes/{f_esc}"}}' hx-target="#note-pdf-msg">Compile TeX</button>"##
                )
            };
            let editor_col = if mode.is_read_only() {
                format!(r#"<div class="ws-editor-col"><pre class="log-out">{}</pre></div>"#, escape_html(&note.raw_text))
            } else {
                format!(
                    r#"<form method="post" action="/t/{slug}/notes/save" class="ws-editor-col">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="hidden" name="file" value="{f_esc}" />
  <div class="col-bar">
    <span><code>notes/{f_esc}</code></span>
    <div style="display:flex;gap:6px">{compile_btn}<button type="submit" class="primary">Save .tex</button></div>
  </div>
  <textarea name="raw_text" class="code-ed" spellcheck="false">{raw}</textarea>
</form>"#,
                    csrf = escape_html(csrf_token),
                    raw = escape_html(&note.raw_text)
                )
            };
            (
                note.slug.clone(),
                format!(
                    r#"<div class="split-workspace">
  {editor_col}
  <div style="display:flex;flex-direction:column;min-width:0">
    <div class="col-bar"><span>PDF preview</span><span id="note-pdf-msg"></span></div>
    <iframe class="pdf-frame" style="flex:1;height:100%" src="/t/{slug}/pdf/{pdf_esc}" title="LaTeX PDF preview"></iframe>
  </div>
</div>"#
                ),
            )
        } else {
            let rendered = render_markdown_with_math(&note.raw_text);
            let body = if mode.is_read_only() {
                format!(
                    r#"<div id="split-ws" class="split-workspace" data-view-mode="preview" data-readonly="1">
  <div class="ws-preview-col"><div class="prose">{rendered}</div></div>
</div>"#
                )
            } else {
                format!(
                    r##"<form method="post" action="/t/{slug}/notes/save" id="split-ws" class="split-workspace" data-view-mode="split">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="hidden" name="file" value="{f_esc}" />
  <div class="ws-editor-col">
    <div class="col-bar"><span><code>notes/{f_esc}</code></span><button type="submit" class="primary">Save</button></div>
    <textarea name="raw_text" class="code-ed" spellcheck="false"
      hx-post="/t/{slug}/api/preview-md"
      hx-trigger="keyup changed delay:250ms"
      hx-target="#note-preview-body"
      hx-swap="innerHTML">{raw}</textarea>
  </div>
  <div class="ws-preview-col"><div id="note-preview-body" class="prose">{rendered}</div></div>
</form>"##,
                    csrf = escape_html(csrf_token),
                    raw = escape_html(&note.raw_text),
                )
            };
            (note.slug.clone(), body)
        }
    } else {
        (
            "Notes".to_string(),
            r#"<div style="padding:28px" class="muted">No notes in this thread yet.</div>"#
                .to_string(),
        )
    };

    let promote_block = if mode.is_read_only() {
        String::new()
    } else {
        format!(
            r#"<div class="rail-block">
  <h2>Promote to claim</h2>
  <form method="post" action="/t/{slug}/claims/new" class="form-stack">
    <input type="hidden" name="csrf" value="{csrf}" />
    <input type="text" name="title" placeholder="Claim title..." required />
    <button type="submit" class="primary">Create claim</button>
  </form>
</div>"#,
            csrf = escape_html(csrf_token)
        )
    };

    let body_inner = format!(
        r#"<div class="shell-3col">
  {left_rail}
  <section class="center-pane">
    <div class="center-head">
      <div>
        <div class="small muted">Outside Merkle state machine</div>
        <h1>{title_esc}</h1>
      </div>
    </div>
    {flash_html}
    <div class="center-body">{center_main}</div>
  </section>
  <aside class="right-rail">
    {promote_block}
    <div class="rail-block">
      <h2>About notes</h2>
      <div class="small muted">Use <code>notes/*.md</code> for scratch thoughts and reading summaries, or <code>notes/*.tex</code> for full LaTeX proofs linked via <code>proof_file</code>.</div>
    </div>
  </aside>
</div>"#,
        title_esc = escape_html(&title_str)
    );

    page_shell(
        ws,
        td,
        "workbench",
        &format!("{} — {}", title_str, td.slug),
        mode,
        csrf_token,
        &body_inner,
    )
}

pub fn render_ledger_page(
    ws: &Workspace,
    td: &ThreadData,
    mode: AccessMode,
    csrf_token: &str,
) -> String {
    let slug = escape_html(&td.slug);
    let mut conv_rows = String::new();
    for (key, cv) in &td.conventions.symbols {
        let used: Vec<&str> = td
            .claims
            .iter()
            .filter(|(_, c)| c.frontmatter.conventions.iter().any(|x| x == key))
            .map(|(id, _)| id.as_str())
            .collect();
        let macro_col = cv
            .katex_macro
            .as_ref()
            .map(|(k, v)| format!("<code>{} &rarr; {}</code>", escape_html(k), escape_html(v)))
            .unwrap_or_else(|| r#"<span class="muted">None</span>"#.into());
        conv_rows.push_str(&format!(
            r#"<tr>
  <td><code>{k}</code></td>
  <td>{sym}</td>
  <td>{def}</td>
  <td>{macro_col}</td>
  <td class="muted">{used}</td>
</tr>"#,
            k = escape_html(key),
            sym = render_markdown_with_math(&cv.symbol),
            def = render_markdown_with_math(&cv.definition),
            used = if used.is_empty() {
                "unused".into()
            } else {
                used.iter()
                    .map(|u| format!(r#"<a href="/t/{slug}/c/{u}"><code>{u}</code></a>"#, u = escape_html(u)))
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        ));
    }
    if conv_rows.is_empty() {
        conv_rows.push_str(
            r#"<tr><td colspan="5" class="muted" style="text-align:center;padding:18px">No conventions defined in <code>conventions.toml</code> yet.</td></tr>"#,
        );
    }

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
                format!("{} (<code>{}</code>)", escape_html(&s.ref_note), escape_html(p))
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
  <div style="display:flex;justify-content:space-between;align-items:baseline;margin-bottom:10px">
    <h1 style="font-size:17px;margin:0">Thread conventions</h1>
    <span class="small muted"><code>threads/{slug}/conventions.toml</code></span>
  </div>
  <div class="table-wrap" style="margin-bottom:28px">
    <table>
      <thead><tr><th>Key</th><th>Symbol</th><th>Definition</th><th>KaTeX macro</th><th>Used by</th></tr></thead>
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

pub fn render_runs_page(
    ws: &Workspace,
    td: &ThreadData,
    drivers: &DriversFile,
    active_job_id: Option<&str>,
    mode: AccessMode,
    csrf_token: &str,
) -> String {
    let slug = escape_html(&td.slug);
    let mut claim_opts = format!(r#"<option value="">Auto-select in thread ({slug})</option>"#);
    for (id, doc) in &td.claims {
        if doc.frontmatter.lifecycle == Lifecycle::Active {
            claim_opts.push_str(&format!(
                r#"<option value="{id}">Single claim: {title}</option>"#,
                id = escape_html(id),
                title = escape_html(&doc.frontmatter.title)
            ));
        }
    }

    let mut cli_opts = String::new();
    let mut ref_opts = String::new();
    for (name, cfg) in &drivers.drivers {
        let ne = escape_html(name);
        match cfg {
            DriverConfig::Cli { .. } => {
                cli_opts.push_str(&format!(r#"<option value="{ne}">{ne} (official CLI)</option>"#));
                ref_opts.push_str(&format!(r#"<option value="{ne}">{ne} (official CLI)</option>"#));
            }
            DriverConfig::OpenAiCompat { base_url, model, .. } => {
                ref_opts.push_str(&format!(
                    r#"<option value="{ne}">{ne} ({model} @ {base_url})</option>"#,
                    model = escape_html(model),
                    base_url = escape_html(base_url)
                ));
            }
            DriverConfig::Anthropic { model, .. } => {
                ref_opts.push_str(&format!(
                    r#"<option value="{ne}">{ne} ({model})</option>"#,
                    model = escape_html(model)
                ));
            }
        }
    }

    let stream_js = if let Some(jid) = active_job_id {
        format!(
            r#"<script>
  (function () {{
    var pre = document.getElementById("cook-stream-log");
    var es = new EventSource("/api/jobs/{jid}/stream");
    es.onmessage = function (e) {{
      pre.textContent += e.data + "\n";
      pre.scrollTop = pre.scrollHeight;
    }};
    es.onerror = function () {{ es.close(); }};
  }})();
</script>"#,
            jid = escape_html(jid)
        )
    } else {
        String::new()
    };

    let body_inner = format!(
        r#"<div class="wide-page"><div class="wide-inner">
  <div style="display:flex;justify-content:space-between;align-items:baseline;margin-bottom:14px">
    <h1 style="font-size:17px;margin:0">Bounded cook runner</h1>
    <span class="small muted">Isolated git worktree; forced checks + fresh-context referee after every develop step.</span>
  </div>
  <div class="cook-grid">
    <div class="pane">
      <div class="pane-head"><span>Runner stream (SSE)</span><span class="muted">{job_status}</span></div>
      <pre id="cook-stream-log" class="log-out" style="min-height:360px">{initial_msg}</pre>
    </div>
    <div class="pane">
      <div class="pane-head"><span>Launch bounded run</span></div>
      <div class="pane-body">
        <form method="post" action="/t/{slug}/cook" class="form-stack">
          <input type="hidden" name="csrf" value="{csrf}" />
          <label>Target scope
            <select name="claim">{claim_opts}</select>
          </label>
          <label>Max steps (1-12)
            <input type="number" name="max_steps" min="1" max="12" value="4" />
          </label>
          <label>Per-step timeout (minutes)
            <input type="number" name="timeout_mins" min="1" max="60" value="20" />
          </label>
          <label>Develop / falsify driver (official CLI)
            <select name="dev_driver">{cli_opts}</select>
          </label>
          <label>Referee driver (fresh context; CLI, API, or local Ollama)
            <select name="referee_driver">{ref_opts}</select>
          </label>
          <button type="submit" class="primary">Start bounded cook run</button>
        </form>
      </div>
    </div>
  </div>
  {stream_js}
</div></div>"#,
        job_status = active_job_id
            .map(|j| format!("Streaming {j}"))
            .unwrap_or_else(|| "Idle".into()),
        initial_msg = if active_job_id.is_some() {
            "Connecting to live job stream...\n"
        } else {
            "No active cook job.\n"
        },
        csrf = escape_html(csrf_token),
    );

    page_shell(
        ws,
        td,
        "runs",
        &format!("{} — Cook", td.slug),
        mode,
        csrf_token,
        &body_inner,
    )
}
