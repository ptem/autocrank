use crate::drivers::DriversFile;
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
    // Escape `</` so raw JSON inside `<script>` can never break out of the script tag.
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
    content_html: &str,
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
    let runs_nav = if mode.is_read_only() {
        String::new()
    } else {
        format!(
            r#"<a href="/t/{slug_esc}/runs" class="{cls}">Runs &amp; cook</a>"#,
            cls = if active_tab == "runs" { "active" } else { "" }
        )
    };

    let ro_banner = if mode.is_read_only() {
        r#"<div class="strip"><div class="strip-inner"><span>Read-only mode active. Mutating actions and cook controls are disabled at the server router.</span></div></div>"#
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
    let active_claims = active_thread
        .claims
        .values()
        .filter(|c| c.frontmatter.lifecycle == Lifecycle::Active)
        .count();
    let tools_txt = if active_thread.config.tools.is_empty() {
        "none".to_string()
    } else {
        active_thread.config.tools.join(", ")
    };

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
    window.AUTOCRANK_CSRF = "{csrf_esc}";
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
    document.addEventListener("DOMContentLoaded", function () {{ renderAutocrankMath(document.body); }});
    document.addEventListener("htmx:afterSwap", function (e) {{ renderAutocrankMath(e.detail && e.detail.target); }});
  </script>
</head>
<body{hx_headers}>
  <header class="topbar">
    <div class="topbar-inner">
      <div class="brand-row">
        <a href="/t/{slug_esc}" class="brand">autocrank</a>
        <span class="vsep"></span>
        <label class="small muted">
          Thread
          <select aria-label="Select thread" onchange="window.location='/t/' + encodeURIComponent(this.value)">
            {thread_opts}
          </select>
        </label>
      </div>
      <nav class="nav" aria-label="Main navigation">
        <a href="/t/{slug_esc}" class="{q_cls}">Queue</a>
        <a href="/t/{slug_esc}/notes" class="{n_cls}">Notes &amp; scratch</a>
        <a href="/t/{slug_esc}/ledger" class="{l_cls}">Conventions &amp; sources</a>
        {runs_nav}
      </nav>
      <div class="small muted tabular">{mode_label}</div>
    </div>
  </header>
  <div class="strip">
    <div class="strip-inner">
      <span class="strip-question">{question}</span>
      <span class="tabular">Mode: {tmode} &middot; Tools: {tools} &middot; {active_claims} active claims</span>
    </div>
  </div>
  {ro_banner}
  <main class="container">
    {content_html}
  </main>
</body>
</html>"#,
        title = escape_html(title),
        macros_json = macros_json,
        csrf_esc = if mode.is_read_only() { "" } else { csrf_token },
        hx_headers = hx_headers,
        slug_esc = slug_esc,
        thread_opts = thread_opts,
        q_cls = if active_tab == "queue" || active_tab == "workbench" {
            "active"
        } else {
            ""
        },
        n_cls = if active_tab == "notes" { "active" } else { "" },
        l_cls = if active_tab == "ledger" { "active" } else { "" },
        runs_nav = runs_nav,
        mode_label = if mode.is_read_only() {
            "read-only"
        } else {
            "local workbench"
        },
        question = escape_html(&active_thread.config.question),
        tmode = active_thread.config.mode,
        tools = escape_html(&tools_txt),
        active_claims = active_claims,
        ro_banner = ro_banner,
        content_html = content_html,
    )
}

