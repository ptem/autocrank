use super::shell::{AccessMode, badge_class, page_shell, render_left_rail};
use crate::drivers::{DriverConfig, DriversFile, runnable_drivers};
use crate::library::parse_source_ref;
use crate::markdown::{escape_html, render_markdown_with_math};
use crate::merkle::{
    CardKey, WorkspaceEvaluation, is_check_receipt_current, parse_card_ref, sha256_bytes,
};
use crate::model::*;
use crate::prechecks::run_referee_prechecks;
use crate::workspace::{ThreadData, Workspace};

/// Full 16:9 three-column card workbench (direct actions in right rail, workspace-wide Merkle DAG).
#[allow(clippy::too_many_arguments)]
pub fn render_claim_workbench(
    ws: &Workspace,
    td: &ThreadData,
    ws_eval: &WorkspaceEvaluation,
    drivers: &DriversFile,
    claim_id: Option<&str>,
    filter: &str,
    show_inactive: bool,
    flash: Option<&str>,
    active_job_id: Option<&str>,
    mode: AccessMode,
    csrf_token: &str,
) -> String {
    let eval = &ws_eval.threads[&td.slug];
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
    <p>No active cards in this thread yet. Add a card from the left rail or run <code>autocrank new-card {slug} "Your card title"</code>.</p>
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
        diags_html
            .push_str(r#"<div class="alert warning"><strong>Workspace diagnostics:</strong> "#);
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
    let head_kind_badge = doc
        .frontmatter
        .kind
        .short_badge()
        .map(|b| format!(r#"<span class="kind-pill">{b}</span>"#))
        .unwrap_or_default();
    let head_lock_badge = if st.statement_lock_broken {
        r#"<span class="badge error">Lock broken</span>"#
    } else if st.statement_locked {
        r#"<span class="badge muted">Statement locked</span>"#
    } else {
        ""
    };

    let view_toggle = if mode.is_static_export() {
        String::new()
    } else if mode.is_read_only() {
        format!(
            r##"<div class="head-controls">
  <div class="seg" aria-label="View mode">
    <button type="button" data-mode-btn="preview" class="active" onclick="setViewMode('preview', false)">Preview</button>
    <button type="button" data-mode-btn="diff" onclick="setViewMode('diff', false)" hx-get="/t/{slug}/c/{cid}/diff" hx-target="#claim-diff-body" hx-swap="innerHTML">Diff</button>
  </div>
</div>"##
        )
    } else {
        format!(
            r##"<div class="head-controls">
  <div class="seg" aria-label="Editor layout">
    <button type="button" data-mode-btn="split" class="active" onclick="setViewMode('split')">Split</button>
    <button type="button" data-mode-btn="preview" onclick="setViewMode('preview')">Preview</button>
    <button type="button" data-mode-btn="edit" onclick="setViewMode('edit')">Edit</button>
    <button type="button" data-mode-btn="diff" onclick="setViewMode('diff', false)" hx-get="/t/{slug}/c/{cid}/diff" hx-target="#claim-diff-body" hx-swap="innerHTML">Diff</button>
  </div>
</div>"##
        )
    };

    let split_area = if mode.is_read_only() {
        format!(
            r#"<div id="split-ws" class="split-workspace" data-view-mode="preview" data-readonly="1">
  <div class="ws-preview-col"><div class="prose">{rendered_body}</div></div>
  <div class="ws-diff-col"><div id="claim-diff-body" class="muted small">Click Diff to load changes...</div></div>
</div>"#
        )
    } else {
        format!(
            r##"<form method="post" action="/t/{slug}/c/{cid}/save" id="split-ws" class="split-workspace" data-view-mode="split">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="hidden" name="expected_sha256" value="{raw_sha}" />
  <div class="ws-editor-col">
    <div class="col-bar">
      <span><code>cards/{cid}.md</code> (Ctrl/Cmd+S to save)</span>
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
  <div class="ws-diff-col">
    <div id="claim-diff-body" class="muted small">Click Diff to load git changes...</div>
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
  <button type="button" class="rail-edge rail-edge-left" data-rail-btn="left" onclick="toggleRail('left')" aria-label="Toggle cards sidebar" title="Toggle cards sidebar ([)"><span aria-hidden="true">&#8249;</span></button>
  <button type="button" class="rail-edge rail-edge-right" data-rail-btn="right" onclick="toggleRail('right')" aria-label="Toggle inspector sidebar" title="Toggle inspector sidebar (])"><span aria-hidden="true">&#8250;</span></button>
  <div class="center-head">
    <div style="min-width:0">
      <div style="display:flex;flex-wrap:wrap;align-items:center;gap:8px;margin-bottom:2px">
        {head_kind_badge}
        <span class="badge {bcls}">{label}</span>
        {head_lock_badge}
        {taint_badge}
        <span class="small muted tabular"><code class="copy-slug" title="Click to copy {slug}/{cid}" onclick="copyAutocrankRef(this, '{slug}/{cid}')">{slug}/{cid}</code> &middot; <code>{short_hash}</code> &middot; {lc}{pf_meta}</span>
      </div>
      <h1>{title}</h1>
    </div>
    {view_toggle}
  </div>
  <div id="sync-banner" class="sync-banner">
    <span>Workspace changed on disk while editing.</span>
    <button type="button" onclick="reloadPreservingScroll()">Reload</button>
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

    // ---------- Right Rail: Blockers (if any), Actions, Checks, Referee/Sign-off, Premises & Impact ----------
    let mut blocker_items: Vec<(bool, String)> = Vec::new();
    if st.statement_lock_broken {
        blocker_items.push((
            true,
            "Statement lock broken: statement was modified while locked. Revert or unlock below."
                .into(),
        ));
    }
    if st.state == EpistemicState::Falsified {
        blocker_items.push((
            true,
            "Card is falsified (failed check or FAIL referee verdict).".into(),
        ));
    } else if st.has_failed_check {
        blocker_items.push((true, "A bound check failed on the current revision.".into()));
    }
    if st.check_modified_since_referee {
        blocker_items.push((
            false,
            "Check script modified since last blind referee pass — re-audit check script.".into(),
        ));
    }
    if doc.frontmatter.kind == CardKind::Claim {
        if st.state == EpistemicState::Stale {
            blocker_items.push((
                false,
                "Edited since last verdict; rerun checks and referee.".into(),
            ));
        } else if st.state == EpistemicState::RefereeGap {
            blocker_items.push((
                false,
                "Referee flagged a gap on the current revision.".into(),
            ));
        } else if !st.referee_current && !st.human_current && st.state != EpistemicState::Falsified
        {
            blocker_items.push((false, "No referee pass on the current revision yet.".into()));
        }
    }
    for t in &st.taints {
        if t == "statement lock broken" {
            continue;
        }
        if let Some(rest) = t.strip_prefix("upstream ") {
            let dep_raw = rest.split_whitespace().next().unwrap_or("");
            let (dep_t, dep_c) = parse_card_ref(&td.slug, dep_raw);
            let dep_title = ws
                .threads
                .get(dep_t)
                .and_then(|ot| ot.claims.get(dep_c))
                .map_or(dep_raw, |c| c.frontmatter.title.as_str());
            let prefix = if dep_t != td.slug {
                format!("<code>{}/</code> ", escape_html(dep_t))
            } else {
                String::new()
            };
            blocker_items.push((
                false,
                format!(
                    r#"Upstream: {prefix}<a href="/t/{dt_slug}/c/{did}">{dt}</a> ({reason})"#,
                    dt_slug = escape_html(dep_t),
                    did = escape_html(dep_c),
                    dt = escape_html(dep_title),
                    reason = escape_html(
                        rest.trim_start_matches(dep_raw)
                            .trim()
                            .trim_matches(|c| c == '(' || c == ')')
                    )
                ),
            ));
        } else if let Some((prefix, ex_ref)) = t.split_once(" excerpt: ") {
            let (sid, ex_opt) = parse_source_ref(ex_ref);
            if prefix == "missing" {
                let href = if ws.library.index.sources.contains_key(sid) {
                    format!("/library/{}", escape_html(sid))
                } else {
                    "/library".to_string()
                };
                blocker_items.push((
                    true,
                    format!(
                        r#"Missing excerpt: <a href="{href}">{r}</a>"#,
                        r = escape_html(ex_ref)
                    ),
                ));
            } else if let Some(ex) = ex_opt {
                blocker_items.push((
                    false,
                    format!(
                        r#"{p} excerpt: <a href="/library/{s}/e/{e}">{r}</a> (verify against PDF)"#,
                        p = escape_html(prefix),
                        s = escape_html(sid),
                        e = escape_html(ex),
                        r = escape_html(ex_ref)
                    ),
                ));
            } else {
                blocker_items.push((false, escape_html(t)));
            }
        } else if let Some((prefix, sid)) = t.split_once(" source: ") {
            let href = if ws.library.index.sources.contains_key(sid) {
                format!("/library/{}", escape_html(sid))
            } else {
                format!("/t/{slug}/ledger")
            };
            blocker_items.push((
                false,
                format!(
                    r#"{p} source: <a href="{href}">{s}</a>"#,
                    p = escape_html(prefix),
                    s = escape_html(sid)
                ),
            ));
        } else {
            blocker_items.push((false, escape_html(t)));
        }
    }

    let blockers_block = if blocker_items.is_empty() {
        String::new()
    } else {
        let lis: String = blocker_items
            .iter()
            .map(|(is_err, html)| {
                format!(
                    r#"<li class="blocker-item{cls}">{html}</li>"#,
                    cls = if *is_err { " err" } else { "" }
                )
            })
            .collect();
        format!(
            r#"<div class="rail-block">
  <h2>Blockers</h2>
  <ul class="blocker-list">{lis}</ul>
</div>"#
        )
    };

    let mut actions_block = String::new();
    if !mode.is_read_only() {
        let lock_action_html = if st.statement_lock_broken {
            format!(
                r#"<div style="display:flex;gap:6px;margin-top:8px;padding-top:8px;border-top:1px solid var(--border)">
  <form method="post" action="/t/{slug}/c/{cid}/lock-statement" style="flex:1">
    <input type="hidden" name="csrf" value="{csrf}" />
    <input type="hidden" name="op" value="lock" />
    <button type="submit" style="width:100%">Re-lock statement</button>
  </form>
  <form method="post" action="/t/{slug}/c/{cid}/lock-statement">
    <input type="hidden" name="csrf" value="{csrf}" />
    <input type="hidden" name="op" value="unlock" />
    <button type="submit">Unlock</button>
  </form>
</div>"#,
                csrf = escape_html(csrf_token)
            )
        } else if st.statement_locked {
            format!(
                r#"<form method="post" action="/t/{slug}/c/{cid}/lock-statement" style="margin-top:8px;padding-top:8px;border-top:1px solid var(--border)">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="hidden" name="op" value="unlock" />
  <button type="submit" style="width:100%">Unlock statement</button>
</form>"#,
                csrf = escape_html(csrf_token)
            )
        } else {
            format!(
                r#"<form method="post" action="/t/{slug}/c/{cid}/lock-statement" style="margin-top:8px;padding-top:8px;border-top:1px solid var(--border)">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="hidden" name="op" value="lock" />
  <button type="submit" style="width:100%">Lock statement</button>
</form>"#,
                csrf = escape_html(csrf_token)
            )
        };
        let runnable = runnable_drivers(drivers);
        if !runnable.is_empty() {
            let mut ref_opts = String::new();
            let default_ref = ws.config.default_referee_driver.as_deref().unwrap_or("");
            for (name, cfg) in &runnable {
                let sel = if *name == default_ref {
                    " selected"
                } else {
                    ""
                };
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
  <div class="actions-sub">
    <button type="button" class="btn-link" onclick="copyRefereePrompt(this, '/t/{slug}/c/{cid}/referee-prompt')">Copy blind referee prompt</button>
  </div>
  <div class="small muted" style="margin-top:4px">Or run <code>/autocrank-referee</code> in Claude Code or Antigravity.</div>
  {lock_action_html}
</div>"#,
                csrf = escape_html(csrf_token)
            ));
        } else {
            actions_block.push_str(&format!(
                r#"<div class="rail-block">
  <h2>Actions</h2>
  <button type="button" class="primary" style="width:100%" onclick="copyRefereePrompt(this, '/t/{slug}/c/{cid}/referee-prompt')">Copy blind referee prompt</button>
  <div class="small muted" style="margin-top:6px">Or run <code>/autocrank-referee</code> in Claude Code or Antigravity.</div>
  {lock_action_html}
</div>"#
            ));
        }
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
    let precheck = run_referee_prechecks(ws, td, eval, cid_raw);
    if !precheck.blockers.is_empty() || !precheck.warnings.is_empty() {
        let mut items = String::new();
        for b in &precheck.blockers {
            items.push_str(&format!(
                r#"<li style="color:var(--error)"><strong>{}</strong>: {}</li>"#,
                escape_html(b.code),
                escape_html(&b.message)
            ));
        }
        for w in &precheck.warnings {
            items.push_str(&format!(
                r#"<li style="color:var(--warning)"><strong>{}</strong>: {}</li>"#,
                escape_html(w.code),
                escape_html(&w.message)
            ));
        }
        let alert_cls = if precheck.has_blockers() {
            "error"
        } else {
            "warning"
        };
        ref_html.push_str(&format!(
            r#"<details class="alert inline {alert_cls}" style="margin-bottom:8px"{open}>
  <summary style="cursor:pointer;font-weight:600">Pre-check: {nb} blocker(s), {nw} warning(s)</summary>
  <ul class="small" style="margin:6px 0 0 16px;padding:0">{items}</ul>
</details>"#,
            open = if precheck.has_blockers() { " open" } else { "" },
            nb = precheck.blockers.len(),
            nw = precheck.warnings.len(),
        ));
    }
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
        ref_html.push_str(
            r#"<div class="small muted" style="margin-bottom:8px">No referee record yet.</div>"#,
        );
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
</details>
<details style="margin-top:8px;padding-top:8px;border-top:1px solid var(--border)">
  <summary class="small muted" style="cursor:pointer">Lifecycle: <code>{lc}</code></summary>
  <form method="post" action="/t/{slug}/c/{cid}/lifecycle" style="display:flex;gap:6px;margin-top:6px">
    <input type="hidden" name="csrf" value="{csrf}" />
    <select name="lifecycle" aria-label="Claim lifecycle" style="flex:1;min-width:0">
      <option value="active"{lc_act}>active</option>
      <option value="parked"{lc_prk}>parked</option>
      <option value="superseded"{lc_sup}>superseded</option>
      <option value="abandoned"{lc_abn}>abandoned</option>
    </select>
    <button type="submit">Update</button>
  </form>
</details>"#,
            csrf = escape_html(csrf_token),
            h = escape_html(&st.short_hash),
            lc = doc.frontmatter.lifecycle,
            lc_act = if doc.frontmatter.lifecycle == Lifecycle::Active { " selected" } else { "" },
            lc_prk = if doc.frontmatter.lifecycle == Lifecycle::Parked { " selected" } else { "" },
            lc_sup = if doc.frontmatter.lifecycle == Lifecycle::Superseded { " selected" } else { "" },
            lc_abn = if doc.frontmatter.lifecycle == Lifecycle::Abandoned { " selected" } else { "" },
            ph = if override_warns.is_empty() {
                "Optional sign-off note"
            } else {
                "Override reason (required)"
            },
            req_attr = if override_warns.is_empty() {
                ""
            } else {
                "required"
            },
        ));
    }

    // Premises & Impact block: readable titles, inline KaTeX excerpts, modal-confirmed Unlink (zero inline × buttons)
    let mut deps_html = String::new();
    let csrf_esc = escape_html(csrf_token);
    let make_unlink_form = |field: &str, val: &str, kind_lbl: &str, display_lbl: &str| -> String {
        if mode.is_read_only() {
            return String::new();
        }
        format!(
            r#"<form method="post" action="/t/{slug}/c/{cid}/links" class="unlink-form" data-unlink-kind="{kind}" data-unlink-label="{disp}" style="display:inline">
  <input type="hidden" name="csrf" value="{csrf_esc}" />
  <input type="hidden" name="field" value="{field}" />
  <input type="hidden" name="value" value="{v}" />
  <input type="hidden" name="op" value="remove" />
  <button type="submit" class="btn-unlink">Unlink</button>
</form>"#,
            kind = escape_html(kind_lbl),
            disp = escape_html(display_lbl),
            v = escape_html(val),
        )
    };

    // 1. Upstream cards (local and cross-thread, by human title + derived badge)
    if !doc.frontmatter.deps.is_empty() {
        deps_html
            .push_str(r#"<div class="small muted" style="margin-bottom:4px">Upstream cards</div>"#);
        for d in &doc.frontmatter.deps {
            let (dep_t, dep_c) = parse_card_ref(&td.slug, d);
            if let (Some(dc), Some(dst)) = (ws.card(dep_t, dep_c), ws_eval.card(dep_t, dep_c)) {
                let disp_title = if dep_t != td.slug {
                    format!("{dep_t}: {}", dc.frontmatter.title)
                } else {
                    dc.frontmatter.title.clone()
                };
                let unlink = make_unlink_form("deps", d, "upstream card", &disp_title);
                let foot = if unlink.is_empty() {
                    String::new()
                } else {
                    format!(r#"<div class="premise-foot">{unlink}</div>"#)
                };
                let thread_prefix = if dep_t != td.slug {
                    format!(r#"<span class="scope-pill">{}/</span>"#, escape_html(dep_t))
                } else {
                    String::new()
                };
                let ktag = dc
                    .frontmatter
                    .kind
                    .short_badge()
                    .map(|b| format!(r#"<span class="kind-pill">{b}</span>"#))
                    .unwrap_or_default();
                deps_html.push_str(&format!(
                    r#"<div class="premise-item">
  <div class="link-row">
    <a href="/t/{dt}/c/{dc}" style="font-weight:500">{thread_prefix}{ktag}{title}</a>
    <span class="badge {bcls}">{lbl}</span>
  </div>
  {foot}
</div>"#,
                    dt = escape_html(dep_t),
                    dc = escape_html(dep_c),
                    title = escape_html(&dc.frontmatter.title),
                    bcls = badge_class(dst.tone),
                    lbl = escape_html(&dst.label),
                ));
            } else {
                let unlink = make_unlink_form("deps", d, "upstream card", d);
                let foot = if unlink.is_empty() {
                    String::new()
                } else {
                    format!(r#"<div class="premise-foot">{unlink}</div>"#)
                };
                deps_html.push_str(&format!(
                    r#"<div class="premise-item"><div class="link-row"><span style="color:var(--error)"><code>{}</code> (missing)</span></div>{foot}</div>"#,
                    escape_html(d)
                ));
            }
        }
    }

    // 2. Cited sources & inline expandable excerpts
    if !doc.frontmatter.sources.is_empty() {
        deps_html.push_str(r#"<div class="small muted" style="margin:10px 0 4px">Cited sources &amp; excerpts</div>"#);
        for raw_ref in &doc.frontmatter.sources {
            let (sid, ex_opt) = parse_source_ref(raw_ref);

            if let Some(ex) = ex_opt {
                if let Some(ex_doc) = ws.library.excerpts.get(sid).and_then(|m| m.get(ex)) {
                    let bcls = if ex_doc.frontmatter.status == ExcerptStatus::Verified {
                        "success"
                    } else {
                        "warning"
                    };
                    let ex_rendered = render_markdown_with_math(&ex_doc.body);
                    let src_cit = ws
                        .library
                        .index
                        .sources
                        .get(sid)
                        .map_or(sid, |s| s.citation.as_str());
                    let unlink = make_unlink_form(
                        "sources",
                        raw_ref,
                        "cited excerpt",
                        &ex_doc.frontmatter.title,
                    );
                    deps_html.push_str(&format!(
                        r#"<div class="premise-item">
  <div class="link-row">
    <a href="/library/{s}/e/{e}" style="font-weight:500">{t}</a>
    <span class="badge {bcls}">{st}</span>
  </div>
  <div class="small muted">{cit}</div>
  <details style="margin-top:4px">
    <summary class="small" style="cursor:pointer;color:var(--link)">Read excerpt inline</summary>
    <div class="excerpt-inline">{ex_rendered}
      <div class="conv-foot">
        <a href="/library/{s}/e/{e}">Open side-by-side PDF verifier &rarr;</a>
        {unlink}
      </div>
    </div>
  </details>
</div>"#,
                        s = escape_html(sid),
                        e = escape_html(ex),
                        t = escape_html(&ex_doc.frontmatter.title),
                        st = ex_doc.frontmatter.status.label(),
                        cit = escape_html(src_cit),
                    ));
                } else {
                    let unlink = make_unlink_form("sources", raw_ref, "cited excerpt", raw_ref);
                    let foot = if unlink.is_empty() {
                        String::new()
                    } else {
                        format!(r#"<div class="premise-foot">{unlink}</div>"#)
                    };
                    deps_html.push_str(&format!(
                        r#"<div class="premise-item"><div class="link-row"><span style="color:var(--error)"><code>{}</code> (missing excerpt)</span></div>{foot}</div>"#,
                        escape_html(raw_ref)
                    ));
                }
            } else if let Some(ls) = ws.library.index.sources.get(sid) {
                let bcls = if ls.provenance.is_tainted() {
                    "warning"
                } else {
                    "muted"
                };
                let unlink = make_unlink_form("sources", raw_ref, "cited source", &ls.citation);
                let foot = if unlink.is_empty() {
                    String::new()
                } else {
                    format!(r#"<div class="premise-foot">{unlink}</div>"#)
                };
                deps_html.push_str(&format!(
                    r#"<div class="premise-item">
  <div class="link-row">
    <a href="/library/{s}" style="font-weight:500">{cit}</a>
    <span class="badge {bcls}">{prov}</span>
  </div>
  {foot}
</div>"#,
                    s = escape_html(sid),
                    cit = escape_html(&ls.citation),
                    prov = ls.provenance.label(),
                ));
            } else if let Some(ts) = td.sources.sources.get(sid) {
                let bcls = if ts.provenance.is_tainted() {
                    "warning"
                } else {
                    "muted"
                };
                let unlink = make_unlink_form("sources", raw_ref, "cited source", &ts.citation);
                let foot = if unlink.is_empty() {
                    String::new()
                } else {
                    format!(r#"<div class="premise-foot">{unlink}</div>"#)
                };
                deps_html.push_str(&format!(
                    r#"<div class="premise-item">
  <div class="link-row">
    <a href="/t/{slug}/ledger" style="font-weight:500">{cit}</a>
    <span class="badge {bcls}">{prov}</span>
  </div>
  {foot}
</div>"#,
                    cit = escape_html(&ts.citation),
                    prov = ts.provenance.label(),
                ));
            } else {
                let unlink = make_unlink_form("sources", raw_ref, "cited source", raw_ref);
                let foot = if unlink.is_empty() {
                    String::new()
                } else {
                    format!(r#"<div class="premise-foot">{unlink}</div>"#)
                };
                deps_html.push_str(&format!(
                    r#"<div class="premise-item"><div class="link-row"><span style="color:var(--error)"><code>{}</code> (undefined)</span></div>{foot}</div>"#,
                    escape_html(raw_ref)
                ));
            }
        }
    }

    // 3. Conventions (thread-local + workspace shared; modal-confirmed Unlink inside expanded detail)
    if !doc.frontmatter.conventions.is_empty() {
        deps_html.push_str(
            r#"<div class="small muted" style="margin:12px 0 4px">Conventions</div><div class="conv-list">"#,
        );
        for k in &doc.frontmatter.conventions {
            let k_esc = escape_html(k);
            let unlink_form = make_unlink_form("conventions", k, "convention", k);
            if let Some((cv, is_shared)) = ws.resolve_convention(&td.slug, k) {
                let def_html = render_markdown_with_math(&cv.definition);
                let src_html = cv
                    .source_notation
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(|sn| {
                        format!(
                            r#"<div class="conv-src">Source: {}</div>"#,
                            render_markdown_with_math(sn.trim())
                        )
                    })
                    .unwrap_or_default();
                let scope_tag = if is_shared {
                    r#" <span class="scope-pill">shared</span>"#
                } else {
                    ""
                };
                let anchor = if is_shared {
                    format!("shared-conv-{k_esc}")
                } else {
                    format!("conv-{k_esc}")
                };
                deps_html.push_str(&format!(
                    r#"<details class="conv-row">
  <summary class="conv-summary">
    <span class="conv-sym">{sym}</span>
    <span class="conv-key">{k_esc}{scope_tag}</span>
  </summary>
  <div class="conv-detail">
    <div class="conv-def">{def_html}</div>
    {src_html}
    <div class="conv-foot">
      <a href="/t/{slug}/ledger#{anchor}">View in ledger &rarr;</a>
      {unlink_form}
    </div>
  </div>
</details>"#,
                    sym = escape_html(&cv.symbol),
                ));
            } else {
                deps_html.push_str(&format!(
                    r#"<details class="conv-row">
  <summary class="conv-summary" style="color:var(--error)">
    <span class="conv-sym"><code>{k_esc}</code></span>
    <span class="conv-key">undefined</span>
  </summary>
  <div class="conv-detail">
    <div class="small muted">Not declared in <code>conventions.toml</code>.</div>
    <div class="conv-foot">
      <a href="/t/{slug}/ledger">Open ledger &rarr;</a>
      {unlink_form}
    </div>
  </div>
</details>"#,
                ));
            }
        }
        deps_html.push_str("</div>");
    }

    // 4. Downstream impact across ALL threads (only shown when other cards depend on this one)
    let mut downstream: Vec<(&str, &str, &ClaimDoc)> = Vec::new();
    for (ot_slug, otd) in &ws.threads {
        for (oid, other) in &otd.claims {
            if other
                .frontmatter
                .deps
                .iter()
                .any(|x| parse_card_ref(ot_slug, x) == (td.slug.as_str(), cid_raw))
            {
                downstream.push((ot_slug.as_str(), oid.as_str(), other));
            }
        }
    }
    if !downstream.is_empty() {
        deps_html.push_str(
            r#"<div class="small muted" style="margin:10px 0 4px">Used by (staled on edit)</div>"#,
        );
        for (ot_slug, oid, odoc) in downstream {
            let prefix = if ot_slug != td.slug {
                format!(
                    r#"<span class="scope-pill">{}/</span>"#,
                    escape_html(ot_slug)
                )
            } else {
                String::new()
            };
            deps_html.push_str(&format!(
                r#"<div class="small" style="margin:3px 0"><a href="/t/{ot}/c/{o}">{prefix}{t}</a></div>"#,
                ot = escape_html(ot_slug),
                o = escape_html(oid),
                t = escape_html(&odoc.frontmatter.title),
            ));
        }
    }

    if deps_html.is_empty() {
        deps_html.push_str(r#"<div class="small muted">No linked premises yet.</div>"#);
    }

    // Single quiet `+ Link premise` picker (local + cross-thread cards, excerpts/sources, shared + thread conventions)
    if !mode.is_read_only() {
        let mut optgroups = String::new();
        let existing_deps: std::collections::BTreeSet<CardKey> = doc
            .frontmatter
            .deps
            .iter()
            .map(|raw| {
                let (dt, dc) = parse_card_ref(&td.slug, raw);
                CardKey::new(dt, dc)
            })
            .collect();
        let dep_opts: String = td
            .claims
            .iter()
            .filter(|(k, _)| {
                k.as_str() != cid_raw
                    && !existing_deps.contains(&CardKey::new(&td.slug, k.as_str()))
            })
            .map(|(k, c)| {
                format!(
                    r#"<option value="deps:{k}">{t}</option>"#,
                    k = escape_html(k),
                    t = escape_html(&c.frontmatter.title)
                )
            })
            .collect();
        if !dep_opts.is_empty() {
            optgroups.push_str(&format!(
                r#"<optgroup label="Upstream cards (this thread)">{dep_opts}</optgroup>"#
            ));
        }

        let mut xdep_opts = String::new();
        for (ot_slug, otd) in &ws.threads {
            if ot_slug == &td.slug {
                continue;
            }
            for (ok, oc) in &otd.claims {
                if !existing_deps.contains(&CardKey::new(ot_slug.as_str(), ok.as_str())) {
                    xdep_opts.push_str(&format!(
                        r#"<option value="deps:{ot}/{ok}">{ot}: {t}</option>"#,
                        ot = escape_html(ot_slug),
                        ok = escape_html(ok),
                        t = escape_html(&oc.frontmatter.title)
                    ));
                }
            }
        }
        if !xdep_opts.is_empty() {
            optgroups.push_str(&format!(
                r#"<optgroup label="Upstream cards (other threads)">{xdep_opts}</optgroup>"#
            ));
        }

        let mut src_opts = String::new();
        for (sid, s) in &td.sources.sources {
            if !doc.frontmatter.sources.contains(sid) {
                src_opts.push_str(&format!(
                    r#"<option value="sources:{sid}">{sid} — {cit}</option>"#,
                    sid = escape_html(sid),
                    cit = escape_html(&s.citation)
                ));
            }
        }
        for (sid, ls) in &ws.library.index.sources {
            if let Some(ex_map) = ws.library.excerpts.get(sid) {
                for (ex, ex_doc) in ex_map {
                    let full = format!("{sid}#{ex}");
                    if !doc.frontmatter.sources.contains(&full) {
                        src_opts.push_str(&format!(
                            r#"<option value="sources:{full}">{full} — {t}</option>"#,
                            full = escape_html(&full),
                            t = escape_html(&ex_doc.frontmatter.title)
                        ));
                    }
                }
            }
            if !doc.frontmatter.sources.contains(sid) && !td.sources.sources.contains_key(sid) {
                src_opts.push_str(&format!(
                    r#"<option value="sources:{sid}">{sid} — {cit}</option>"#,
                    sid = escape_html(sid),
                    cit = escape_html(&ls.citation)
                ));
            }
        }
        if !src_opts.is_empty() {
            optgroups.push_str(&format!(
                r#"<optgroup label="Excerpts &amp; sources">{src_opts}</optgroup>"#
            ));
        }

        let conv_opts: String = ws
            .effective_conventions(&td.slug)
            .into_iter()
            .filter(|(k, _)| !doc.frontmatter.conventions.contains(k))
            .map(|(k, (_, is_shared, _))| {
                let lbl = if is_shared {
                    format!("{k} [shared]")
                } else {
                    k.clone()
                };
                format!(
                    r#"<option value="conventions:{k}">{lbl}</option>"#,
                    k = escape_html(&k),
                    lbl = escape_html(&lbl)
                )
            })
            .collect();
        if !conv_opts.is_empty() {
            optgroups.push_str(&format!(
                r#"<optgroup label="Conventions">{conv_opts}</optgroup>"#
            ));
        }

        if !optgroups.is_empty() {
            deps_html.push_str(&format!(
                r#"<details style="margin-top:10px">
  <summary class="small" style="cursor:pointer;color:var(--link)">+ Link premise</summary>
  <form method="post" action="/t/{slug}/c/{cid}/links" class="inline-picker">
    <input type="hidden" name="csrf" value="{csrf_esc}" />
    <input type="hidden" name="op" value="add" />
    <select name="packed" aria-label="Link premise">{optgroups}</select>
    <button type="submit">Add</button>
  </form>
</details>"#
            ));
        }
    }

    let right_rail = format!(
        r#"<aside class="right-rail">
  {blockers_block}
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
    <h2>Premises &amp; impact</h2>
    {deps_html}
  </div>
</aside>"#
    );

    let body_inner =
        format!(r#"<div class="shell-3col">{left_rail}{center_pane}{right_rail}</div>"#);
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
