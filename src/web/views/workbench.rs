use super::shell::{
    AccessMode, PageChrome, badge_class, card_kind_code, page_shell, render_left_rail,
    render_status_chip,
};
use crate::audit::{FamilyCoverage, summarize_card_referee_audit};
use crate::drivers::{DriverConfig, DriversFile, runnable_drivers};
use crate::library::parse_source_ref;
use crate::markdown::{escape_html, render_markdown_in_workspace};
use crate::merkle::{
    CardKey, WorkspaceEvaluation, current_check_file_hashes, is_check_receipt_current_for_state,
    parse_card_ref, sha256_bytes,
};
use crate::model::*;
use crate::prechecks::run_referee_prechecks;
use crate::workspace::{ThreadData, Workspace};
use std::collections::{BTreeMap, BTreeSet};

#[derive(serde::Serialize)]
pub struct ClaimPanes {
    pub title: String,
    pub thread: String,
    pub card_id: String,
    pub center_html: String,
    pub right_html: String,
}

/// Renders only the inner HTML for `#wb-center` and `#wb-right` so full SSR and
/// in-place partial card swaps share one single rendering path.
#[expect(
    clippy::too_many_arguments,
    reason = "workbench SSR pane renderer; consolidate into view context struct in P2-21"
)]
#[expect(
    clippy::too_many_lines,
    reason = "legacy view monolith; split into pane builders and assets/js in P2-21"
)]
pub fn render_claim_panes(
    ws: &Workspace,
    td: &ThreadData,
    ws_eval: &WorkspaceEvaluation,
    drivers: &DriversFile,
    cid_raw: &str,
    flash: Option<&str>,
    err_flash: Option<&str>,
    active_job: Option<(&str, bool)>,
    mode: AccessMode,
    csrf_token: &str,
) -> ClaimPanes {
    let eval = &ws_eval.threads[&td.slug];
    let doc = &td.claims[cid_raw];
    let st = &eval.states[cid_raw];
    let ev = td.evidence.get(cid_raw);
    let slug = escape_html(&td.slug);
    let cid = escape_html(cid_raw);
    let raw_sha = sha256_bytes(doc.raw_text.as_bytes());
    let rendered_body = render_markdown_in_workspace(&doc.body, ws, &td.slug);

    let mut diags_html = String::new();
    if !eval.diagnostics.is_empty() {
        diags_html
            .push_str(r#"<div class="alert warning"><strong>Workspace diagnostics:</strong> "#);
        diags_html.push_str(&escape_html(&eval.diagnostics.join(" | ")));
        diags_html.push_str("</div>");
    }

    let mut flash_html = String::new();
    if let Some(m) = flash {
        flash_html.push_str(&format!(
            r#"<div class="alert success">{}</div>"#,
            escape_html(m)
        ));
    }
    if let Some(e) = err_flash {
        flash_html.push_str(&format!(
            r#"<div class="alert error">{}</div>"#,
            escape_html(e)
        ));
    }

    let job_stream_html = if let Some((jid, auto_refresh)) = active_job {
        let jid_esc = escape_html(&jid.replace(['\r', '\n'], " "));
        let stream_url_js = crate::web::state::json_for_script(&format!(
            "/api/jobs/{}/stream",
            crate::web::state::percent_encode_query(jid)
        ));
        let card_url_js = crate::web::state::json_for_script(&format!(
            "/t/{}/c/{}",
            crate::web::state::percent_encode_query(&td.slug),
            crate::web::state::percent_encode_query(cid_raw)
        ));
        let auto_refresh_js = if auto_refresh { "true" } else { "false" };
        format!(
            r#"<div style="flex:0 0 auto;border-bottom:1px solid var(--border);background:var(--surface)">
  <div class="col-bar">
    <span>Live job stream (<code>{jid_esc}</code>)</span>
    <span style="display:inline-flex;align-items:center;gap:10px">
      <span id="job-live-status">Running...</span>
      <a id="job-live-refresh" class="btn ctrl-sm" href="/t/{slug}/c/{cid}" hidden>Refresh card</a>
    </span>
  </div>
  <pre id="job-live-log" class="log-out" style="min-height:80px;max-height:220px"></pre>
</div>
<script>
  (function () {{
    var pre = document.getElementById("job-live-log");
    var st = document.getElementById("job-live-status");
    var refBtn = document.getElementById("job-live-refresh");
    var autoRefresh = {auto_refresh_js};
    var es = new EventSource({stream_url_js});
    window.__autocrankJobES = es;
    es.onmessage = function (e) {{
      pre.textContent += e.data + "\n";
      pre.scrollTop = pre.scrollHeight;
      if (e.data.indexOf("[done]") === 0) {{
        es.close();
        if (refBtn) refBtn.hidden = false;
        if (autoRefresh) {{
          st.textContent = "Finished — refreshing...";
          setTimeout(function () {{ window.location = {card_url_js}; }}, 800);
        }} else {{
          st.textContent = "Finished";
        }}
      }} else if (e.data.indexOf("[error]") === 0) {{
        st.textContent = "Failed";
        if (refBtn) refBtn.hidden = false;
        es.close();
      }}
    }};
    es.onerror = function () {{
      es.close();
      if (st && st.textContent === "Running...") st.textContent = "Stream closed";
      if (refBtn) refBtn.hidden = false;
    }};
  }})();
</script>"#
        )
    } else {
        String::new()
    };

    // Opt-in PDF drawer (for explicit pdf_file or proof_file .tex/.typ, stripping any `#label` fragment)
    let pf_phys: Option<&str> = doc
        .frontmatter
        .proof_file
        .as_deref()
        .map(|pf| crate::proof_file::proof_file_path_str(Some(&td.dir), pf));
    let pdf_rel: Option<String> = doc.frontmatter.pdf_file.clone().or_else(|| {
        pf_phys.map(|pf| {
            std::path::Path::new(pf)
                .with_extension("pdf")
                .to_string_lossy()
                .to_string()
        })
    });
    let tex_source: Option<String> = pf_phys
        .filter(|pf| {
            std::path::Path::new(pf)
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("tex") || e.eq_ignore_ascii_case("typ"))
        })
        .map(|s| s.to_string());

    let pdf_drawer = if let Some(ref prel) = pdf_rel {
        let prel_esc = escape_html(prel);
        let compile_btn = if !mode.is_read_only() {
            if let Some(ref ts) = tex_source {
                let vals_json =
                    serde_json::to_string(&serde_json::json!({ "source": ts })).unwrap_or_default();
                let vals_esc = escape_html(&vals_json);
                format!(
                    r##"<button type="button" hx-post="/t/{slug}/compile-pdf" hx-vals="{vals_esc}" hx-target="#pdf-compile-msg">Compile TeX / Typst</button>"##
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
  <iframe class="pdf-frame" src="/t/{slug}/pdf/{prel_esc}#navpanes=0&amp;pagemode=none" title="PDF preview"></iframe>
</details>"#
        )
    } else {
        String::new()
    };

    let glyph = crate::graph::card_status_glyph(st);
    let head_kind_code = card_kind_code(doc.frontmatter.kind);
    let head_status_chip = render_status_chip(glyph.tone, glyph.header_code, glyph.human_verified);
    let direct_uses = crate::graph::count_direct_card_uses(ws, &td.slug, cid_raw);
    let (tele_left, tele_right, _, tele_right_tone) = crate::graph::card_slot_telemetry(
        td,
        doc,
        st,
        ev,
        direct_uses,
        usize::from(st.statement_lock_broken)
            + usize::from(
                st.has_failed_check
                    || matches!(
                        st.state,
                        EpistemicState::Falsified
                            | EpistemicState::RefereeGap
                            | EpistemicState::RefereeAbstain
                            | EpistemicState::Cycle
                    ),
            ),
    );
    let head_lock_meta = if st.statement_lock_broken {
        r#"<span class="meta-sep">|</span><span class="mono t-err" style="font-weight:600">LOCK! broken</span>"#
    } else if st.statement_locked {
        r#"<span class="meta-sep">|</span><span class="mono t-sub">Statement locked</span>"#
    } else {
        ""
    };
    let head_flag_meta = if st.taint_entries.is_empty() {
        String::new()
    } else {
        let mut suspect_n = 0usize;
        let mut broken_n = 0usize;
        let mut gap_n = 0usize;
        let mut formal_n = 0usize;
        let mut upstream_n = 0usize;
        let mut signoff_n = 0usize;
        let mut caveat_n = 0usize;
        for te in &st.taint_entries {
            match te.category {
                TaintCategory::SuspectSource => suspect_n += 1,
                TaintCategory::HumanSignoff => signoff_n += 1,
                TaintCategory::Caveat => caveat_n += 1,
                TaintCategory::Structural => {
                    if !te.direct {
                        upstream_n += 1;
                    } else {
                        match te.kind {
                            TaintKind::OpenRefereeGap => gap_n += 1,
                            TaintKind::MissingFormalCheck => formal_n += 1,
                            TaintKind::BrokenProofFile
                            | TaintKind::BrokenReference
                            | TaintKind::DeadDep
                            | TaintKind::DuplicateCheckId
                            | TaintKind::CorruptEvidence => broken_n += 1,
                            TaintKind::StatementLockBroken
                            | TaintKind::DependencyCycle
                            | TaintKind::FormalCheckModified
                            | TaintKind::AbstainSignoffNoteRequired => {}
                            _ => upstream_n += 1,
                        }
                    }
                }
            }
        }
        let mut parts: Vec<String> = Vec::new();
        if suspect_n > 0 {
            parts.push(format!("{suspect_n} suspect"));
        }
        if broken_n > 0 {
            parts.push(if broken_n == 1 {
                "1 broken ref".to_string()
            } else {
                format!("{broken_n} broken refs")
            });
        }
        if gap_n > 0 {
            parts.push(format!("{gap_n} open gap"));
        }
        if formal_n > 0 {
            parts.push("missing Lean".to_string());
        }
        if upstream_n > 0 {
            parts.push(format!("{upstream_n} upstream"));
        }
        if signoff_n > 0 {
            parts.push(format!("{signoff_n} sign-off"));
        }
        if caveat_n > 0 {
            parts.push(if caveat_n == 1 {
                "1 source caveat".to_string()
            } else {
                format!("{caveat_n} source caveats")
            });
        }
        if parts.is_empty() {
            String::new()
        } else {
            let tone_cls = if suspect_n > 0 || broken_n > 0 || gap_n > 0 {
                "t-err"
            } else {
                "t-warn"
            };
            format!(
                r#"<span class="meta-sep">|</span><span class="mono {tone_cls}">{}</span>"#,
                escape_html(&parts.join(" · "))
            )
        }
    };
    let head_tele_right = if tele_right.is_empty() {
        String::new()
    } else {
        format!(
            r#" &middot; <span class="{tele_right_tone}">{}</span>"#,
            escape_html(&tele_right)
        )
    };

    let bound_lean_files = crate::lean::card_bound_lean_files(ws, &td.slug, cid_raw);
    let has_lean_pane = !bound_lean_files.is_empty();
    let mut lean_file_idx_by_canon: BTreeMap<std::path::PathBuf, usize> = BTreeMap::new();
    let mut lean_target_line_by_check: BTreeMap<String, usize> = BTreeMap::new();
    let lean_col = if has_lean_pane {
        const MAX_LEAN_VIEW_BYTES: usize = 256 * 1024;
        let decl_index = crate::lean::LeanDeclIndex::build(ws);
        let advisories =
            crate::lean::collect_card_lean_advisories(ws, &decl_index, &td.slug, cid_raw);
        let mut file_opts = String::new();
        let mut panels_html = String::new();
        let mut any_target_line = false;

        for (idx, (rel_path, abs_path, mod_opt)) in bound_lean_files.iter().enumerate() {
            let canon_key = abs_path.canonicalize().unwrap_or_else(|_| abs_path.clone());
            lean_file_idx_by_canon.insert(canon_key.clone(), idx);
            file_opts.push_str(&format!(
                r#"<option value="{idx}">{p}</option>"#,
                p = escape_html(rel_path)
            ));

            let raw_opt = std::fs::read_to_string(abs_path).ok();
            let decls = raw_opt
                .as_deref()
                .map(crate::lean::extract_lean_declarations)
                .unwrap_or_default();

            // Collect targets/decls tied to this file from FormalProof checks + frontmatter.lean_decls
            let mut file_targets: Vec<(String, Option<usize>)> = Vec::new();
            let mut seen_t: BTreeSet<String> = BTreeSet::new();
            let mut matching_checks: Vec<&CheckSpec> = Vec::new();
            for ch in &doc.frontmatter.checks {
                if ch.kind == CheckKind::FormalProof
                    && let Ok(p) = crate::workspace::safe_join(&td.dir, &ch.path)
                    && p.canonicalize().unwrap_or(p) == canon_key
                {
                    matching_checks.push(ch);
                    if let Some(ref t) = ch.target {
                        let ln = crate::lean::find_decl_line(&decls, t);
                        if let Some(l) = ln {
                            lean_target_line_by_check.insert(ch.id.clone(), l);
                        }
                        if seen_t.insert(t.clone()) {
                            file_targets.push((t.clone(), ln));
                        }
                    }
                }
            }
            let is_primary_lean_file = doc
                .frontmatter
                .lean_file
                .as_deref()
                .and_then(|lf| crate::workspace::safe_join(&td.dir, lf).ok())
                .is_some_and(|p| p.canonicalize().unwrap_or(p) == canon_key)
                || idx == 0;
            if is_primary_lean_file {
                for ld in &doc.frontmatter.lean_decls {
                    if seen_t.insert(ld.clone()) {
                        let ln = crate::lean::find_decl_line(&decls, ld);
                        file_targets.push((ld.clone(), ln));
                    }
                }
            }

            let target_lines: BTreeSet<usize> =
                file_targets.iter().filter_map(|(_, l)| *l).collect();
            let first_target_line = file_targets.iter().find_map(|(_, l)| *l).unwrap_or(0);
            if first_target_line > 0 {
                any_target_line = true;
            }

            let mut meta_parts: Vec<String> = Vec::new();
            for (t_name, ln_opt) in &file_targets {
                if let Some(ln) = ln_opt {
                    meta_parts.push(format!(
                        r#"<button type="button" class="btn-link" onclick="jumpToLeanLine({idx}, {ln})"><code>{t}</code> (L{ln})</button>"#,
                        t = escape_html(t_name),
                    ));
                } else {
                    meta_parts.push(format!(r#"<code>{}</code>"#, escape_html(t_name)));
                }
            }
            for ch in &matching_checks {
                let rec = ev.and_then(|e| e.checks.get(&ch.id));
                let (cls, lbl) = match rec {
                    None => ("muted", "Unrun"),
                    Some(r) if !is_check_receipt_current_for_state(td, ch, r, st) => (
                        "warning",
                        if r.passed {
                            "Stale (pass)"
                        } else {
                            "Stale (fail)"
                        },
                    ),
                    Some(r) if r.passed => ("success", "PASS"),
                    Some(_) => ("error", "FAIL"),
                };
                let ax_tag = rec
                    .and_then(|r| r.lean_axioms.as_ref())
                    .map(|ax| {
                        let non_std = ax.iter().any(|a| {
                            !matches!(a.as_str(), "propext" | "Classical.choice" | "Quot.sound")
                        });
                        if non_std {
                            format!(
                                r#" · <span class="t-err">axioms: {}</span>"#,
                                escape_html(&ax.join(", "))
                            )
                        } else {
                            " · 0 custom axioms".to_string()
                        }
                    })
                    .unwrap_or_default();
                meta_parts.push(format!(
                    r#"<span class="rr-status-inline {cls}"><span class="rr-dot {cls}"></span>{lbl}</span>{ax_tag}"#
                ));
            }
            let meta_strip = if meta_parts.is_empty() {
                String::new()
            } else {
                format!(
                    r#"<div class="lean-meta-strip">{}</div>"#,
                    meta_parts.join(r#"<span class="meta-sep">|</span>"#)
                )
            };

            let closure = crate::lean::resolve_local_lean_imports(
                &ws.root,
                &td.dir,
                abs_path,
                mod_opt.as_deref(),
            );
            let show_advisories = idx == 0 && !advisories.is_empty();
            let imports_bar = if !closure.imports.is_empty() || show_advisories {
                let mut list_items = String::new();
                for imp_rel in closure.imports.keys() {
                    let owners_html = decl_index
                        .by_file
                        .get(imp_rel)
                        .map(|rows| {
                            let mut seen_cards: BTreeSet<(String, String)> = BTreeSet::new();
                            let mut links = Vec::new();
                            for (_, owner) in rows {
                                if seen_cards.insert((owner.thread.clone(), owner.card_id.clone()))
                                {
                                    links.push(format!(
                                        r#"<a href="/t/{ot}/c/{oc}">{ot}/{oc}</a>"#,
                                        ot = escape_html(&owner.thread),
                                        oc = escape_html(&owner.card_id),
                                    ));
                                }
                            }
                            if links.is_empty() {
                                String::new()
                            } else {
                                format!(" &rarr; {}", links.join(", "))
                            }
                        })
                        .unwrap_or_default();
                    list_items.push_str(&format!(
                        r#"<li><code>{}</code>{owners_html}</li>"#,
                        escape_html(imp_rel)
                    ));
                }
                if closure.truncated {
                    list_items
                        .push_str(r#"<li class="t-warn">Import scan reached 256-file cap.</li>"#);
                }
                if show_advisories {
                    for adv in &advisories {
                        list_items.push_str(&format!(
                            r#"<li class="t-warn"><strong>{}</strong>: {}</li>"#,
                            escape_html(adv.code),
                            escape_html(&adv.message),
                        ));
                    }
                }
                let mut sum_parts = Vec::new();
                if !closure.imports.is_empty() {
                    sum_parts.push(format!("Local imports ({})", closure.imports.len()));
                }
                if show_advisories {
                    sum_parts.push(format!("{} advisory", advisories.len()));
                }
                format!(
                    r#"<details class="lean-imports-bar"><summary>{}</summary><ul class="lean-imports-list">{list_items}</ul></details>"#,
                    sum_parts.join(" &middot; ")
                )
            } else {
                String::new()
            };

            let code_html = match raw_opt {
                None => format!(
                    r#"<div class="small t-err" style="padding:14px">Bound Lean file <code>{}</code> was not found on disk.</div>"#,
                    escape_html(rel_path)
                ),
                Some(raw) => {
                    let (shown, truncated) = if raw.len() > MAX_LEAN_VIEW_BYTES {
                        let mut cut = MAX_LEAN_VIEW_BYTES;
                        while cut > 0 && !raw.is_char_boundary(cut) {
                            cut -= 1;
                        }
                        (&raw[..cut], true)
                    } else {
                        (raw.as_str(), false)
                    };
                    let mut lines_buf = String::with_capacity(shown.len() + 512);
                    for (z, line) in shown.lines().enumerate() {
                        let lno = z + 1;
                        let tgt_cls = if target_lines.contains(&lno) {
                            " is-target"
                        } else {
                            ""
                        };
                        lines_buf.push_str(&format!(
                            r#"<span class="lean-line{tgt_cls}" data-lean-line="{lno}"><span class="lean-ln">{lno}</span>{}</span>"#,
                            escape_html(line)
                        ));
                        lines_buf.push('\n');
                    }
                    let trunc_note = if truncated {
                        r#"<div class="small muted" style="padding:8px 14px">Display capped at 256 KB (full file is still verified on disk).</div>"#
                    } else {
                        ""
                    };
                    format!(r#"<pre class="lean-code"><code>{lines_buf}</code></pre>{trunc_note}"#)
                }
            };

            let hidden_attr = if idx == 0 { "" } else { " hidden" };
            panels_html.push_str(&format!(
                r#"<div class="lean-file-panel" data-lean-file-idx="{idx}" data-target-line="{first_target_line}"{hidden_attr}>
  {meta_strip}{imports_bar}
  <div class="lean-code-wrap">{code_html}</div>
</div>"#
            ));
        }

        let header_left = if bound_lean_files.len() > 1 {
            format!(
                r#"<select id="wb-lean-file-sel" class="lean-file-sel" aria-label="Bound Lean file" onchange="selectLeanFile(this.value)">{file_opts}</select>"#
            )
        } else {
            format!(r#"<code>{}</code>"#, escape_html(&bound_lean_files[0].0))
        };
        let jump_btn = if any_target_line {
            r#"<button type="button" class="rr-btn-compact" onclick="jumpToLeanTarget()">Jump to target</button>"#
        } else {
            ""
        };
        format!(
            r#"<div class="ws-lean-col">
  <div class="col-bar">
    <span>{header_left}</span>
    {jump_btn}
  </div>
  {panels_html}
</div>"#
        )
    } else {
        String::new()
    };

    let lean_mode_btn = if has_lean_pane {
        if mode.is_read_only() {
            r#"
    <button type="button" data-mode-btn="lean" onclick="setViewMode('lean', false)">Lean</button>"#
        } else {
            r#"
    <button type="button" data-mode-btn="lean" onclick="setViewMode('lean')">Lean</button>"#
        }
    } else {
        ""
    };

    let view_toggle = if mode.is_static_export() {
        if has_lean_pane {
            format!(
                r##"<div class="head-controls">
  <div class="seg" aria-label="View mode">
    <button type="button" data-mode-btn="preview" class="active" onclick="setViewMode('preview', false)">Preview</button>{lean_mode_btn}
  </div>
</div>"##
            )
        } else {
            String::new()
        }
    } else if mode.is_read_only() {
        format!(
            r##"<div class="head-controls">
  <div class="seg" aria-label="View mode">
    <button type="button" data-mode-btn="preview" class="active" onclick="setViewMode('preview', false)">Preview</button>{lean_mode_btn}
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
    <button type="button" data-mode-btn="edit" onclick="setViewMode('edit')">Edit</button>{lean_mode_btn}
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
  {lean_col}
</div>"#
        )
    } else {
        format!(
            r##"<div id="split-ws" class="split-workspace" data-view-mode="split">
  <form method="post" action="/t/{slug}/c/{cid}/save" class="ws-editor-col">
    <input type="hidden" name="csrf" value="{csrf}" />
    <input type="hidden" name="expected_sha256" value="{raw_sha}" />
    <div class="col-bar">
      <span><code>cards/{cid}.md</code> (Ctrl/Cmd+S to save)</span>
      <button type="submit" class="primary">Save</button>
    </div>
    <textarea name="raw_text" class="code-ed" spellcheck="false"
      hx-post="/t/{slug}/api/preview"
      hx-trigger="keyup changed delay:250ms"
      hx-target="#live-preview-wrap"
      hx-swap="innerHTML">{raw_esc}</textarea>
  </form>
  <div class="ws-preview-col">
    <div id="live-preview-wrap">
      <div class="prose">{rendered_body}</div>
    </div>
  </div>
  <div class="ws-diff-col">
    <div id="claim-diff-body" class="muted small">Click Diff to load git changes...</div>
  </div>
  {lean_col}
</div>"##,
            csrf = escape_html(csrf_token),
            raw_sha = raw_sha,
            raw_esc = escape_html(&doc.raw_text),
            rendered_body = rendered_body,
        )
    };

    let revisit_strip = if doc.frontmatter.kind == CardKind::DeadEnd {
        doc.frontmatter
            .revisit_when
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(|r| {
                format!(
                    r#"<div class="dead-revisit-strip"><span class="mono t-mute">REVISIT WHEN</span><span>{}</span></div>"#,
                    escape_html(r)
                )
            })
            .unwrap_or_default()
    } else {
        String::new()
    };

    let center_html = format!(
        r#"  <div class="center-head st-{hdr_tone}">
    <div class="center-head-row">
      <h1>{title}</h1>
      {view_toggle}
    </div>
    <div class="center-meta-strip">
      <span class="c-kind{dead_kind_cls}">{head_kind_code}</span>
      <span class="meta-sep">|</span>
      <span title="{label}">{head_status_chip}</span>
      <span class="meta-sep">|</span>
      <span class="mono t-mute">{tele_left_esc}{head_tele_right}</span>
      <span class="meta-sep">|</span>
      <span class="mono t-sub"><code class="copy-slug" title="Click to copy {slug}/{cid}" data-copy-ref="{slug}/{cid}">{slug}/{cid}</code> &middot; <code>{short_hash}</code> &middot; {lc}{pf_meta}</span>
      {head_flag_meta}{head_lock_meta}
    </div>
  </div>
  <div id="sync-banner" class="sync-banner">
    <span>Workspace changed on disk while editing.</span>
    <button type="button" onclick="reloadPreservingScroll()">Reload</button>
  </div>
  {revisit_strip}
  {diags_html}
  {flash_html}
  {job_stream_html}
  {pdf_drawer}
  <div class="center-body">{split_area}</div>"#,
        hdr_tone = glyph.tone,
        dead_kind_cls = if doc.frontmatter.kind == CardKind::DeadEnd {
            " is-dead"
        } else {
            ""
        },
        label = escape_html(&st.label),
        tele_left_esc = escape_html(&tele_left),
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
    let ref_rec = ev.and_then(|e| e.referee.as_ref());
    let unchanged_ref_blocked = st.referee_current
        && !st.check_modified_since_referee
        && matches!(
            st.state,
            EpistemicState::RefereeGap | EpistemicState::RefereeAbstain | EpistemicState::Falsified
        );
    if st.state == EpistemicState::Falsified {
        if st.referee_current
            && let Some(r) = ref_rec
            && r.verdict == RefereeVerdict::Fail
        {
            let detail = r
                .lead_finding(160)
                .map(|l| escape_html(&l))
                .unwrap_or_else(|| "blind referee returned FAIL on the current revision.".into());
            blocker_items.push((
                true,
                format!(
                    r#"<strong>Referee FAIL:</strong> {detail} <button type="button" class="rr-jump-link" onclick="jumpToRefereeReport()">Full report &darr;</button>"#
                ),
            ));
        } else {
            blocker_items.push((
                true,
                "Card is falsified (failed check or FAIL referee verdict).".into(),
            ));
        }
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
            match ref_rec {
                Some(r) if r.is_precheck() => {
                    let detail = r
                        .lead_finding(160)
                        .map(|l| escape_html(&l))
                        .unwrap_or_else(|| "deterministic pre-check blocked this card.".into());
                    blocker_items.push((
                        false,
                        format!(
                            r#"<strong>Pre-check blocked:</strong> {detail} <button type="button" class="rr-jump-link" onclick="jumpToRefereeReport()">Details &darr;</button><div class="rr-blocker-cue">Fix the pre-check issue in this card before running a blind referee.</div>"#
                        ),
                    ));
                }
                Some(r) => {
                    let detail = r
                        .lead_finding(160)
                        .map(|l| escape_html(&l))
                        .unwrap_or_else(|| "referee flagged a gap on the current revision.".into());
                    blocker_items.push((
                        false,
                        format!(
                            r#"<strong>Referee gap:</strong> {detail} <button type="button" class="rr-jump-link" onclick="jumpToRefereeReport()">Full report &darr;</button><div class="rr-blocker-cue">Expand <code>## Proof</code>, split a helper lemma into <code>deps</code>, pin a verified <code>#excerpt</code>, or waive via human sign-off.</div>"#
                        ),
                    ));
                }
                None => {
                    blocker_items.push((
                        false,
                        r#"<strong>Referee gap:</strong> Open gap on the current revision.<div class="rr-blocker-cue">Expand <code>## Proof</code>, split a helper lemma into <code>deps</code>, or pin a verified <code>#excerpt</code> before re-running.</div>"#.into(),
                    ));
                }
            }
        } else if st.state == EpistemicState::RefereeAbstain {
            let detail = ref_rec
                .and_then(|r| r.lead_finding(160))
                .map(|l| escape_html(&l))
                .unwrap_or_else(|| {
                    "referee abstained because the claim could not be verified from the packet alone."
                        .into()
                });
            blocker_items.push((
                false,
                format!(
                    r#"<strong>Referee ABSTAIN:</strong> {detail} <button type="button" class="rr-jump-link" onclick="jumpToRefereeReport()">Full report &darr;</button><div class="rr-blocker-cue">Add missing context/definitions/checks, or verify directly with a written human sign-off note.</div>"#
                ),
            ));
        } else if !st.referee_current && !st.human_current && st.state != EpistemicState::Falsified
        {
            blocker_items.push((false, "No referee pass on the current revision yet.".into()));
        }
    }
    let mut signoff_items: Vec<String> = Vec::new();
    let mut caveat_items: Vec<String> = Vec::new();
    for entry in &st.taint_entries {
        if entry.kind == TaintKind::StatementLockBroken {
            continue;
        }
        let html = if let Some((ref sid, ref ex)) = entry.excerpt_ref {
            let ex_ref = format!("{sid}#{ex}");
            let via_tag = if !entry.direct {
                entry
                    .origin
                    .as_deref()
                    .map(|o| {
                        format!(
                            r#" <span class="muted">(via <code>{}</code>)</span>"#,
                            escape_html(o)
                        )
                    })
                    .unwrap_or_default()
            } else {
                String::new()
            };
            let lib_t_q = if mode.is_static_export() {
                String::new()
            } else {
                format!("?t={slug}")
            };
            if entry.category == TaintCategory::Structural {
                let href = if ws.library.index.sources.contains_key(sid.as_str()) {
                    format!("/library/{}{lib_t_q}", escape_html(sid))
                } else {
                    format!("/library{lib_t_q}")
                };
                format!(
                    r#"Missing excerpt: <a href="{href}">{r}</a>{via_tag}"#,
                    r = escape_html(&ex_ref)
                )
            } else if entry.category == TaintCategory::SuspectSource {
                format!(
                    r#"<strong>Suspect excerpt:</strong> <a href="/library/{s}/e/{e}{lib_t_q}">{r}</a>{via_tag}"#,
                    s = escape_html(sid),
                    e = escape_html(ex),
                    r = escape_html(&ex_ref)
                )
            } else {
                let kind_lbl = match ws.library.effective_excerpt_status(sid, ex) {
                    crate::library::EffectiveExcerptStatus::UnreadableReceipt => {
                        "Invalid excerpt receipt"
                    }
                    crate::library::EffectiveExcerptStatus::ModifiedAfterVerify => {
                        "Modified excerpt"
                    }
                    crate::library::EffectiveExcerptStatus::MissingReceipt => "Unreceipted excerpt",
                    crate::library::EffectiveExcerptStatus::OcrUnverified => "OCR excerpt",
                    crate::library::EffectiveExcerptStatus::Draft
                    | crate::library::EffectiveExcerptStatus::Missing
                    | crate::library::EffectiveExcerptStatus::Verified => "Draft excerpt",
                };
                format!(
                    r#"{kind_lbl}: <a href="/library/{s}/e/{e}{lib_t_q}">{r}</a>{via_tag}"#,
                    s = escape_html(sid),
                    e = escape_html(ex),
                    r = escape_html(&ex_ref)
                )
            }
        } else if entry.kind == TaintKind::UpstreamStatus
            && let Some(rest) = entry.message.strip_prefix("upstream ")
        {
            let dep_raw = rest.split_whitespace().next().unwrap_or("");
            let (dep_t, dep_c) = entry
                .origin
                .as_deref()
                .map(|o| parse_card_ref(&td.slug, o))
                .unwrap_or_else(|| parse_card_ref(&td.slug, dep_raw));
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
            let reason_raw = rest.trim_start_matches(dep_raw).trim();
            let reason_inner = reason_raw
                .strip_prefix('(')
                .and_then(|s| s.strip_suffix(')'))
                .unwrap_or(reason_raw);
            format!(
                r#"Upstream: {prefix}<a href="/t/{dt_slug}/c/{did}">{dt}</a> ({reason})"#,
                dt_slug = escape_html(dep_t),
                did = escape_html(dep_c),
                dt = escape_html(dep_title),
                reason = escape_html(reason_inner)
            )
        } else if let Some((prefix, sid)) = entry.message.split_once(" source: ") {
            let lib_t_q = if mode.is_static_export() {
                String::new()
            } else {
                format!("?t={slug}")
            };
            let href = if ws.library.index.sources.contains_key(sid) {
                format!("/library/{}{lib_t_q}", escape_html(sid))
            } else {
                format!("/t/{slug}/ledger")
            };
            format!(
                r#"{p} source: <a href="{href}">{s}</a>"#,
                p = escape_html(prefix),
                s = escape_html(sid)
            )
        } else {
            escape_html(&entry.message)
        };

        match entry.category {
            TaintCategory::Structural => {
                let is_err = entry.message.starts_with("missing ")
                    || entry.message.starts_with("undefined ");
                blocker_items.push((is_err, html));
            }
            TaintCategory::SuspectSource => {
                blocker_items.push((true, html));
            }
            TaintCategory::HumanSignoff => {
                if !signoff_items.contains(&html) {
                    signoff_items.push(html);
                }
            }
            TaintCategory::Caveat => {
                if !caveat_items.contains(&html) {
                    caveat_items.push(html);
                }
            }
        }
    }

    let mut blockers_block = if blocker_items.is_empty() {
        String::new()
    } else {
        let rows: String = blocker_items
            .iter()
            .map(|(is_err, html)| {
                format!(
                    r#"<div class="rr-blocker-line{cls}">{html}</div>"#,
                    cls = if *is_err { " err" } else { "" }
                )
            })
            .collect();
        format!(
            r#"<div class="rr-pinned-blockers">
  <div class="rr-head-row"><h2>Blockers</h2><span class="tabular">{n}</span></div>
  <div class="rr-blocker-list">{rows}</div>
</div>"#,
            n = blocker_items.len(),
        )
    };
    if !signoff_items.is_empty() {
        let rows: String = signoff_items
            .iter()
            .map(|html| format!(r#"<div class="rr-signoff-line">{html}</div>"#))
            .collect();
        blockers_block.push_str(&format!(
            r#"<div class="rr-pinned-signoff">
  <div class="rr-head-row"><h2>Human sign-off</h2><span class="small muted tabular">{n} &middot; agents unblocked</span></div>
  <div class="rr-blocker-list">{rows}</div>
</div>"#,
            n = signoff_items.len(),
        ));
    }
    if !caveat_items.is_empty() {
        let rows: String = caveat_items
            .iter()
            .map(|html| format!(r#"<div class="rr-signoff-line">{html}</div>"#))
            .collect();
        blockers_block.push_str(&format!(
            r#"<div class="rr-pinned-signoff">
  <div class="rr-head-row"><h2>Source caveats</h2><span class="small muted tabular">{n} &middot; provenance</span></div>
  <div class="rr-blocker-list">{rows}</div>
</div>"#,
            n = caveat_items.len(),
        ));
    }

    let mut actions_block = String::new();
    let effective_ref_driver = if mode.is_read_only() {
        ws.config.default_referee_driver.clone()
    } else {
        crate::settings::load_effective_settings(ws).default_referee_driver
    };
    let slug_pct = crate::web::state::percent_encode_query(&td.slug);
    let cid_pct = crate::web::state::percent_encode_query(cid_raw);
    let ctx_prompt_url = escape_html(&format!("/t/{slug_pct}/c/{cid_pct}/context-prompt"));
    let ref_prompt_url = escape_html(&format!("/t/{slug_pct}/c/{cid_pct}/referee-prompt"));
    let fid_prompt_url = escape_html(&format!("/t/{slug_pct}/c/{cid_pct}/fidelity-prompt"));
    let copy_context_btn = format!(
        r#"<button type="button" class="btn-link" data-copy-prompt-url="{ctx_prompt_url}" data-copy-prompt-label="Copied context">Copy card context</button>"#
    );
    if !mode.is_read_only() {
        let csrf_e = escape_html(csrf_token);
        let lock_inline_html = if st.statement_lock_broken {
            format!(
                r#"<span class="rr-actions-row">
  <form method="post" action="/t/{slug}/c/{cid}/lock-statement" class="rr-inline-form">
    <input type="hidden" name="csrf" value="{csrf_e}" />
    <input type="hidden" name="op" value="lock" />
    <button type="submit" class="rr-link-btn warn">Re-lock</button>
  </form>
  <span class="muted">&middot;</span>
  <form method="post" action="/t/{slug}/c/{cid}/lock-statement" class="rr-inline-form">
    <input type="hidden" name="csrf" value="{csrf_e}" />
    <input type="hidden" name="op" value="unlock" />
    <button type="submit" class="rr-link-btn">Unlock</button>
  </form>
</span>"#
            )
        } else if st.statement_locked {
            format!(
                r#"<form method="post" action="/t/{slug}/c/{cid}/lock-statement" class="rr-inline-form">
  <input type="hidden" name="csrf" value="{csrf_e}" />
  <input type="hidden" name="op" value="unlock" />
  <button type="submit" class="rr-link-btn">Locked &middot; Unlock</button>
</form>"#
            )
        } else {
            format!(
                r#"<form method="post" action="/t/{slug}/c/{cid}/lock-statement" class="rr-inline-form">
  <input type="hidden" name="csrf" value="{csrf_e}" />
  <input type="hidden" name="op" value="lock" />
  <button type="submit" class="rr-link-btn">Lock statement</button>
</form>"#
            )
        };

        if doc.frontmatter.kind == CardKind::DeadEnd {
            actions_block.push_str(&format!(
                r#"<div class="rr-actions">
  <div class="rr-actions-meta">
    <span class="muted">Dead end &middot; pruned approach</span>
    <form method="post" action="/t/{slug}/c/{cid}/kind" class="rr-inline-form">
      <input type="hidden" name="csrf" value="{csrf_e}" />
      <input type="hidden" name="kind" value="claim" />
      <button type="submit" class="rr-btn-compact">Revive as CLAIM</button>
    </form>
  </div>
  <div class="rr-actions-meta">
    {copy_context_btn}
  </div>
</div>"#
            ));
        } else if doc.frontmatter.kind == CardKind::Definition {
            let lock_btn_html = if st.statement_lock_broken {
                format!(
                    r#"<div class="rr-actions-row">
  <form method="post" action="/t/{slug}/c/{cid}/lock-statement" class="rr-inline-form">
    <input type="hidden" name="csrf" value="{csrf_e}" />
    <input type="hidden" name="op" value="lock" />
    <button type="submit" class="rr-btn-compact">Re-lock</button>
  </form>
  <form method="post" action="/t/{slug}/c/{cid}/lock-statement" class="rr-inline-form">
    <input type="hidden" name="csrf" value="{csrf_e}" />
    <input type="hidden" name="op" value="unlock" />
    <button type="submit" class="rr-btn-compact">Unlock</button>
  </form>
</div>"#
                )
            } else if st.statement_locked {
                format!(
                    r#"<form method="post" action="/t/{slug}/c/{cid}/lock-statement" class="rr-inline-form">
  <input type="hidden" name="csrf" value="{csrf_e}" />
  <input type="hidden" name="op" value="unlock" />
  <button type="submit" class="rr-btn-compact">Unlock</button>
</form>"#
                )
            } else {
                format!(
                    r#"<form method="post" action="/t/{slug}/c/{cid}/lock-statement" class="rr-inline-form">
  <input type="hidden" name="csrf" value="{csrf_e}" />
  <input type="hidden" name="op" value="lock" />
  <button type="submit" class="rr-btn-compact">Lock statement</button>
</form>"#
                )
            };
            actions_block.push_str(&format!(
                r#"<div class="rr-actions">
  <div class="rr-actions-meta">
    <span class="muted">Definition &middot; no proof required</span>
    {lock_btn_html}
  </div>
  <div class="rr-actions-meta">
    {copy_context_btn}
  </div>
</div>"#
            ));
        } else {
            let runnable = runnable_drivers(drivers);
            if !runnable.is_empty() {
                let mut ref_opts = String::new();
                let default_ref = effective_ref_driver.as_deref().unwrap_or("");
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
                let (ref_btn_cls, ref_btn_lbl, ref_btn_title) = if unchanged_ref_blocked {
                    (
                        "",
                        "Re-run referee",
                        r#" title="Current revision already has a referee verdict — expand ## Proof, split a helper lemma, or pin a verified #excerpt before re-running""#,
                    )
                } else {
                    (r#" class="primary""#, "Run referee", "")
                };
                actions_block.push_str(&format!(
                    r#"<div class="rr-actions">
  <form method="post" action="/t/{slug}/c/{cid}/run-referee" class="rr-actions-row">
    <input type="hidden" name="csrf" value="{csrf_e}" />
    <select name="driver" aria-label="Referee driver">{ref_opts}</select>
    <button type="submit"{ref_btn_cls}{ref_btn_title}>{ref_btn_lbl}</button>
  </form>
  <div class="rr-actions-meta">
    {copy_context_btn}
    {lock_inline_html}
  </div>
  <div class="rr-actions-meta">
    <button type="button" class="btn-link" data-copy-prompt-url="{ref_prompt_url}" data-copy-prompt-label="Copied blind prompt">Copy blind referee prompt</button>
  </div>
</div>"#
                ));
            } else {
                let copy_btn_cls = if unchanged_ref_blocked {
                    ""
                } else {
                    r#" class="primary""#
                };
                actions_block.push_str(&format!(
                    r#"<div class="rr-actions">
  <button type="button"{copy_btn_cls} data-copy-prompt-url="{ref_prompt_url}" data-copy-prompt-label="Copied blind prompt">Copy blind referee prompt</button>
  <div class="rr-actions-meta">
    {copy_context_btn}
    {lock_inline_html}
  </div>
</div>"#
                ));
            }
        }
    } else if !mode.is_static_export() {
        // Live `--read-only` server: keep zero mutating forms while letting readers copy
        // card context (and blind referee prompt on Claim/Example cards) for external chats.
        if doc.frontmatter.kind == CardKind::DeadEnd {
            actions_block.push_str(&format!(
                r#"<div class="rr-actions">
  <div class="rr-actions-meta">
    <span class="muted">Dead end &middot; pruned approach</span>
    {copy_context_btn}
  </div>
</div>"#
            ));
        } else if doc.frontmatter.kind == CardKind::Definition {
            actions_block.push_str(&format!(
                r#"<div class="rr-actions">
  <div class="rr-actions-meta">
    <span class="muted">Definition &middot; no proof required</span>
    {copy_context_btn}
  </div>
</div>"#
            ));
        } else {
            actions_block.push_str(&format!(
                r#"<div class="rr-actions">
  <div class="rr-actions-meta">
    {copy_context_btn}
    <button type="button" class="btn-link" data-copy-prompt-url="{ref_prompt_url}" data-copy-prompt-label="Copied blind prompt">Copy blind referee prompt</button>
  </div>
</div>"#
            ));
        }
    }

    // Tab 1: Audit (Bound checks + Referee & sign-off + Lifecycle)
    let make_dead_end_capture_form = |check_id: &str,
                                      exit_code: i32,
                                      stmt_tag: &str,
                                      output_opt: Option<&str>,
                                      axioms_opt: Option<&[String]>|
     -> String {
        if mode.is_read_only() || doc.frontmatter.kind == CardKind::DeadEnd {
            return String::new();
        }
        let default_title = format!("Counterexample from {check_id}");
        let approach = format!("Tested statement ({stmt_tag}) with bound check `{check_id}`.");
        let obstruction = match output_opt {
            Some(txt) if !txt.trim().is_empty() => format!(
                "Check `{check_id}` failed (exit {exit_code}).\n\n{}",
                fence_markdown_block("text", txt)
            ),
            _ => match axioms_opt {
                Some(ax) if !ax.is_empty() => format!(
                    "Check `{check_id}` failed (exit {exit_code}; axioms: `{}`).",
                    ax.join(", ")
                ),
                _ => format!(
                    "Check `{check_id}` failed (exit {exit_code}; no stdout/stderr captured)."
                ),
            },
        };
        format!(
            r#"<form method="post" action="/t/{slug}/cards/new-dead-end" class="rr-cx-capture">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="hidden" name="source_card" value="{cid}" />
  <input type="hidden" name="relation" value="target" />
  <input type="hidden" name="approach" value="{approach}" />
  <input type="hidden" name="obstruction" value="{obstruction}" />
  <input type="text" name="title" value="{default_title}" aria-label="Dead-end title" required />
  <button type="submit">Log dead end</button>
</form>"#,
            csrf = escape_html(csrf_token),
            approach = escape_html(&approach),
            obstruction = escape_html(&obstruction),
            default_title = escape_html(&default_title),
        )
    };

    let mut checks_html = String::new();
    let mut shown_failing_receipts: Vec<&CheckReceipt> = Vec::new();
    for ch in &doc.frontmatter.checks {
        let rec = ev.and_then(|e| e.checks.get(&ch.id));
        let kind_label = match ch.kind {
            CheckKind::Falsification => "Falsification",
            CheckKind::Sanity => "Sanity (non-proving)",
            CheckKind::FormalProof => "Formal (Lean 4)",
        };
        let (st_cls, st_txt) = match rec {
            None => ("muted", "Unrun".to_string()),
            Some(r) if !is_check_receipt_current_for_state(td, ch, r, st) => (
                "warning",
                if doc.frontmatter.kind == CardKind::DeadEnd && ch.kind == CheckKind::Falsification
                {
                    format!("Stale ({})", if !r.passed { "cx" } else { "no cx" })
                } else {
                    format!("Stale ({})", if r.passed { "pass" } else { "fail" })
                },
            ),
            Some(r)
                if doc.frontmatter.kind == CardKind::DeadEnd
                    && ch.kind == CheckKind::Falsification =>
            {
                if !r.passed {
                    ("muted", "CX WITNESS".to_string())
                } else {
                    ("warning", "NO CX".to_string())
                }
            }
            Some(r) if r.passed => ("success", "PASS".to_string()),
            Some(_) => ("error", "FAIL".to_string()),
        };
        let status_html = format!(
            r#"<span class="rr-status-inline {st_cls}"><span class="rr-dot {st_cls}"></span>{st_txt}</span>"#
        );
        let run_btn = if mode.is_read_only() {
            String::new()
        } else {
            format!(
                r#"<form method="post" action="/t/{slug}/c/{cid}/run-check" class="rr-inline-form">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="hidden" name="check_id" value="{chid}" />
  <button type="submit" class="rr-btn-compact">Run</button>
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
                    let ax_display = if ax.is_empty() {
                        "none".to_string()
                    } else {
                        ax.join(", ")
                    };
                    s.push_str(&format!(
                        r#"<div class="rr-check-path">Axioms: <code>{}</code></div>"#,
                        escape_html(&ax_display)
                    ));
                }
                if let Some(ref sig) = r.lean_signature {
                    s.push_str(&format!(
                        r#"<pre class="rr-code-pre">{}</pre>"#,
                        escape_html(sig)
                    ));
                }
                Some(s)
            })
            .unwrap_or_default();
        let tail_block = rec
            .and_then(|r| {
                let out_opt = format_check_output_tails(&r.stdout_tail, &r.stderr_tail);
                let is_non_cx_fail =
                    !r.passed && !is_dead_end_cx_witness(doc.frontmatter.kind, r.kind);
                if is_non_cx_fail {
                    shown_failing_receipts.push(r);
                }
                let show_capture = is_non_cx_fail
                    && !mode.is_read_only()
                    && doc.frontmatter.kind != CardKind::DeadEnd;
                if out_opt.is_none() && !show_capture {
                    return None;
                }
                let body_html = match out_opt.as_deref() {
                    Some(txt) => format!(r#"<pre class="rr-code-pre">{}</pre>"#, escape_html(txt)),
                    None => {
                        r#"<div class="small muted" style="margin-top:6px">(no stdout/stderr captured)</div>"#
                            .to_string()
                    }
                };
                let capture_html = if show_capture {
                    let stmt_tag = if is_check_receipt_current_for_state(td, ch, r, st) {
                        "current stmt"
                    } else {
                        "prior/stale check"
                    };
                    make_dead_end_capture_form(
                        &r.check_id,
                        r.exit_code,
                        stmt_tag,
                        out_opt.as_deref(),
                        r.lean_axioms.as_deref(),
                    )
                } else {
                    String::new()
                };
                Some(format!(
                    r#"<details class="rr-subform"><summary class="small muted">Output (exit {}, {}ms)</summary>{body_html}{capture_html}</details>"#,
                    r.exit_code, r.duration_ms
                ))
            })
            .unwrap_or_default();

        let inspect_lean_btn = if ch.kind == CheckKind::FormalProof
            && let Ok(p) = crate::workspace::safe_join(&td.dir, &ch.path)
            && let Some(&fidx) = lean_file_idx_by_canon.get(&p.canonicalize().unwrap_or(p))
        {
            let tline = lean_target_line_by_check.get(&ch.id).copied().unwrap_or(0);
            format!(
                r#" <span class="meta-sep">&middot;</span><button type="button" class="btn-link lean-inspect-btn" onclick="inspectLeanCheck({fidx}, {tline})">Inspect Lean</button>"#
            )
        } else {
            String::new()
        };
        let changed_imports_note = if ch.kind == CheckKind::FormalProof
            && let Some(r) = rec
            && !is_check_receipt_current_for_state(td, ch, r, st)
            && st.matches_receipt_hash(&r.claim_hash)
            && let Ok(p) = crate::workspace::safe_join(&td.dir, &ch.path)
            && p.is_file()
        {
            let closure = crate::lean::resolve_local_lean_imports(
                &ws.root,
                &td.dir,
                &p,
                ch.module.as_deref(),
            );
            let mut changed: Vec<String> = Vec::new();
            for (imp_rel, cur_sha) in &closure.imports {
                if r.lean_import_hashes.get(imp_rel) != Some(cur_sha) {
                    changed.push(imp_rel.clone());
                }
            }
            for old_rel in r.lean_import_hashes.keys() {
                if !closure.imports.contains_key(old_rel) {
                    changed.push(format!("{old_rel} (removed)"));
                }
            }
            if !changed.is_empty() {
                let shown: Vec<String> = changed
                    .iter()
                    .take(3)
                    .map(|c| format!("<code>{}</code>", escape_html(c)))
                    .collect();
                let extra = if changed.len() > 3 {
                    format!(" (+{})", changed.len() - 3)
                } else {
                    String::new()
                };
                format!(
                    r#"<div class="rr-check-path">Changed Lean import(s): {}{extra}</div>"#,
                    shown.join(", ")
                )
            } else {
                String::new()
            }
        } else {
            String::new()
        };

        checks_html.push_str(&format!(
            r#"<div class="check-row">
  <div class="rr-check-head">
    <strong>{kind_label}</strong>
    <div class="rr-check-actions">{status_html}{run_btn}</div>
  </div>
  <div class="rr-check-path"><code>{path}</code>{target}{inspect_lean_btn}</div>
  {changed_imports_note}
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

    if let Some(ev_doc) = ev {
        const MAX_WB_CHECK_FAILURES: usize = 20;
        let prior_failures: Vec<&CheckFailureEntry> = ev_doc
            .check_failure_history
            .iter()
            .rev()
            .filter(|entry| {
                !shown_failing_receipts
                    .iter()
                    .any(|r| entry.matches_receipt(r))
            })
            .collect();
        if !prior_failures.is_empty() {
            let mut hist_items = String::new();
            for entry in prior_failures.iter().take(MAX_WB_CHECK_FAILURES) {
                let stmt_lbl = match entry.statement_hash.as_deref() {
                    Some(s) if s == st.statement_hash => "current stmt".to_string(),
                    Some(s) => format!("prior stmt {}", &s[..7.min(s.len())]),
                    None => "stmt unknown".to_string(),
                };
                let git_lbl = entry
                    .git_sha
                    .as_deref()
                    .map(|g| format!(" &middot; git {}", escape_html(&g[..7.min(g.len())])))
                    .unwrap_or_default();
                let ax_html = entry
                    .lean_axioms
                    .as_ref()
                    .map(|ax| {
                        let disp = if ax.is_empty() {
                            "none".to_string()
                        } else {
                            ax.join(", ")
                        };
                        format!(
                            r#"<div class="rr-check-path">Axioms: <code>{}</code></div>"#,
                            escape_html(&disp)
                        )
                    })
                    .unwrap_or_default();
                let out_opt = format_check_output_tails(&entry.stdout_tail, &entry.stderr_tail);
                let pre_html = match out_opt.as_deref() {
                    Some(txt) => format!(r#"<pre class="rr-code-pre">{}</pre>"#, escape_html(txt)),
                    None => {
                        r#"<div class="small muted" style="margin-top:4px">(no stdout/stderr captured)</div>"#
                            .to_string()
                    }
                };
                let capture_html = make_dead_end_capture_form(
                    &entry.check_id,
                    entry.exit_code,
                    &stmt_lbl,
                    out_opt.as_deref(),
                    entry.lean_axioms.as_deref(),
                );
                hist_items.push_str(&format!(
                    r#"<div class="rr-cx-item">
  <div class="rr-cx-head"><strong><code>{cid_e}</code></strong> <span class="small muted">({kind} &middot; exit {exit} &middot; {ran_at} &middot; {stmt}{git})</span></div>
  {ax_html}{pre_html}{capture_html}
</div>"#,
                    cid_e = escape_html(&entry.check_id),
                    kind = escape_html(entry.kind.label()),
                    exit = entry.exit_code,
                    ran_at = escape_html(&entry.ran_at.format("%Y-%m-%d %H:%M UTC").to_string()),
                    stmt = escape_html(&stmt_lbl),
                    git = git_lbl,
                ));
            }
            if prior_failures.len() > MAX_WB_CHECK_FAILURES {
                hist_items.push_str(&format!(
                    r#"<div class="small muted" style="margin-top:6px">Showing newest {MAX_WB_CHECK_FAILURES} of {} recorded failures (full history in <code>.evidence/</code>).</div>"#,
                    prior_failures.len()
                ));
            }
            checks_html.push_str(&format!(
                r#"<details class="rr-subform" id="rr-check-failure-history">
  <summary class="small muted">Prior check failures ({})</summary>
  {hist_items}
</details>"#,
                prior_failures.len()
            ));
        }
    }

    let mut ref_html = String::new();
    if doc.frontmatter.kind == CardKind::Claim {
        let precheck = run_referee_prechecks(ws, td, eval, cid_raw);
        if !precheck.blockers.is_empty() || !precheck.warnings.is_empty() {
            let mut items = String::new();
            for b in &precheck.blockers {
                items.push_str(&format!(
                    r#"<li><strong>{}</strong>: {}</li>"#,
                    escape_html(b.code),
                    escape_html(&b.message)
                ));
            }
            for w in &precheck.warnings {
                items.push_str(&format!(
                    r#"<li><strong>{}</strong>: {}</li>"#,
                    escape_html(w.code),
                    escape_html(&w.message)
                ));
            }
            let err_cls = if precheck.has_blockers() { " err" } else { "" };
            ref_html.push_str(&format!(
                r#"<details class="rr-precheck{err_cls}"{open}>
  <summary>Pre-check: {nb} blocker(s), {nw} warning(s)</summary>
  <ul>{items}</ul>
</details>"#,
                open = if precheck.has_blockers() { " open" } else { "" },
                nb = precheck.blockers.len(),
                nw = precheck.warnings.len(),
            ));
        }
    }
    if doc.frontmatter.kind != CardKind::Claim {
        let msg = match doc.frontmatter.kind {
            CardKind::Definition => "Definitions do not require a referee pass.",
            CardKind::Example => "Examples do not require a referee pass.",
            CardKind::DeadEnd => {
                "Dead ends are pruned approaches and never enter Frontier, Cook, or blind Referee."
            }
            CardKind::Claim => "",
        };
        ref_html.push_str(&format!(r#"<div class="small muted">{msg}</div>"#));
        if let Some(r) = ev.and_then(|e| e.referee.as_ref()) {
            ref_html.push_str(&format!(
                r#"<details class="rr-subform">
  <summary class="small muted">Prior claim referee record ({v}, historical)</summary>
  <div class="rr-verdict-notes">{notes}</div>
</details>"#,
                v = r.verdict,
                notes = escape_html(&r.notes),
            ));
        }
    } else if let Some(r) = ev.and_then(|e| e.referee.as_ref()) {
        if st.referee_stale {
            ref_html.push_str(&format!(
                r#"<div class="rr-blocker-line">Outdated: bound to <code>{}</code>, current hash is <code>{}</code>.</div>"#,
                escape_html(&r.claim_hash[..7.min(r.claim_hash.len())]),
                escape_html(&st.short_hash)
            ));
        }
        let v_cls = match r.verdict {
            RefereeVerdict::Pass => "success",
            RefereeVerdict::Gap | RefereeVerdict::Abstain => "warning",
            RefereeVerdict::Fail => "error",
        };
        let passes = ev.map(|e| e.all_referee_passes()).unwrap_or_default();
        let verdict_heading = if r.is_precheck() {
            if st.referee_gap_waived {
                "Pre-check blocked (waived)".to_string()
            } else {
                "Pre-check blocked".to_string()
            }
        } else if st.referee_gap_waived {
            format!("Verdict: {} (waived)", r.verdict)
        } else if passes.len() > 1 {
            format!("Governing: {} ({} passes)", r.verdict, passes.len())
        } else {
            format!("Verdict: {}", r.verdict)
        };
        if passes.len() > 1 {
            ref_html.push_str(&format!(
                r#"<div class="rr-verdict-head">
  <span class="rr-status-inline {v_cls}"><span class="rr-dot {v_cls}"></span>{verdict_heading}</span>
  <span class="small muted">strictest wins</span>
</div>"#
            ));
            for (idx, p) in passes.iter().enumerate() {
                let p_cls = match p.verdict {
                    RefereeVerdict::Pass => "success",
                    RefereeVerdict::Gap | RefereeVerdict::Abstain => "warning",
                    RefereeVerdict::Fail => "error",
                };
                let unanch = if p.unanchored_quote {
                    r#" &middot; <span class="rr-status-inline warning" title="Referee finding lacked a verified line anchor and verbatim quote from the blind packet">unanchored quote</span>"#
                } else {
                    ""
                };
                ref_html.push_str(&format!(
                    r#"<div class="rr-subform">
  <div class="rr-verdict-head">
    <span class="rr-status-inline {p_cls}"><span class="rr-dot {p_cls}"></span>Pass #{n}: {v}</span>
    <span class="small muted">{meta}{unanch}</span>
  </div>
  <div class="rr-verdict-notes">{notes}</div>
</div>"#,
                    n = idx + 1,
                    v = p.verdict,
                    meta = escape_html(&p.meta_summary()),
                    notes = escape_html(&p.notes),
                ));
            }
        } else {
            let unanch = if r.unanchored_quote {
                r#" &middot; <span class="rr-status-inline warning" title="Referee finding lacked a verified line anchor and verbatim quote from the blind packet">unanchored quote</span>"#
            } else {
                ""
            };
            ref_html.push_str(&format!(
                r#"<div class="rr-verdict-head">
  <span class="rr-status-inline {v_cls}"><span class="rr-dot {v_cls}"></span>{verdict_heading}</span>
  <span class="small muted">{}{unanch}</span>
</div>
<div class="rr-verdict-notes">{}</div>"#,
                escape_html(&r.meta_summary()),
                escape_html(&r.notes)
            ));
        }
    } else {
        ref_html.push_str(r#"<div class="small muted">No referee record yet.</div>"#);
    }

    if doc.frontmatter.kind == CardKind::Claim
        && let Some(e) = ev
    {
        let cur_check_hashes = current_check_file_hashes(td, doc);
        let summary = summarize_card_referee_audit(e, st, &cur_check_hashes, drivers);
        if summary.attempt_count > 0 {
            let prior_rejections = summary.prior_gap_count + summary.prior_fail_count;
            let attempts_lbl = if summary.attempt_count == 1 {
                "1 blind audit".to_string()
            } else {
                format!("{} blind audits", summary.attempt_count)
            };
            let rej_suffix = if prior_rejections > 0 && summary.prior_abstain_count > 0 {
                format!(
                    " ({prior_rejections} prior GAP/FAIL, {} ABSTAIN)",
                    summary.prior_abstain_count
                )
            } else if prior_rejections > 0 {
                format!(" ({prior_rejections} prior GAP/FAIL)")
            } else if summary.prior_abstain_count > 0 {
                format!(" ({} prior ABSTAIN)", summary.prior_abstain_count)
            } else {
                String::new()
            };
            let fam_html = match &summary.family_coverage {
                FamilyCoverage::CrossFamily { families } => format!(
                    r#" &middot; <span class="rr-status-inline success"><span class="rr-dot success"></span>cross-family ({})</span>"#,
                    escape_html(&families.join(", "))
                ),
                FamilyCoverage::SingleFamily { family } => {
                    let tone = if summary.prior_non_pass_count > 0 {
                        "warning"
                    } else {
                        "muted"
                    };
                    format!(
                        r#" &middot; <span class="rr-status-inline {tone}">single-family ({})</span>"#,
                        escape_html(family)
                    )
                }
                FamilyCoverage::UnknownFamily => {
                    r#" &middot; <span class="muted">family unknown</span>"#.to_string()
                }
                FamilyCoverage::None => String::new(),
            };
            ref_html.push_str(&format!(
                r#"<div class="rr-subform small muted">Audit history: {attempts_lbl}{rej_suffix}{fam_html}</div>"#
            ));
        }
    }

    if doc.frontmatter.kind == CardKind::Claim
        && let Some(hs) = ev.and_then(|e| e.human_signoff.as_ref())
    {
        let by_html = hs
            .signed_by
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|s| format!(" by {}", escape_html(s.trim())))
            .unwrap_or_default();
        let hs_label = if st.human_current && st.referee_gap_waived {
            format!(
                "Signed on <code>{}</code>{by_html} &middot; waived referee gap",
                escape_html(&st.short_hash)
            )
        } else if st.human_current {
            format!(
                "Signed on <code>{}</code>{by_html}",
                escape_html(&st.short_hash)
            )
        } else if !by_html.is_empty() {
            format!("Invalidated by edit (prior sign-off{by_html})")
        } else {
            "Invalidated by edit".to_string()
        };
        ref_html.push_str(&format!(
            r#"<div class="rr-subform small muted">Human sign-off: {hs_label}{}</div>"#,
            if hs.note.is_empty() {
                String::new()
            } else {
                format!(" ({})", escape_html(&hs.note))
            }
        ));
    }

    if !mode.is_read_only() {
        if doc.frontmatter.kind == CardKind::Claim {
            let has_current_fail =
                st.referee_current && ref_rec.is_some_and(|r| r.verdict == RefereeVerdict::Fail);
            let has_open_gap = st.referee_current
                && ref_rec.is_some_and(|r| r.verdict == RefereeVerdict::Gap)
                && !st.referee_gap_waived;
            let mut other_warns = Vec::new();
            if !st.referee_current {
                other_warns.push("no current referee pass");
            } else if ref_rec.is_some_and(|r| r.verdict == RefereeVerdict::Abstain) {
                other_warns.push("referee abstained on current hash");
            }
            if st.has_failed_check {
                other_warns.push("a bound check failed");
            }
            if st.check_modified_since_referee {
                other_warns.push("check script modified since last referee pass");
            }
            if td.config.mode == VerificationMode::Formal && !st.has_passed_formal {
                other_warns.push("formal thread missing passing formal_proof check");
            }
            if st
                .taint_entries
                .iter()
                .any(|te| te.kind != TaintKind::OpenRefereeGap)
            {
                other_warns.push("upstream or source flags present");
            }
            let warn_box = if has_open_gap && other_warns.is_empty() {
                r#"<div class="rr-blocker-line">Open referee gap on this revision. Check the box below with a reason to waive it and unblock downstream cards.</div>"#.to_string()
            } else if has_open_gap {
                format!(
                    r#"<div class="rr-blocker-line">Open referee gap plus {}. Waiving clears only the gap; other flags stay until resolved.</div>"#,
                    other_warns.join(", ")
                )
            } else if !other_warns.is_empty() {
                format!(
                    r#"<div class="rr-blocker-line">Override: {}. Card stays flagged until cleared.</div>"#,
                    other_warns.join(", ")
                )
            } else {
                String::new()
            };
            let waive_checkbox = if has_open_gap {
                format!(
                    r#"<label class="rr-check-opt"><input type="checkbox" name="waive_gap" value="1" /><span>Waive open referee gap on <code>{}</code> (requires reason below)</span></label>"#,
                    escape_html(&st.short_hash)
                )
            } else {
                String::new()
            };
            let note_required = has_open_gap || !other_warns.is_empty();
            let note_ph = if has_open_gap {
                "Reason for waiving/accepting gap (required)"
            } else if !other_warns.is_empty() {
                "Override reason (required)"
            } else {
                "Optional sign-off note"
            };
            let runnable_for_so = runnable_drivers(drivers);
            let second_opinion_html = if st.referee_current && !runnable_for_so.is_empty() {
                let last_drv = ref_rec
                    .and_then(|r| r.driver.as_deref())
                    .or(effective_ref_driver.as_deref())
                    .unwrap_or("");
                let last_fam = ref_rec.and_then(|r| {
                    crate::drivers::resolve_record_model_family(
                        r.model_family.as_deref(),
                        r.driver.as_deref(),
                        r.model.as_deref(),
                        drivers,
                    )
                });
                let preferred_alt = runnable_for_so
                    .iter()
                    .find(|(n, cfg)| {
                        *n != last_drv
                            && last_fam.as_deref().is_some_and(|lf| {
                                crate::drivers::infer_model_family(None, Some(cfg))
                                    .is_some_and(|f| f != lf)
                            })
                    })
                    .or_else(|| runnable_for_so.iter().find(|(n, _)| *n != last_drv))
                    .map(|(n, _)| *n)
                    .unwrap_or(last_drv);
                let mut so_opts = String::new();
                for (name, cfg) in &runnable_for_so {
                    let sel = if *name == preferred_alt {
                        " selected"
                    } else {
                        ""
                    };
                    let kind_lbl = match cfg {
                        DriverConfig::Cli { .. } => "CLI",
                        DriverConfig::OpenAiCompat { .. } => "API/local",
                        DriverConfig::Anthropic { .. } => "API",
                    };
                    so_opts.push_str(&format!(
                        r#"<option value="{n}"{sel}>{n} ({kind_lbl})</option>"#,
                        n = escape_html(name)
                    ));
                }
                let def_eff = crate::settings::load_effective_settings(ws).default_referee_effort;
                format!(
                    r#"<details class="rr-subform">
  <summary>Get second opinion</summary>
  <form method="post" action="/t/{slug}/c/{cid}/run-referee" class="form-stack">
    <input type="hidden" name="csrf" value="{csrf}" />
    <select name="driver" aria-label="Second opinion driver">{so_opts}</select>
    <input type="text" name="model" placeholder="Model override (optional, e.g. opus, o3)" />
    <select name="effort" aria-label="Second opinion effort">
      <option value="">Effort: default ({def_eff})</option>
      <option value="low">low</option>
      <option value="medium">medium</option>
      <option value="high">high</option>
      <option value="max">max</option>
    </select>
    <button type="submit">Run second opinion</button>
  </form>
</details>"#,
                    csrf = escape_html(csrf_token),
                )
            } else {
                String::new()
            };
            let verify_section_html = if has_current_fail {
                r#"<div class="rr-blocker-line">Current referee verdict is FAIL — human sign-off is blocked until the error is fixed and re-refereed.</div>"#.to_string()
            } else {
                format!(
                    r#"{warn_box}
  <form method="post" action="/t/{slug}/c/{cid}/verify" class="form-stack">
    <input type="hidden" name="csrf" value="{csrf}" />
    {waive_checkbox}
    <input type="text" name="note" placeholder="{note_ph}" {req_attr} />
    <button type="submit" class="primary">Stamp sign-off ({h})</button>
  </form>"#,
                    csrf = escape_html(csrf_token),
                    h = escape_html(&st.short_hash),
                    req_attr = if note_required { "required" } else { "" },
                )
            };
            ref_html.push_str(&format!(
                r#"{second_opinion_html}<details class="rr-subform">
  <summary><strong>Verify (human sign-off)</strong></summary>
  {verify_section_html}
</details>
<details class="rr-subform">
  <summary class="muted">Record manual referee verdict</summary>
  <form method="post" action="/t/{slug}/c/{cid}/referee" class="form-stack">
    <input type="hidden" name="csrf" value="{csrf}" />
    <select name="verdict">
      <option value="PASS">PASS</option>
      <option value="GAP">GAP</option>
      <option value="ABSTAIN">ABSTAIN</option>
      <option value="FAIL">FAIL</option>
      <option value="AUTO">Auto-parse pasted verdict</option>
    </select>
    <input type="text" name="reviewer" value="human" required />
    <textarea name="notes" rows="3" required placeholder="Findings..."></textarea>
    <button type="submit">Record verdict</button>
  </form>
</details>"#,
                csrf = escape_html(csrf_token),
            ));
        }

        // Compact opt-in Statement Fidelity Check subform (collapsed by default; omitted on DEAD cards;
        // driver selector + POST form strictly gated on runnable drivers).
        if doc.frontmatter.kind != CardKind::DeadEnd {
            let latest_fid_cur = ev.and_then(|e| {
                e.statement_history
                    .iter()
                    .rev()
                    .find(|h| {
                        h.action == StatementAction::FidelityCheck
                            && h.to_statement_hash == st.statement_hash
                    })
                    .or_else(|| {
                        e.statement_history
                            .iter()
                            .rev()
                            .find(|h| h.action == StatementAction::FidelityCheck)
                    })
            });
            let fid_summary_tag = latest_fid_cur
                .and_then(|h| h.fidelity.as_deref())
                .map(|f| {
                    let is_cur =
                        latest_fid_cur.is_some_and(|h| h.to_statement_hash == st.statement_hash);
                    let cls = match f.trim().to_ascii_lowercase().as_str() {
                        "equivalent" => "muted",
                        "stronger" | "abstain" => "warn",
                        _ => "err",
                    };
                    let stale_s = if is_cur { "" } else { ", prior" };
                    format!(
                        r#" <span class="small {cls}">({f}{stale_s})</span>"#,
                        f = escape_html(f.trim())
                    )
                })
                .unwrap_or_default();
            let fid_last_html = latest_fid_cur
            .map(|h| {
                let v = h.fidelity.as_deref().unwrap_or("recorded");
                let rsn = h.reason.as_deref().unwrap_or("");
                let stale_note = if h.to_statement_hash == st.statement_hash {
                    ""
                } else {
                    " (from an earlier statement revision)"
                };
                format!(
                    r#"<div class="small muted" style="margin-bottom:6px"><strong>Last check:</strong> <code>{v}</code>{stale_note} {rsn}</div>"#,
                    v = escape_html(v),
                    rsn = escape_html(rsn),
                )
            })
            .unwrap_or_default();
            let auto_baseline = crate::referee::resolve_fidelity_baseline(
                ws,
                &td.slug,
                cid_raw,
                &crate::referee::FidelityTarget::Auto,
                15,
            )
            .ok()
            .map(|b| b.label);
            let has_auto_baseline = auto_baseline.is_some();
            let auto_opt_lbl = match auto_baseline.as_deref() {
                Some(lbl) => format!("Auto ({})", escape_html(lbl)),
                None => "Auto (no baseline yet)".to_string(),
            };
            let fid_summary_tag = if !fid_summary_tag.is_empty() {
                fid_summary_tag
            } else if !has_auto_baseline {
                r#" <span class="small muted">(no baseline)</span>"#.to_string()
            } else {
                String::new()
            };
            let fid_details_cls = if has_auto_baseline {
                "rr-subform"
            } else {
                "rr-subform is-fid-unavailable"
            };
            let fid_has_auto_attr = if has_auto_baseline { "1" } else { "0" };
            let fid_init_dis = if has_auto_baseline { "" } else { " disabled" };
            let fid_init_hint_hidden = if has_auto_baseline { " hidden" } else { "" };
            let fid_init_hint_txt = if has_auto_baseline {
                ""
            } else {
                "No prior statement edit or audited excerpt to compare yet. Edit the statement or select Specific git ref."
            };
            let excerpt_opt = if doc.frontmatter.audited_excerpt.is_some() {
                r#"<option value="excerpt">Audited excerpt</option>"#
            } else {
                ""
            };
            let runnable_fid = runnable_drivers(drivers);
            let fid_form_inner = if !runnable_fid.is_empty() {
                let mut f_opts = String::new();
                let default_ref = effective_ref_driver.as_deref().unwrap_or("");
                for (name, cfg) in &runnable_fid {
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
                    f_opts.push_str(&format!(
                        r#"<option value="{n}"{sel}>{n} ({kind_lbl})</option>"#,
                        n = escape_html(name)
                    ));
                }
                format!(
                    r#"<form method="post" action="/t/{slug}/c/{cid}/run-fidelity" class="form-stack">
    <input type="hidden" name="csrf" value="{csrf}" />
    <select id="wb-fid-mode" name="mode" aria-label="Fidelity baseline" data-has-auto="{fid_has_auto_attr}" data-can-git="1">
      <option value="auto">{auto_opt_lbl}</option>
      {excerpt_opt}
      <option value="git">Specific git ref</option>
    </select>
    <input id="wb-fid-ref" type="text" name="against" placeholder="Git ref (e.g. HEAD~1 or commit SHA)" hidden />
    <select name="driver" aria-label="Fidelity driver">{f_opts}</select>
    <button id="wb-fid-run" type="submit"{fid_init_dis}>Run fidelity check</button>
  </form>"#,
                    csrf = escape_html(csrf_token),
                )
            } else {
                format!(
                    r#"<div class="form-stack">
    <select id="wb-fid-mode" aria-label="Fidelity baseline" data-has-auto="{fid_has_auto_attr}" data-can-git="1">
      <option value="auto">{auto_opt_lbl}</option>
      {excerpt_opt}
      <option value="git">Specific git ref</option>
    </select>
    <input id="wb-fid-ref" type="text" placeholder="Git ref (e.g. HEAD~1 or commit SHA)" hidden />
  </div>"#
                )
            };
            ref_html.push_str(&format!(
                r#"<details class="{fid_details_cls}">
  <summary class="muted">Statement fidelity check{fid_summary_tag}</summary>
  {fid_last_html}{fid_form_inner}
  <div id="wb-fid-hint" class="small muted rr-fid-hint"{fid_init_hint_hidden}>{fid_init_hint_txt}</div>
  <div class="rr-actions-meta" style="margin-top:6px">
    <button id="wb-fid-copy" type="button" class="btn-link"{fid_init_dis} data-copy-fidelity-url="{fid_prompt_url}" data-fid-mode-id="wb-fid-mode" data-fid-ref-id="wb-fid-ref" data-fid-err-id="wb-fid-copy-err">Copy blind fidelity prompt</button>
  </div>
  <div id="wb-fid-copy-err" class="small rr-fid-err" hidden></div>
</details>"#
            ));
        }

        let kind_disabled = if st.statement_locked { " disabled" } else { "" };
        let kind_title = if st.statement_locked {
            r#" title="Unlock statement before changing card kind""#
        } else {
            ""
        };
        let kind_extra = if st.statement_locked {
            r#"<div class="small muted" style="margin-top:4px">Unlock statement to change card kind.</div>"#.to_string()
        } else if doc.frontmatter.kind == CardKind::Claim
            && crate::workspace::has_substantive_proof(doc)
        {
            r#"<label class="rr-check-opt" style="margin-top:4px"><input type="checkbox" name="force" value="1" form="wb-kind-form" /><span>Keep existing proof when converting off claim</span></label>"#.to_string()
        } else {
            String::new()
        };
        let prio_row = if doc.frontmatter.kind == CardKind::Claim {
            format!(
                r#"
<div class="rr-lifecycle-row">
  <span class="muted">Priority</span>
  <form method="post" action="/t/{slug}/c/{cid}/priority">
    <input type="hidden" name="csrf" value="{csrf}" />
    <select name="priority" aria-label="Frontier priority">
      <option value="high"{p_hi}>high</option>
      <option value="normal"{p_nm}>normal</option>
      <option value="low"{p_lo}>low</option>
    </select>
    <button type="submit" class="rr-btn-compact">Update</button>
  </form>
</div>"#,
                csrf = escape_html(csrf_token),
                p_hi = if doc.frontmatter.priority == CardPriority::High {
                    " selected"
                } else {
                    ""
                },
                p_nm = if doc.frontmatter.priority == CardPriority::Normal {
                    " selected"
                } else {
                    ""
                },
                p_lo = if doc.frontmatter.priority == CardPriority::Low {
                    " selected"
                } else {
                    ""
                },
            )
        } else {
            String::new()
        };
        ref_html.push_str(&format!(
            r#"<div class="rr-lifecycle-row"{kind_title}>
  <span class="muted">Kind</span>
  <form id="wb-kind-form" method="post" action="/t/{slug}/c/{cid}/kind">
    <input type="hidden" name="csrf" value="{csrf}" />
    <select name="kind" aria-label="Card kind"{kind_disabled}>
      <option value="claim"{k_clm}>claim</option>
      <option value="definition"{k_def}>definition</option>
      <option value="example"{k_ex}>example</option>
      <option value="dead_end"{k_dead}>dead_end</option>
    </select>
    <button type="submit" class="rr-btn-compact"{kind_disabled}>Update</button>
  </form>
</div>{kind_extra}
<div class="rr-lifecycle-row">
  <span class="muted">Lifecycle</span>
  <form method="post" action="/t/{slug}/c/{cid}/lifecycle">
    <input type="hidden" name="csrf" value="{csrf}" />
    <select name="lifecycle" aria-label="Claim lifecycle">
      <option value="active"{lc_act}>active</option>
      <option value="parked"{lc_prk}>parked</option>
      <option value="superseded"{lc_sup}>superseded</option>
      <option value="abandoned"{lc_abn}>abandoned</option>
    </select>
    <button type="submit" class="rr-btn-compact">Update</button>
  </form>
</div>{prio_row}"#,
            csrf = escape_html(csrf_token),
            k_clm = if doc.frontmatter.kind == CardKind::Claim {
                " selected"
            } else {
                ""
            },
            k_def = if doc.frontmatter.kind == CardKind::Definition {
                " selected"
            } else {
                ""
            },
            k_ex = if doc.frontmatter.kind == CardKind::Example {
                " selected"
            } else {
                ""
            },
            k_dead = if doc.frontmatter.kind == CardKind::DeadEnd {
                " selected"
            } else {
                ""
            },
            lc_act = if doc.frontmatter.lifecycle == Lifecycle::Active {
                " selected"
            } else {
                ""
            },
            lc_prk = if doc.frontmatter.lifecycle == Lifecycle::Parked {
                " selected"
            } else {
                ""
            },
            lc_sup = if doc.frontmatter.lifecycle == Lifecycle::Superseded {
                " selected"
            } else {
                ""
            },
            lc_abn = if doc.frontmatter.lifecycle == Lifecycle::Abandoned {
                " selected"
            } else {
                ""
            },
        ));
    } else {
        let latest_fid_ro = ev.and_then(|e| {
            e.statement_history
                .iter()
                .rev()
                .find(|h| {
                    h.action == StatementAction::FidelityCheck
                        && h.to_statement_hash == st.statement_hash
                })
                .or_else(|| {
                    e.statement_history
                        .iter()
                        .rev()
                        .find(|h| h.action == StatementAction::FidelityCheck)
                })
        });
        if doc.frontmatter.kind != CardKind::DeadEnd {
            if mode.is_static_export() {
                if let Some(h) = latest_fid_ro {
                    let v = h.fidelity.as_deref().unwrap_or("recorded");
                    let rsn = h.reason.as_deref().unwrap_or("");
                    ref_html.push_str(&format!(
                    r#"<div class="small muted" style="margin-top:8px"><strong>Statement fidelity:</strong> <code>{v}</code> {rsn}</div>"#,
                    v = escape_html(v),
                    rsn = escape_html(rsn),
                ));
                }
            } else {
                let fid_tag = latest_fid_ro
                    .and_then(|h| h.fidelity.as_deref())
                    .map(|f| {
                        format!(
                            r#" <span class="small muted">({})</span>"#,
                            escape_html(f.trim())
                        )
                    })
                    .unwrap_or_default();
                let fid_last = latest_fid_ro
                .map(|h| {
                    let v = h.fidelity.as_deref().unwrap_or("recorded");
                    let rsn = h.reason.as_deref().unwrap_or("");
                    format!(
                        r#"<div class="small muted" style="margin-bottom:6px"><strong>Last check:</strong> <code>{v}</code> {rsn}</div>"#,
                        v = escape_html(v),
                        rsn = escape_html(rsn),
                    )
                })
                .unwrap_or_default();
                let auto_baseline_ro = crate::referee::resolve_fidelity_baseline(
                    ws,
                    &td.slug,
                    cid_raw,
                    &crate::referee::FidelityTarget::Auto,
                    10,
                )
                .ok()
                .map(|b| b.label);
                let has_auto_ro = auto_baseline_ro.is_some();
                let auto_opt_ro = match auto_baseline_ro.as_deref() {
                    Some(lbl) => format!("Auto ({})", escape_html(lbl)),
                    None => "Auto (no baseline yet)".to_string(),
                };
                let fid_tag = if !fid_tag.is_empty() {
                    fid_tag
                } else if !has_auto_ro {
                    r#" <span class="small muted">(no baseline)</span>"#.to_string()
                } else {
                    String::new()
                };
                let ro_details_cls = if has_auto_ro {
                    "rr-subform"
                } else {
                    "rr-subform is-fid-unavailable"
                };
                let ro_has_auto_attr = if has_auto_ro { "1" } else { "0" };
                let ro_init_dis = if has_auto_ro { "" } else { " disabled" };
                let ro_hint_hidden = if has_auto_ro { " hidden" } else { "" };
                let ro_hint_txt = if has_auto_ro {
                    ""
                } else {
                    "No prior statement edit or audited excerpt to compare yet."
                };
                let excerpt_opt = if doc.frontmatter.audited_excerpt.is_some() {
                    r#"<option value="excerpt">Audited excerpt</option>"#
                } else {
                    ""
                };
                ref_html.push_str(&format!(
                    r#"<details class="{ro_details_cls}">
  <summary class="muted">Statement fidelity check{fid_tag}</summary>
  {fid_last}<div class="form-stack">
    <select id="wb-fid-mode" aria-label="Fidelity baseline" data-has-auto="{ro_has_auto_attr}" data-can-git="0">
      <option value="auto">{auto_opt_ro}</option>
      {excerpt_opt}
    </select>
  </div>
  <div id="wb-fid-hint" class="small muted rr-fid-hint"{ro_hint_hidden}>{ro_hint_txt}</div>
  <div class="rr-actions-meta" style="margin-top:6px">
    <button id="wb-fid-copy" type="button" class="btn-link"{ro_init_dis} data-copy-fidelity-url="{fid_prompt_url}" data-fid-mode-id="wb-fid-mode" data-fid-ref-id="" data-fid-err-id="wb-fid-copy-err">Copy blind fidelity prompt</button>
  </div>
  <div id="wb-fid-copy-err" class="small rr-fid-err" hidden></div>
</details>"#
                ));
            }
        }
    }

    // Shared Unlink helper (modal-confirmed via shell.rs)
    let csrf_esc = escape_html(csrf_token);
    let make_unlink_form = |field: &str, val: &str, kind_lbl: &str, display_lbl: &str| -> String {
        if mode.is_read_only() {
            return String::new();
        }
        format!(
            r#"<form method="post" action="/t/{slug}/c/{cid}/links" class="unlink-form rr-inline-form" data-unlink-kind="{kind}" data-unlink-label="{disp}">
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

    // Tab 2: Premises (Upstream cards + Cited sources/excerpts + Downstream Used by + Link picker)
    let mut upstream_html = String::new();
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
                format!(
                    r#"<span class="rr-tag-prefix">{}/</span>"#,
                    escape_html(dep_t)
                )
            } else {
                String::new()
            };
            let ktag = dc
                .frontmatter
                .kind
                .short_badge()
                .map(|b| format!(r#"<span class="rr-tag-prefix">[{b}]</span>"#))
                .unwrap_or_default();
            let bcls = badge_class(dst.tone);
            upstream_html.push_str(&format!(
                r#"<div class="premise-item">
  <div class="link-row">
    <a href="/t/{dt}/c/{dc}">{thread_prefix}{ktag}{title}</a>
    <span class="rr-status-inline {bcls}"><span class="rr-dot {bcls}"></span>{lbl}</span>
  </div>
  {foot}
</div>"#,
                dt = escape_html(dep_t),
                dc = escape_html(dep_c),
                title = escape_html(&dc.frontmatter.title),
                lbl = escape_html(&dst.label),
            ));
        } else {
            let unlink = make_unlink_form("deps", d, "upstream card", d);
            let foot = if unlink.is_empty() {
                String::new()
            } else {
                format!(r#"<div class="premise-foot">{unlink}</div>"#)
            };
            upstream_html.push_str(&format!(
                r#"<div class="premise-item"><div class="link-row"><span class="rr-status-inline error"><code>{}</code> (missing)</span></div>{foot}</div>"#,
                escape_html(d)
            ));
        }
    }
    if upstream_html.is_empty() {
        upstream_html.push_str(r#"<div class="small muted">No upstream cards linked.</div>"#);
    }

    let mut sources_html = String::new();
    for raw_ref in &doc.frontmatter.sources {
        let (sid, ex_opt) = parse_source_ref(raw_ref);
        if let Some(ex) = ex_opt {
            if let Some(ex_doc) = ws.library.excerpts.get(sid).and_then(|m| m.get(ex)) {
                let glyph = crate::graph::excerpt_status_glyph(&ws.library, sid, ex, ex_doc);
                let bcls = match glyph.tone {
                    "ok" => "success",
                    "warn" => "warning",
                    "err" => "error",
                    _ => "muted",
                };
                let status_label = if ex_doc.frontmatter.suspect {
                    "suspect"
                } else {
                    ws.library.effective_excerpt_status(sid, ex).short_label()
                };
                let ex_rendered = render_markdown_in_workspace(&ex_doc.body, ws, &td.slug);
                let src_entry = ws.library.index.sources.get(sid);
                let src_cit = src_entry.map_or(sid, |s| s.citation.as_str());
                let loc_suffix = ex_doc
                    .frontmatter
                    .display_locator()
                    .map(|l| format!(" &middot; {}", escape_html(&l)))
                    .unwrap_or_default();
                let open_lbl = if src_entry.is_some_and(|s| s.expects_pdf_blob()) {
                    "Open side-by-side PDF verifier"
                } else {
                    "Open excerpt verifier"
                };
                let unlink = make_unlink_form(
                    "sources",
                    raw_ref,
                    "cited excerpt",
                    &ex_doc.frontmatter.title,
                );
                let lib_t_q = if mode.is_static_export() {
                    String::new()
                } else {
                    format!("?t={slug}")
                };
                sources_html.push_str(&format!(
                    r#"<div class="premise-item">
  <div class="link-row">
    <a href="/library/{s}/e/{e}{lib_t_q}">{t}</a>
    <span class="rr-status-inline {bcls}"><span class="rr-dot {bcls}"></span>{st}</span>
  </div>
  <div class="small muted">{cit}{loc_suffix}</div>
  <details class="rr-subform">
    <summary class="small">Read excerpt inline</summary>
    <div class="excerpt-inline">{ex_rendered}
      <div class="conv-foot">
        <a href="/library/{s}/e/{e}{lib_t_q}">{open_lbl} &rarr;</a>
        {unlink}
      </div>
    </div>
  </details>
</div>"#,
                    s = escape_html(sid),
                    e = escape_html(ex),
                    t = escape_html(&ex_doc.frontmatter.title),
                    st = status_label,
                    cit = escape_html(src_cit),
                ));
            } else {
                let unlink = make_unlink_form("sources", raw_ref, "cited excerpt", raw_ref);
                let foot = if unlink.is_empty() {
                    String::new()
                } else {
                    format!(r#"<div class="premise-foot">{unlink}</div>"#)
                };
                sources_html.push_str(&format!(
                    r#"<div class="premise-item"><div class="link-row"><span class="rr-status-inline error"><code>{}</code> (missing excerpt)</span></div>{foot}</div>"#,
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
            let lib_t_q = if mode.is_static_export() {
                String::new()
            } else {
                format!("?t={slug}")
            };
            sources_html.push_str(&format!(
                r#"<div class="premise-item">
  <div class="link-row">
    <a href="/library/{s}{lib_t_q}">{cit}</a>
    <span class="rr-status-inline {bcls}"><span class="rr-dot {bcls}"></span>{prov}</span>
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
            sources_html.push_str(&format!(
                r#"<div class="premise-item">
  <div class="link-row">
    <a href="/t/{slug}/ledger">{cit}</a>
    <span class="rr-status-inline {bcls}"><span class="rr-dot {bcls}"></span>{prov}</span>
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
            sources_html.push_str(&format!(
                r#"<div class="premise-item"><div class="link-row"><span class="rr-status-inline error"><code>{}</code> (undefined)</span></div>{foot}</div>"#,
                escape_html(raw_ref)
            ));
        }
    }
    if sources_html.is_empty() {
        sources_html.push_str(r#"<div class="small muted">No sources or excerpts linked.</div>"#);
    }

    let is_dead_end = doc.frontmatter.kind == CardKind::DeadEnd;

    let mut targets_section = String::new();
    if is_dead_end {
        let mut t_html = String::new();
        for t_raw in &doc.frontmatter.targets {
            let (tgt_t, tgt_c) = parse_card_ref(&td.slug, t_raw);
            if let (Some(tc), Some(tst)) = (ws.card(tgt_t, tgt_c), ws_eval.card(tgt_t, tgt_c)) {
                let disp_title = if tgt_t != td.slug {
                    format!("{tgt_t}: {}", tc.frontmatter.title)
                } else {
                    tc.frontmatter.title.clone()
                };
                let unlink = make_unlink_form("targets", t_raw, "target claim", &disp_title);
                let foot = if unlink.is_empty() {
                    String::new()
                } else {
                    format!(r#"<div class="premise-foot">{unlink}</div>"#)
                };
                let thread_prefix = if tgt_t != td.slug {
                    format!(
                        r#"<span class="rr-tag-prefix">{}/</span>"#,
                        escape_html(tgt_t)
                    )
                } else {
                    String::new()
                };
                let bcls = badge_class(tst.tone);
                t_html.push_str(&format!(
                    r#"<div class="premise-item">
  <div class="link-row">
    <a href="/t/{tt}/c/{tc}">{thread_prefix}{title}</a>
    <span class="rr-status-inline {bcls}"><span class="rr-dot {bcls}"></span>{lbl}</span>
  </div>
  {foot}
</div>"#,
                    tt = escape_html(tgt_t),
                    tc = escape_html(tgt_c),
                    title = escape_html(&tc.frontmatter.title),
                    lbl = escape_html(&tst.label),
                ));
            } else {
                let unlink = make_unlink_form("targets", t_raw, "target claim", t_raw);
                let foot = if unlink.is_empty() {
                    String::new()
                } else {
                    format!(r#"<div class="premise-foot">{unlink}</div>"#)
                };
                t_html.push_str(&format!(
                    r#"<div class="premise-item"><div class="link-row"><span class="rr-status-inline warning"><code>{}</code> (missing target)</span></div>{foot}</div>"#,
                    escape_html(t_raw)
                ));
            }
        }
        if t_html.is_empty() {
            t_html.push_str(
                r#"<div class="small muted">Thread-wide (no specific target claim).</div>"#,
            );
        }
        targets_section = format!(
            r#"<div class="rr-section">
        <div class="rr-head-row"><h2>Targets (attacked claims)</h2><span class="tabular">{nt}</span></div>
        {t_html}
      </div>"#,
            nt = doc.frontmatter.targets.len(),
        );
    }

    let mut downstream: Vec<(&str, &str, &ClaimDoc)> = Vec::new();
    for (ot_slug, otd) in &ws.threads {
        for (oid, other) in &otd.claims {
            if other.frontmatter.kind == CardKind::DeadEnd {
                continue;
            }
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
    let downstream_count = downstream.len();
    let mut downstream_html = String::new();
    for (ot_slug, oid, odoc) in downstream {
        let prefix = if ot_slug != td.slug {
            format!(
                r#"<span class="rr-tag-prefix">{}/</span>"#,
                escape_html(ot_slug)
            )
        } else {
            String::new()
        };
        downstream_html.push_str(&format!(
            r#"<div class="premise-item"><a href="/t/{ot}/c/{o}">{prefix}{t}</a></div>"#,
            ot = escape_html(ot_slug),
            o = escape_html(oid),
            t = escape_html(&odoc.frontmatter.title),
        ));
    }
    if downstream_html.is_empty() {
        downstream_html
            .push_str(r#"<div class="small muted">Nothing depends on this card yet.</div>"#);
    }

    // Pruned approaches attached to this live card (hidden from blind referee)
    let mut pruned_section = String::new();
    if !is_dead_end {
        let mut seen_dead: std::collections::BTreeSet<(String, String)> =
            std::collections::BTreeSet::new();
        let mut pruned_rows: Vec<(String, String, &'static str, &ClaimDoc)> = Vec::new();
        for (dt, dc, ddoc) in ws.dead_ends_targeting(&td.slug, cid_raw) {
            if seen_dead.insert((dt.to_string(), dc.to_string())) {
                pruned_rows.push((dt.to_string(), dc.to_string(), "×", ddoc));
            }
        }
        for (dt, dc, ddoc) in ws.dead_ends_branching_from(&td.slug, cid_raw) {
            if seen_dead.insert((dt.to_string(), dc.to_string())) {
                pruned_rows.push((dt.to_string(), dc.to_string(), "↘", ddoc));
            }
        }
        let mut pruned_list_html = String::new();
        for (dt, dc, role_glyph, ddoc) in &pruned_rows {
            let prefix = if dt != &td.slug {
                format!(r#"<span class="rr-tag-prefix">{}/</span>"#, escape_html(dt))
            } else {
                String::new()
            };
            let cx_tag = ws_eval
                .card(dt, dc)
                .map(|dst| crate::graph::card_status_glyph(dst).quiet_code)
                .filter(|c| !c.is_empty())
                .map(|c| format!(r#"<span class="mono t-mute dead-cx-tag">{c}</span>"#))
                .unwrap_or_default();
            let role_title = if *role_glyph == "×" {
                "Failed attack targeting this card"
            } else {
                "Failed branch depending on this card"
            };
            pruned_list_html.push_str(&format!(
                r#"<div class="premise-item premise-dead-row">
  <div class="link-row">
    <a href="/t/{dt_e}/c/{dc_e}"><span class="mono t-mute dead-role-glyph" title="{role_title}">{role_glyph}</span>{prefix}{title}</a>
    {cx_tag}
  </div>
</div>"#,
                dt_e = escape_html(dt),
                dc_e = escape_html(dc),
                title = escape_html(&ddoc.frontmatter.title),
            ));
        }
        if pruned_list_html.is_empty() {
            pruned_list_html.push_str(
                r#"<div class="small muted">No pruned approaches logged for this card.</div>"#,
            );
        }
        let log_dead_form = if mode.is_read_only() {
            String::new()
        } else {
            format!(
                r#"<details class="rr-subform rr-dead-add">
  <summary class="small"><a>+ Log dead end</a></summary>
  <form method="post" action="/t/{slug}/cards/new-dead-end" class="form-stack" style="margin-top:6px">
    <input type="hidden" name="csrf" value="{csrf_esc}" />
    <input type="hidden" name="source_card" value="{cid}" />
    <select name="relation" aria-label="Relation to current card">
      <option value="target">Failed attack on this card (target)</option>
      <option value="dep">Failed branch from this card (dep)</option>
    </select>
    <input type="text" name="title" placeholder="Dead-end approach title..." required />
    <textarea name="obstruction" rows="2" placeholder="Concrete obstruction or counterexample (optional)..."></textarea>
    <input type="text" name="revisit_when" placeholder="Revisit when... (optional)" />
    <button type="submit" class="rr-btn-compact">Log dead end</button>
  </form>
</details>"#
            )
        };
        pruned_section = format!(
            r#"<div class="rr-section">
        <div class="rr-head-row"><h2>Pruned approaches</h2><span class="small muted">hidden from referee &middot; <span class="tabular">{np}</span></span></div>
        {pruned_list_html}
        {log_dead_form}
      </div>"#,
            np = pruned_rows.len(),
        );
    }

    // Tab 3: Notation (Promoted out of Premises into its own 1-click tab)
    let mut notation_html = String::new();
    if !doc.frontmatter.conventions.is_empty() {
        notation_html.push_str(r#"<div class="conv-list">"#);
        for k in &doc.frontmatter.conventions {
            let k_esc = escape_html(k);
            let unlink_form = make_unlink_form("conventions", k, "convention", k);
            if let Some((cv, is_shared)) = ws.resolve_convention(&td.slug, k) {
                let def_html = render_markdown_in_workspace(&cv.definition, ws, &td.slug);
                let src_html = cv
                    .source_notation
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(|sn| {
                        format!(
                            r#"<div class="conv-src">Source: {}</div>"#,
                            render_markdown_in_workspace(sn.trim(), ws, &td.slug)
                        )
                    })
                    .unwrap_or_default();
                let scope_lbl = if is_shared { "shared" } else { "thread" };
                let anchor = if is_shared {
                    format!("shared-conv-{k_esc}")
                } else {
                    format!("conv-{k_esc}")
                };
                notation_html.push_str(&format!(
                    r#"<details class="conv-row">
  <summary class="conv-summary">
    <span class="conv-sym">{sym}</span>
    <span class="conv-key">{k_esc} &middot; {scope_lbl}</span>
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
                notation_html.push_str(&format!(
                    r#"<details class="conv-row">
  <summary class="conv-summary rr-status-inline error">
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
        notation_html.push_str("</div>");
    } else {
        notation_html.push_str(r#"<div class="small muted">No conventions linked yet.</div>"#);
    }

    // Separate link pickers: premises/sources inside Premises tab, conventions inside Notation tab
    let mut link_premise_section = String::new();
    let mut link_conv_section = String::new();
    if !mode.is_read_only() {
        let mut premise_optgroups = String::new();
        let existing_deps: std::collections::BTreeSet<CardKey> = doc
            .frontmatter
            .deps
            .iter()
            .map(|raw| {
                let (dt, dc) = parse_card_ref(&td.slug, raw);
                CardKey::new(dt, dc)
            })
            .collect();
        if is_dead_end {
            let existing_targets: std::collections::BTreeSet<CardKey> = doc
                .frontmatter
                .targets
                .iter()
                .map(|raw| {
                    let (tt, tc) = parse_card_ref(&td.slug, raw);
                    CardKey::new(tt, tc)
                })
                .collect();
            let mut tgt_opts: String = td
                .claims
                .iter()
                .filter(|(k, c)| {
                    k.as_str() != cid_raw
                        && c.frontmatter.kind != CardKind::DeadEnd
                        && !existing_targets.contains(&CardKey::new(&td.slug, k.as_str()))
                })
                .map(|(k, c)| {
                    format!(
                        r#"<option value="targets:{k}">{t}</option>"#,
                        k = escape_html(k),
                        t = escape_html(&c.frontmatter.title)
                    )
                })
                .collect();
            for (ot_slug, otd) in &ws.threads {
                if ot_slug == &td.slug {
                    continue;
                }
                for (ok, oc) in &otd.claims {
                    if oc.frontmatter.kind != CardKind::DeadEnd
                        && !existing_targets.contains(&CardKey::new(ot_slug.as_str(), ok.as_str()))
                    {
                        tgt_opts.push_str(&format!(
                            r#"<option value="targets:{ot}/{ok}">{ot}: {t}</option>"#,
                            ot = escape_html(ot_slug),
                            ok = escape_html(ok),
                            t = escape_html(&oc.frontmatter.title)
                        ));
                    }
                }
            }
            if !tgt_opts.is_empty() {
                premise_optgroups.push_str(&format!(
                    r#"<optgroup label="Target claims (attacked)">{tgt_opts}</optgroup>"#
                ));
            }
        }
        let dep_opts: String = td
            .claims
            .iter()
            .filter(|(k, c)| {
                k.as_str() != cid_raw
                    && c.frontmatter.kind != CardKind::DeadEnd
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
            premise_optgroups.push_str(&format!(
                r#"<optgroup label="Upstream cards (this thread)">{dep_opts}</optgroup>"#
            ));
        }

        let mut xdep_opts = String::new();
        for (ot_slug, otd) in &ws.threads {
            if ot_slug == &td.slug {
                continue;
            }
            for (ok, oc) in &otd.claims {
                if oc.frontmatter.kind != CardKind::DeadEnd
                    && !existing_deps.contains(&CardKey::new(ot_slug.as_str(), ok.as_str()))
                {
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
            premise_optgroups.push_str(&format!(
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
        let audited_pair = doc.frontmatter.audited_excerpt.as_deref().and_then(|ae| {
            let (s, e) = parse_source_ref(ae);
            e.map(|ex| (s, ex))
        });
        for (sid, ls) in &ws.library.index.sources {
            if let Some(ex_map) = ws.library.excerpts.get(sid) {
                for (ex, ex_doc) in ex_map {
                    let full = format!("{sid}#{ex}");
                    let is_audited_self = audited_pair == Some((sid.as_str(), ex.as_str()));
                    if !is_audited_self && !doc.frontmatter.sources.contains(&full) {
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
            premise_optgroups.push_str(&format!(
                r#"<optgroup label="Excerpts &amp; sources">{src_opts}</optgroup>"#
            ));
        }

        if !premise_optgroups.is_empty() {
            link_premise_section = format!(
                r#"<div class="rr-section">
  <details>
    <summary class="small"><a>+ Link premise or source</a></summary>
    <form method="post" action="/t/{slug}/c/{cid}/links" class="inline-picker">
      <input type="hidden" name="csrf" value="{csrf_esc}" />
      <input type="hidden" name="op" value="add" />
      <select name="packed" aria-label="Link premise">{premise_optgroups}</select>
      <button type="submit">Add</button>
    </form>
  </details>
</div>"#
            );
        }

        let conv_opts: String = ws
            .effective_conventions(&td.slug)
            .into_iter()
            .filter(|(k, _)| !doc.frontmatter.conventions.contains(k))
            .map(|(k, (cv, is_shared, _))| {
                let lbl = if is_shared {
                    format!("{} — {k} [shared]", cv.symbol)
                } else {
                    format!("{} — {k}", cv.symbol)
                };
                format!(
                    r#"<option value="conventions:{k}">{lbl}</option>"#,
                    k = escape_html(&k),
                    lbl = escape_html(&lbl)
                )
            })
            .collect();
        if !conv_opts.is_empty() {
            link_conv_section = format!(
                r#"<div class="rr-section">
  <details>
    <summary class="small"><a>+ Link convention</a></summary>
    <form method="post" action="/t/{slug}/c/{cid}/links" class="inline-picker">
      <input type="hidden" name="csrf" value="{csrf_esc}" />
      <input type="hidden" name="op" value="add" />
      <select name="packed" aria-label="Link convention">{conv_opts}</select>
      <button type="submit">Add</button>
    </form>
  </details>
</div>"#
            );
        }
    }

    let audited_excerpt_section = if let Some(ref raw_ae) = doc.frontmatter.audited_excerpt {
        let (ae_sid, ae_ex_opt) = parse_source_ref(raw_ae);
        let resolved_ex = ae_ex_opt.and_then(|ex_slug| {
            if ws.library.index.sources.contains_key(ae_sid) {
                ws.library
                    .excerpts
                    .get(ae_sid)
                    .and_then(|m| m.get(ex_slug))
                    .map(|ex_doc| (ex_slug, ex_doc))
            } else {
                None
            }
        });
        let lib_t_q = if mode.is_static_export() {
            String::new()
        } else {
            format!("?t={slug}")
        };
        let inner = if let Some((ex_slug, ex_doc)) = resolved_ex {
            format!(
                r#"<div class="premise-item"><div class="link-row"><a href="/library/{s}/e/{e}{lib_t_q}">{t}</a><span class="small muted"><code>{s}#{e}</code></span></div></div>"#,
                s = escape_html(ae_sid),
                e = escape_html(ex_slug),
                t = escape_html(&ex_doc.frontmatter.title),
            )
        } else {
            format!(
                r#"<div class="premise-item"><div class="link-row"><span class="rr-status-inline error"><code>{}</code> (missing excerpt)</span></div></div>"#,
                escape_html(raw_ae),
            )
        };
        format!(
            r#"<div class="rr-section">
        <div class="rr-head-row"><h2>Audited excerpt</h2></div>
        {inner}
      </div>"#
        )
    } else {
        String::new()
    };

    let is_claim = doc.frontmatter.kind == CardKind::Claim;
    let audit_count = doc.frontmatter.checks.len()
        + usize::from(is_claim && ev.and_then(|e| e.referee.as_ref()).is_some());
    let premises_count = doc.frontmatter.deps.len()
        + doc.frontmatter.sources.len()
        + downstream_count
        + if is_dead_end {
            doc.frontmatter.targets.len()
        } else {
            0
        };
    let notation_count = doc.frontmatter.conventions.len();
    let dead_has_non_cx_fail = is_dead_end
        && doc.frontmatter.checks.iter().any(|ch| {
            ch.kind != CheckKind::Falsification
                && ev
                    .and_then(|e| e.checks.get(&ch.id))
                    .is_some_and(|r| !r.passed)
        });
    let audit_dot = if (!is_dead_end && st.has_failed_check)
        || dead_has_non_cx_fail
        || st.statement_lock_broken
        || (is_claim
            && ev.and_then(|e| e.referee.as_ref()).is_some_and(|r| {
                r.verdict == RefereeVerdict::Fail || r.verdict == RefereeVerdict::Gap
            })) {
        r#"<span class="rr-dot error"></span>"#
    } else if !blocker_items.is_empty() || (is_claim && st.referee_stale) {
        r#"<span class="rr-dot warning"></span>"#
    } else {
        ""
    };
    let default_tab = if matches!(
        doc.frontmatter.kind,
        CardKind::Definition | CardKind::DeadEnd
    ) && doc.frontmatter.checks.is_empty()
    {
        "premises"
    } else {
        "audit"
    };
    let upstream_heading = if is_dead_end {
        "Branched from (upstream deps)"
    } else {
        "Upstream cards"
    };
    let downstream_section = if is_dead_end && downstream_count == 0 {
        String::new()
    } else {
        let heading = if is_dead_end {
            "Used by (blocked — active cards depend on this DEAD card)"
        } else {
            "Used by (staled on edit)"
        };
        format!(
            r#"<div class="rr-section">
        <div class="rr-head-row"><h2>{heading}</h2><span class="tabular">{nu}</span></div>
        {downstream_html}
      </div>"#,
            nu = downstream_count,
        )
    };
    let audit_active = if default_tab == "audit" {
        " active"
    } else {
        ""
    };
    let premises_active = if default_tab == "premises" {
        " active"
    } else {
        ""
    };
    let audit_count_html = if audit_count > 0 {
        format!(r#"<span class="rr-tab-count">{audit_count}</span>"#)
    } else {
        String::new()
    };

    let right_html = format!(
        r#"  {blockers_block}
  {actions_block}
  <div class="rr-tabs" role="tablist" aria-label="Card inspector" data-default-tab="{default_tab}" data-card-kind="{kind}">
    <button type="button" role="tab" class="rr-tab{audit_active}" data-rr-tab="audit" aria-selected="{audit_sel}" onclick="setRightRailTab('audit')">Audit{audit_count_html}{audit_dot}</button>
    <button type="button" role="tab" class="rr-tab{premises_active}" data-rr-tab="premises" aria-selected="{prem_sel}" onclick="setRightRailTab('premises')">Premises<span class="rr-tab-count">{premises_count}</span></button>
    <button type="button" role="tab" class="rr-tab" data-rr-tab="notation" aria-selected="false" onclick="setRightRailTab('notation')">Notation<span class="rr-tab-count">{notation_count}</span></button>
  </div>
  <div class="rr-body">
    <div class="rr-panel{audit_active}" data-rr-panel="audit">
      <div class="rr-section">
        <div class="rr-head-row"><h2>Bound checks</h2><span class="tabular">{nc}</span></div>
        {checks_html}
      </div>
      <div class="rr-section" id="rr-referee-section">
        <div class="rr-head-row"><h2>Referee &amp; sign-off</h2></div>
        {ref_html}
      </div>
    </div>
    <div class="rr-panel{premises_active}" data-rr-panel="premises">
      {audited_excerpt_section}
      {targets_section}
      <div class="rr-section">
        <div class="rr-head-row"><h2>{upstream_heading}</h2><span class="tabular">{nd}</span></div>
        {upstream_html}
      </div>
      <div class="rr-section">
        <div class="rr-head-row"><h2>Cited sources &amp; excerpts</h2><span class="tabular">{ns}</span></div>
        {sources_html}
      </div>
      {downstream_section}
      {pruned_section}
      {link_premise_section}
    </div>
    <div class="rr-panel" data-rr-panel="notation">
      <div class="rr-section">
        <div class="rr-head-row"><h2>Linked notation</h2><a href="/t/{slug}/ledger">Full ledger &rarr;</a></div>
        {notation_html}
      </div>
      {link_conv_section}
    </div>
  </div>"#,
        kind = doc.frontmatter.kind,
        audit_sel = if default_tab == "audit" {
            "true"
        } else {
            "false"
        },
        prem_sel = if default_tab == "premises" {
            "true"
        } else {
            "false"
        },
        nc = doc.frontmatter.checks.len(),
        nd = doc.frontmatter.deps.len(),
        ns = doc.frontmatter.sources.len(),
    );

    ClaimPanes {
        title: format!("{} — {} — autocrank", doc.frontmatter.title, td.slug),
        thread: td.slug.clone(),
        card_id: cid_raw.to_string(),
        center_html,
        right_html,
    }
}

/// Full 16:9 three-column card workbench (direct actions in right rail, workspace-wide Merkle DAG).
#[expect(
    clippy::too_many_arguments,
    reason = "workbench SSR page renderer; consolidate into view context struct in P2-21"
)]
pub fn render_claim_workbench(
    ws: &Workspace,
    td: &ThreadData,
    ws_eval: &WorkspaceEvaluation,
    drivers: &DriversFile,
    claim_id: Option<&str>,
    filter: &str,
    show_inactive: bool,
    flash: Option<&str>,
    err_flash: Option<&str>,
    active_job: Option<(&str, bool)>,
    chrome: PageChrome<'_>,
) -> String {
    let mode = chrome.mode;
    let csrf_token = chrome.csrf_token;
    let left_rail = render_left_rail(
        ws,
        td,
        ws_eval,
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
<aside class="right-rail rr-pad">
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
        let body_inner = format!(
            r#"<div class="shell-3col">{left_rail}<div class="sash" data-sash="left" role="separator" aria-orientation="vertical" aria-label="Resize cards sidebar" title="Drag to resize · <120px to collapse · double-click to reset ([)"><span class="sash-tip"></span></div>{empty_center}</div>"#
        );
        return page_shell(ws, td, "workbench", &td.slug, chrome, &body_inner);
    };

    let panes = render_claim_panes(
        ws, td, ws_eval, drivers, cid_raw, flash, err_flash, active_job, mode, csrf_token,
    );
    let slug_esc = escape_html(&td.slug);
    let body_inner = format!(
        r#"<div class="shell-3col" data-wb-thread="{slug_esc}">{left_rail}<div class="sash" data-sash="left" role="separator" aria-orientation="vertical" aria-label="Resize cards sidebar" title="Drag to resize · <120px to collapse · double-click to reset ([)"><span class="sash-tip"></span></div><section class="center-pane" id="wb-center">{center}</section><div class="sash right-sash" data-sash="right" role="separator" aria-orientation="vertical" aria-label="Resize audit sidebar" title="Drag to resize · <120px to collapse · double-click to reset (])"><span class="sash-tip"></span></div><aside class="right-rail" id="wb-right">{right}</aside></div>"#,
        center = panes.center_html,
        right = panes.right_html,
    );
    page_shell(
        ws,
        td,
        "workbench",
        &format!("{} — {}", td.claims[cid_raw].frontmatter.title, td.slug),
        chrome,
        &body_inner,
    )
}