pub fn render_queue_page(
    ws: &Workspace,
    td: &ThreadData,
    eval: &ThreadEvaluation,
    filter: &str,
    show_inactive: bool,
    mode: AccessMode,
    csrf_token: &str,
) -> String {
    let slug = escape_html(&td.slug);
    let mut diag_html = String::new();
    if !eval.diagnostics.is_empty() {
        diag_html.push_str(r#"<div class="alert warning"><strong>Structural diagnostics:</strong><ul style="margin:4px 0 0 18px;padding:0">"#);
        for d in &eval.diagnostics {
            diag_html.push_str(&format!("<li>{}</li>", escape_html(d)));
        }
        diag_html.push_str("</ul></div>");
    }

    let mut rows_html = String::new();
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

        let ev = td.evidence.get(id);
        let mut checks_col = String::new();
        for ch in &doc.frontmatter.checks {
            let kind_short = match ch.kind {
                CheckKind::Falsification => "Falsify",
                CheckKind::Sanity => "Sanity",
                CheckKind::FormalProof => "Lean",
            };
            let mark = match ev.and_then(|e| e.checks.get(&ch.id)) {
                Some(r) if is_check_receipt_current(td, ch, r, &st.merkle_hash) && r.passed => "✓",
                Some(r) if is_check_receipt_current(td, ch, r, &st.merkle_hash) && !r.passed => "✗",
                Some(_) => "stale",
                None => "unrun",
            };
            checks_col.push_str(&format!(
                r#"<span class="muted tabular" style="margin-right:8px">{kind_short} {mark}</span>"#
            ));
        }
        if checks_col.is_empty() {
            checks_col.push_str(r#"<span class="muted">None</span>"#);
        }

        let ref_col = match ev.and_then(|e| e.referee.as_ref()) {
            None => "None".to_string(),
            Some(r) if st.referee_stale => format!("{} (stale)", r.verdict),
            Some(r) => r.verdict.to_string(),
        };

        let taint_col = if st.taints.is_empty() {
            r#"<span class="muted">Clean</span>"#.to_string()
        } else {
            let extra = if st.taints.len() > 1 {
                format!(" (+{})", st.taints.len() - 1)
            } else {
                String::new()
            };
            format!(
                r#"<span style="color:var(--warning)">{}{}</span>"#,
                escape_html(&st.taints[0]),
                extra
            )
        };

        let lc_suffix = if doc.frontmatter.lifecycle != Lifecycle::Active {
            format!(" ({})", doc.frontmatter.lifecycle)
        } else {
            String::new()
        };

        rows_html.push_str(&format!(
            r#"<tr class="clickable" onclick="window.location='/t/{slug}/c/{cid}'">
  <td>
    <div style="font-weight:500">{title}</div>
    <div class="muted small"><code>{cid}</code>{lc}</div>
  </td>
  <td><span class="badge {bcls}">{label}</span></td>
  <td style="white-space:nowrap">{checks}</td>
  <td class="tabular">{ref_col}</td>
  <td class="tabular muted"><code>{hash}</code></td>
  <td>{taint}</td>
</tr>"#,
            slug = slug,
            cid = escape_html(id),
            title = escape_html(&doc.frontmatter.title),
            lc = escape_html(&lc_suffix),
            bcls = badge_class(st.tone),
            label = escape_html(&st.label),
            checks = checks_col,
            ref_col = escape_html(&ref_col),
            hash = escape_html(&st.short_hash),
            taint = taint_col,
        ));
    }
    if rows_html.is_empty() {
        rows_html.push_str(
            r#"<tr><td colspan="6" class="muted" style="text-align:center;padding:24px">No claims match this filter.</td></tr>"#,
        );
    }

    let inact_q = if show_inactive { "&inactive=1" } else { "" };
    let new_claim_form = if mode.is_read_only() {
        String::new()
    } else {
        format!(
            r#"<details style="margin-top:14px">
  <summary class="small" style="cursor:pointer;color:var(--link)">+ New claim in {slug}</summary>
  <form method="post" action="/t/{slug}/claims/new" style="margin-top:8px;display:flex;flex-wrap:wrap;gap:8px;align-items:center">
    <input type="hidden" name="csrf" value="{csrf}" />
    <input type="text" name="slug" placeholder="claim-slug" required pattern="[a-z0-9][a-z0-9_-]*" />
    <input type="text" name="title" placeholder="Claim title" required style="min-width:260px" />
    <button type="submit" class="primary">Create claim</button>
  </form>
</details>"#,
            slug = slug,
            csrf = escape_html(csrf_token)
        )
    };

    let content = format!(
        r#"<div class="page-head">
  <h1>Claim queue</h1>
  <div style="display:flex;flex-wrap:wrap;gap:10px;align-items:center">
    <div class="seg">
      <a href="/t/{slug}?filter=all{inact_q}" class="{f_all}">All</a>
      <a href="/t/{slug}?filter=attention{inact_q}" class="{f_att}">Needs attention</a>
      <a href="/t/{slug}?filter=verified{inact_q}" class="{f_ver}">Clean verified</a>
      <a href="/t/{slug}?filter=stale{inact_q}" class="{f_st}">Stale / tainted</a>
    </div>
    <a class="small muted" href="/t/{slug}?filter={f_cur}{toggle_inact}">{inact_label}</a>
  </div>
</div>
{diag_html}
<div class="table-wrap">
  <table>
    <thead>
      <tr>
        <th>Claim</th>
        <th>Derived state</th>
        <th>Checks</th>
        <th>Referee</th>
        <th>Merkle hash</th>
        <th>Upstream / taint</th>
      </tr>
    </thead>
    <tbody>{rows_html}</tbody>
  </table>
</div>
{new_claim_form}"#,
        slug = slug,
        inact_q = inact_q,
        f_all = if filter == "all" { "active" } else { "" },
        f_att = if filter == "attention" { "active" } else { "" },
        f_ver = if filter == "verified" { "active" } else { "" },
        f_st = if filter == "stale" { "active" } else { "" },
        f_cur = escape_html(filter),
        toggle_inact = if show_inactive { "" } else { "&inactive=1" },
        inact_label = if show_inactive {
            "Hide parked & superseded"
        } else {
            "Show parked & superseded"
        },
        diag_html = diag_html,
        rows_html = rows_html,
        new_claim_form = new_claim_form,
    );

    page_shell(
        ws,
        td,
        "queue",
        &format!("{} — Queue", td.slug),
        mode,
        csrf_token,
        &content,
    )
}

pub fn render_workbench_page(
    ws: &Workspace,
    td: &ThreadData,
    eval: &ThreadEvaluation,
    claim_id: &str,
    flash: Option<&str>,
    active_job_id: Option<&str>,
    mode: AccessMode,
    csrf_token: &str,
) -> String {
    let doc = &td.claims[claim_id];
    let st = &eval.states[claim_id];
    let ev = td.evidence.get(claim_id);
    let slug = escape_html(&td.slug);
    let cid = escape_html(claim_id);
    let raw_sha = sha256_bytes(doc.raw_text.as_bytes());
    let rendered_body = render_markdown_with_math(&doc.body);

    let flash_html = flash
        .map(|m| format!(r#"<div class="alert success">{}</div>"#, escape_html(m)))
        .unwrap_or_default();

    let job_stream_html = if let Some(jid) = active_job_id {
        let jid_esc = escape_html(jid);
        format!(
            r#"<div class="pane" style="margin-bottom:14px">
  <div class="pane-head">
    <span>Running check (live stream)</span>
    <span id="check-job-status" class="muted">Running...</span>
  </div>
  <pre id="check-job-log" class="log-out" style="min-height:90px;max-height:240px"></pre>
</div>
<script>
  (function () {{
    var pre = document.getElementById("check-job-log");
    var st = document.getElementById("check-job-status");
    var es = new EventSource("/api/jobs/{jid_esc}/stream");
    es.onmessage = function (e) {{
      pre.textContent += e.data + "\n";
      pre.scrollTop = pre.scrollHeight;
      if (e.data.indexOf("[done]") === 0) {{
        st.textContent = "Finished — refreshing...";
        es.close();
        setTimeout(function () {{ window.location = "/t/{slug}/c/{cid}"; }}, 600);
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

    let taint_badge = if st.taints.is_empty() {
        String::new()
    } else {
        format!(
            r#"<span class="badge warning">Tainted: {}</span>"#,
            st.taints.len()
        )
    };

    // Determine opt-in PDF path (explicit pdf_file, or proof_file .tex/.pdf)
    let pdf_rel: Option<String> = doc.frontmatter.pdf_file.clone().or_else(|| {
        doc.frontmatter.proof_file.as_ref().map(|pf| {
            let p = std::path::Path::new(pf);
            p.with_extension("pdf").to_string_lossy().to_string()
        })
    });
    let tex_source: Option<String> = doc
        .frontmatter
        .proof_file
        .clone()
        .filter(|pf| pf.ends_with(".tex") || pf.ends_with(".typ"));

    let pdf_controls = if let Some(ref prel) = pdf_rel {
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
            r#"<details style="margin-bottom:14px" class="pane">
  <summary class="pane-head" style="cursor:pointer">
    <span>PDF preview (opt-in): <code>{prel_esc}</code></span>
    <span class="muted">Click to expand in browser</span>
  </summary>
  <div class="pane-body">
    <div style="display:flex;gap:8px;align-items:center;margin-bottom:8px">
      {compile_btn}
      <a class="btn" href="/t/{slug}/pdf/{prel_esc}" target="_blank">Open raw PDF</a>
      <span id="pdf-compile-msg" class="small muted"></span>
    </div>
    <iframe class="pdf-frame" src="/t/{slug}/pdf/{prel_esc}" title="PDF preview"></iframe>
  </div>
</details>"#
        )
    } else {
        String::new()
    };

    // Editor + Preview panes (full-file editing with frontmatter per Fix #4)
    let main_panes = if mode.is_read_only() {
        format!(
            r#"<div class="pane">
  <div class="pane-head"><span>Claim document</span><span class="muted">Read-only preview</span></div>
  <div class="pane-body prose">{rendered_body}</div>
</div>"#
        )
    } else {
        format!(
            r##"<form method="post" action="/t/{slug}/c/{cid}/save" class="split-grid">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="hidden" name="expected_sha256" value="{raw_sha}" />
  <div class="pane">
    <div class="pane-head">
      <span>Full file (TOML frontmatter + Markdown/math)</span>
      <button type="submit" class="primary">Save</button>
    </div>
    <textarea name="raw_text" class="code-ed" spellcheck="false"
      hx-post="/t/{slug}/api/preview"
      hx-trigger="keyup changed delay:250ms"
      hx-target="#live-preview-wrap"
      hx-swap="innerHTML">{raw_esc}</textarea>
    <div class="pane-head small muted" style="border-top:1px solid var(--border);border-bottom:0">
      <span>Edits under <code>## Notes</code> preserve the Merkle hash.</span>
    </div>
  </div>
  <div class="pane">
    <div class="pane-head"><span>Live KaTeX preview</span><span class="muted">Offline</span></div>
    <div id="live-preview-wrap" class="pane-body">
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

    // Prompt exporter (multi-role per Fix #3)
    let prompt_box = format!(
        r#"<div style="display:flex;gap:6px;align-items:center">
  <select id="prompt-role-sel" aria-label="Prompt role">
    <option value="referee">Referee prompt</option>
    <option value="falsify">Falsify prompt</option>
    <option value="develop">Develop prompt</option>
    <option value="scout">Scout prompt</option>
  </select>
  <button type="button" onclick="fetch('/t/{slug}/api/prompt?claim={cid}&role=' + document.getElementById('prompt-role-sel').value).then(r=>r.text()).then(t=>{{navigator.clipboard.writeText(t); document.getElementById('prompt-copy-msg').textContent='Copied!';}})">Copy packet</button>
  <span id="prompt-copy-msg" class="small muted"></span>
</div>"#
    );

    // Checks panel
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
                format!(r#"<span class="badge warning">Stale ({})</span>"#, if r.passed { "pass" } else { "fail" })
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
                        r#"<pre style="margin:4px 0 0;padding:6px;background:var(--surface);border:1px solid var(--border);border-radius:4px;overflow-x:auto;font-size:11px">{}</pre>"#,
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
                    format!("{}\n--- stderr ---\n{}", r.stdout_tail.trim(), r.stderr_tail.trim())
                };
                format!(
                    r#"<details style="margin-top:4px"><summary class="small muted" style="cursor:pointer">Output (exit {}, {}ms)</summary><pre style="margin:4px 0 0;padding:6px;background:var(--surface);border:1px solid var(--border);border-radius:4px;overflow-x:auto;font-size:11px">{}</pre></details>"#,
                    r.exit_code,
                    r.duration_ms,
                    escape_html(&txt)
                )
            })
            .unwrap_or_default();

        checks_html.push_str(&format!(
            r#"<div class="section-row">
  <div style="display:flex;justify-content:space-between;align-items:center;gap:8px">
    <strong>{kind_label}</strong>
    <div style="display:flex;gap:6px;align-items:center">{status_html}{run_btn}</div>
  </div>
  <div class="muted" style="margin-top:2px"><code>{path}</code>{target}</div>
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
        checks_html.push_str(r#"<div class="section-row muted">No checks bound in frontmatter.</div>"#);
    }

    // Referee & Human Sign-off panel (Fixes #1 & #3)
    let mut ref_html = String::new();
    if let Some(r) = ev.and_then(|e| e.referee.as_ref()) {
        if st.referee_stale {
            ref_html.push_str(&format!(
                r#"<div class="alert warning">Outdated: verdict bound to <code>{}</code>, current hash is <code>{}</code>.</div>"#,
                escape_html(&r.claim_hash[..7.min(r.claim_hash.len())]),
                escape_html(&st.short_hash)
            ));
        }
        ref_html.push_str(&format!(
            r#"<div style="display:flex;justify-content:space-between;margin-bottom:4px"><strong>Verdict: {}</strong><span class="muted">{}</span></div>
<div style="white-space:pre-wrap;margin-bottom:8px">{}</div>"#,
            r.verdict,
            escape_html(&r.reviewer),
            escape_html(&r.notes)
        ));
    } else {
        ref_html.push_str(r#"<div class="muted" style="margin-bottom:8px">No referee record yet.</div>"#);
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
                format!(" — {}", escape_html(&hs.note))
            }
        ));
    }

    if !mode.is_read_only() {
        // Record external / HITL referee verdict form (Fix #3)
        ref_html.push_str(&format!(
            r#"<details style="margin-top:10px;padding-top:8px;border-top:1px solid var(--border)">
  <summary style="cursor:pointer;color:var(--link)">Record referee verdict (HITL)</summary>
  <form method="post" action="/t/{slug}/c/{cid}/referee" class="form-stack" style="margin-top:8px">
    <input type="hidden" name="csrf" value="{csrf}" />
    <label>Verdict (leave Auto to parse fenced block)
      <select name="verdict">
        <option value="AUTO">Auto-parse from pasted text</option>
        <option value="PASS">PASS</option>
        <option value="GAP">GAP</option>
        <option value="FAIL">FAIL</option>
      </select>
    </label>
    <label>Reviewer / model
      <input type="text" name="reviewer" placeholder="e.g. antigravity-gemini / claude-opus" value="manual-hitl" required />
    </label>
    <label>Findings (or paste raw autocrank-verdict block)
      <textarea name="notes" rows="4" required placeholder="Paste referee findings or ```autocrank-verdict ...```"></textarea>
    </label>
    <button type="submit">Record verdict on hash {h}</button>
  </form>
</details>"#,
            csrf = escape_html(csrf_token),
            h = escape_html(&st.short_hash)
        ));

        // Human Verify form with explicit override warnings (Fix #1)
        let mut override_warns = Vec::new();
        if !st.referee_current {
            override_warns.push("no current referee PASS");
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
                r#"<div class="alert warning" style="margin-top:6px">Override warning: {}. Badge will remain tainted until upstream issues clear.</div>"#,
                override_warns.join(", ")
            )
        };
        ref_html.push_str(&format!(
            r#"<details style="margin-top:8px;padding-top:8px;border-top:1px solid var(--border)">
  <summary style="cursor:pointer;font-weight:600">Verify (human sign-off)</summary>
  {warn_box}
  <form method="post" action="/t/{slug}/c/{cid}/verify" class="form-stack" style="margin-top:8px">
    <input type="hidden" name="csrf" value="{csrf}" />
    <label>Sign-off note {req_txt}
      <input type="text" name="note" placeholder="Verified steps manually / checked edge cases" {req_attr} />
    </label>
    <button type="submit" class="primary">Stamp human sign-off ({h})</button>
  </form>
</details>"#,
            csrf = escape_html(csrf_token),
            h = escape_html(&st.short_hash),
            req_txt = if override_warns.is_empty() { "(optional)" } else { "(required for override)" },
            req_attr = if override_warns.is_empty() { "" } else { "required" },
        ));
    }

    // 1-hop dependencies panel
    let mut deps_html = String::new();
    if !doc.frontmatter.deps.is_empty() {
        deps_html.push_str(r#"<div class="section-row"><div class="muted" style="margin-bottom:4px">Upstream claims</div>"#);
        for d in &doc.frontmatter.deps {
            if let Some(dst) = eval.states.get(d) {
                deps_html.push_str(&format!(
                    r#"<div><a href="/t/{slug}/c/{dep}"><code>{dep}</code></a> <span class="muted">({})</span></div>"#,
                    escape_html(&dst.label),
                    dep = escape_html(d)
                ));
            } else {
                deps_html.push_str(&format!(
                    r#"<div style="color:var(--error)"><code>{}</code> (missing)</div>"#,
                    escape_html(d)
                ));
            }
        }
        deps_html.push_str("</div>");
    }
    if !doc.frontmatter.sources.is_empty() {
        deps_html.push_str(r#"<div class="section-row"><div class="muted" style="margin-bottom:4px">Cited sources</div>"#);
        for sid in &doc.frontmatter.sources {
            if let Some(src) = td.sources.sources.get(sid) {
                let pcls = if src.provenance.is_tainted() {
                    "warning"
                } else {
                    "muted"
                };
                deps_html.push_str(&format!(
                    r#"<div style="display:flex;justify-content:space-between;gap:6px;margin:2px 0"><code>{}</code><span class="badge {pcls}">{}</span></div>"#,
                    escape_html(sid),
                    src.provenance.label()
                ));
            } else {
                deps_html.push_str(&format!(
                    r#"<div style="color:var(--error)"><code>{}</code> (undefined)</div>"#,
                    escape_html(sid)
                ));
            }
        }
        deps_html.push_str("</div>");
    }
    if !doc.frontmatter.conventions.is_empty() {
        deps_html.push_str(r#"<div class="section-row"><div class="muted" style="margin-bottom:4px">Conventions</div>"#);
        for k in &doc.frontmatter.conventions {
            deps_html.push_str(&format!(
                r#"<code style="margin-right:6px">{}</code>"#,
                escape_html(k)
            ));
        }
        deps_html.push_str("</div>");
    }
    let downstream: Vec<&String> = td
        .claims
        .iter()
        .filter(|(_, other)| other.frontmatter.deps.iter().any(|x| x == claim_id))
        .map(|(oid, _)| oid)
        .collect();
    if !downstream.is_empty() {
        deps_html.push_str(r#"<div class="section-row"><div class="muted" style="margin-bottom:4px">Downstream (invalidated on edit)</div>"#);
        for oid in downstream {
            deps_html.push_str(&format!(
                r#"<div><a href="/t/{slug}/c/{o}"><code>{o}</code></a></div>"#,
                o = escape_html(oid)
            ));
        }
        deps_html.push_str("</div>");
    }
    if deps_html.is_empty() {
        deps_html.push_str(r#"<div class="section-row muted">No upstream or downstream dependencies.</div>"#);
    }

    let content = format!(
        r#"<div class="page-head" style="padding-bottom:12px;border-bottom:1px solid var(--border)">
  <div>
    <div style="display:flex;flex-wrap:wrap;gap:8px;align-items:center;margin-bottom:4px">
      <a href="/t/{slug}" class="small muted">&larr; Queue</a>
      <span class="muted">/</span>
      <code class="small muted">{slug}/{cid}</code>
      <span class="badge {bcls}">{label}</span>
      {taint_badge}
    </div>
    <h1>{title}</h1>
    <div class="small muted tabular" style="margin-top:4px">
      Merkle hash: <code>{short_hash}</code> &middot; Lifecycle: <code>{lc}</code>{pf_meta}
    </div>
  </div>
  {prompt_box}
</div>
{flash_html}
{job_stream_html}
{pdf_controls}
<div class="wb-grid">
  <div>{main_panes}</div>
  <aside class="inspector">
    <div>
      <h2>Bound checks</h2>
      <div class="section-box">{checks_html}</div>
    </div>
    <div>
      <h2>Referee &amp; sign-off</h2>
      <div class="section-box"><div class="section-row">{ref_html}</div></div>
    </div>
    <div>
      <h2>Dependencies (1-hop)</h2>
      <div class="section-box">{deps_html}</div>
    </div>
  </aside>
</div>"#,
        slug = slug,
        cid = cid,
        bcls = badge_class(st.tone),
        label = escape_html(&st.label),
        taint_badge = taint_badge,
        title = escape_html(&doc.frontmatter.title),
        short_hash = escape_html(&st.short_hash),
        lc = doc.frontmatter.lifecycle,
        pf_meta = doc
            .frontmatter
            .proof_file
            .as_ref()
            .map(|p| format!(" &middot; Proof file: <code>{}</code>", escape_html(p)))
            .unwrap_or_default(),
        prompt_box = prompt_box,
        flash_html = flash_html,
        job_stream_html = job_stream_html,
        pdf_controls = pdf_controls,
        main_panes = main_panes,
        checks_html = checks_html,
        ref_html = ref_html,
        deps_html = deps_html,
    );

    page_shell(
        ws,
        td,
        "workbench",
        &format!("{} — {}", claim_id, td.slug),
        mode,
        csrf_token,
        &content,
    )
}

pub fn render_notes_page(
    ws: &Workspace,
    td: &ThreadData,
    selected_file: Option<&str>,
    flash: Option<&str>,
    mode: AccessMode,
    csrf_token: &str,
) -> String {
    let slug = escape_html(&td.slug);
    let flash_html = flash
        .map(|m| format!(r#"<div class="alert success">{}</div>"#, escape_html(m)))
        .unwrap_or_default();

    let active_note = selected_file
        .and_then(|f| td.notes.iter().find(|n| n.slug == f))
        .or_else(|| td.notes.first());

    let mut nav_links = String::new();
    for n in &td.notes {
        let active = active_note.is_some_and(|a| a.slug == n.slug);
        nav_links.push_str(&format!(
            r#"<a href="/t/{slug}/notes?file={f}" class="{cls}">{f}</a>"#,
            f = escape_html(&n.slug),
            cls = if active { "active" } else { "" }
        ));
    }

    let body_html = if let Some(note) = active_note {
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
            let editor = if mode.is_read_only() {
                format!(r#"<pre class="log-out">{}</pre>"#, escape_html(&note.raw_text))
            } else {
                format!(
                    r#"<form method="post" action="/t/{slug}/notes/save">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="hidden" name="file" value="{f_esc}" />
  <textarea name="raw_text" class="code-ed" spellcheck="false">{raw}</textarea>
  <div class="pane-head" style="border-top:1px solid var(--border);border-bottom:0">
    <span class="muted">LaTeX file (compiled on demand)</span>
    <button type="submit" class="primary">Save .tex</button>
  </div>
</form>"#,
                    csrf = escape_html(csrf_token),
                    raw = escape_html(&note.raw_text)
                )
            };
            format!(
                r#"<div class="split-grid">
  <div class="pane"><div class="pane-head"><span>{f_esc}</span>{compile_btn}</div>{editor}</div>
  <div class="pane">
    <div class="pane-head"><span>PDF preview</span><span id="note-pdf-msg" class="muted"></span></div>
    <iframe class="pdf-frame" src="/t/{slug}/pdf/{pdf_esc}" title="LaTeX PDF preview"></iframe>
  </div>
</div>"#
            )
        } else {
            let rendered = render_markdown_with_math(&note.raw_text);
            if mode.is_read_only() {
                format!(
                    r#"<div class="pane"><div class="pane-head"><span>{f_esc}</span><span class="muted">Scratch / reading note</span></div><div class="pane-body prose">{rendered}</div></div>"#
                )
            } else {
                format!(
                    r##"<form method="post" action="/t/{slug}/notes/save" class="split-grid">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="hidden" name="file" value="{f_esc}" />
  <div class="pane">
    <div class="pane-head"><span>{f_esc}</span><button type="submit" class="primary">Save note</button></div>
    <textarea name="raw_text" class="code-ed" spellcheck="false"
      hx-post="/t/{slug}/api/preview-md"
      hx-trigger="keyup changed delay:250ms"
      hx-target="#note-preview-body"
      hx-swap="innerHTML">{raw}</textarea>
  </div>
  <div class="pane">
    <div class="pane-head"><span>Live KaTeX preview</span><span class="muted">Outside state machine</span></div>
    <div id="note-preview-body" class="pane-body prose">{rendered}</div>
  </div>
</form>"##,
                    csrf = escape_html(csrf_token),
                    raw = escape_html(&note.raw_text),
                    rendered = rendered,
                )
            }
        }
    } else {
        r#"<div class="muted">No notes yet in this thread.</div>"#.to_string()
    };

    let promote_box = if mode.is_read_only() {
        String::new()
    } else {
        format!(
            r#"<div style="margin-top:16px;padding-top:12px;border-top:1px solid var(--border);display:flex;flex-wrap:wrap;gap:12px;align-items:center">
  <form method="post" action="/t/{slug}/claims/new" style="display:flex;flex-wrap:wrap;gap:8px;align-items:center">
    <input type="hidden" name="csrf" value="{csrf}" />
    <span class="small muted">Promote idea to claim:</span>
    <input type="text" name="slug" placeholder="new-claim-slug" required pattern="[a-z0-9][a-z0-9_-]*" />
    <input type="text" name="title" placeholder="Claim title" required style="min-width:220px" />
    <button type="submit">Promote to claim</button>
  </form>
</div>"#,
            csrf = escape_html(csrf_token)
        )
    };

    let content = format!(
        r#"<div class="page-head">
  <div>
    <h1>Notes &amp; scratch</h1>
    <div class="small muted">Low-ceremony space outside the Merkle epistemic state machine.</div>
  </div>
  <div class="seg">{nav_links}</div>
</div>
{flash_html}
{body_html}
{promote_box}"#
    );

    page_shell(
        ws,
        td,
        "notes",
        &format!("{} — Notes", td.slug),
        mode,
        csrf_token,
        &content,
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
                    .map(|u| format!("<code>{}</code>", escape_html(u)))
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
        // Fix #6: clickable local PDFs right in Conventions & Sources (works in Read-only mode too!)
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

    let content = format!(
        r#"<div class="page-head">
  <h1>Thread conventions</h1>
  <span class="small muted">From <code>threads/{slug}/conventions.toml</code> (duplicate symbol keys fail parse; KaTeX macros auto-loaded)</span>
</div>
<div class="table-wrap" style="margin-bottom:24px">
  <table>
    <thead>
      <tr><th>Key</th><th>Symbol</th><th>Definition</th><th>KaTeX macro</th><th>Used by</th></tr>
    </thead>
    <tbody>{conv_rows}</tbody>
  </table>
</div>

<div class="page-head">
  <h1>Load-bearing sources</h1>
  <span class="small muted">From <code>threads/{slug}/sources.toml</code> (unverified / unrefereed sources propagate taint)</span>
</div>
<div class="table-wrap">
  <table>
    <thead>
      <tr><th>Source ID</th><th>Citation</th><th>Provenance</th><th>Reference / PDF</th></tr>
    </thead>
    <tbody>{src_rows}</tbody>
  </table>
</div>"#
    );

    page_shell(
        ws,
        td,
        "ledger",
        &format!("{} — Conventions & sources", td.slug),
        mode,
        csrf_token,
        &content,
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
                r#"<option value="{id}">Single claim: {id}</option>"#,
                id = escape_html(id)
            ));
        }
    }

    let mut cli_opts = String::new();
    let mut ref_opts = String::new();
    for (name, cfg) in &drivers.drivers {
        let ne = escape_html(name);
        match cfg {
            crate::drivers::DriverConfig::Cli { .. } => {
                cli_opts.push_str(&format!(r#"<option value="{ne}">{ne} (official CLI)</option>"#));
                ref_opts.push_str(&format!(r#"<option value="{ne}">{ne} (official CLI)</option>"#));
            }
            crate::drivers::DriverConfig::OpenAiCompat { base_url, model, .. } => {
                ref_opts.push_str(&format!(
                    r#"<option value="{ne}">{ne} ({model} @ {base_url})</option>"#,
                    model = escape_html(model),
                    base_url = escape_html(base_url)
                ));
            }
            crate::drivers::DriverConfig::Anthropic { model, .. } => {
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

    let content = format!(
        r#"<div class="page-head">
  <h1>Bounded cook runner</h1>
  <span class="small muted">Runs on isolated git worktree; every develop step forces deterministic checks + fresh-context referee.</span>
</div>
<div class="wb-grid">
  <div class="pane">
    <div class="pane-head"><span>Runner stream (SSE)</span><span class="muted">{job_status}</span></div>
    <pre id="cook-stream-log" class="log-out">{initial_msg}</pre>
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
        <label>Develop / falsify driver (official CLI only)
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
{stream_js}"#,
        job_status = active_job_id
            .map(|j| format!("Streaming job {j}"))
            .unwrap_or_else(|| "Idle".into()),
        initial_msg = if active_job_id.is_some() {
            "Connecting to live job stream...\n"
        } else {
            "No active cook job. Launch one on the right or run `autocrank cook` from the terminal.\n"
        },
        csrf = escape_html(csrf_token),
        claim_opts = claim_opts,
        cli_opts = cli_opts,
        ref_opts = ref_opts,
        stream_js = stream_js,
    );

    page_shell(
        ws,
        td,
        "runs",
        &format!("{} — Runs & cook", td.slug),
        mode,
        csrf_token,
        &content,
    )
}
