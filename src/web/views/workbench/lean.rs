use super::ClaimPaneCtx;
use crate::markdown::escape_html;
use crate::merkle::is_check_receipt_current_cached;
use crate::model::*;
use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeMap, BTreeSet};

/// Reusable Lean declaration index and file/closure cache shared across multi-card renders
/// (e.g. `autocrank export`) so `LeanDeclIndex::build` and `.lean` file reads run once instead of
/// once per card.
#[derive(Default)]
pub struct WorkbenchLeanCache {
    decl_index: OnceCell<crate::lean::LeanDeclIndex>,
    advisory_cache: RefCell<crate::lean::LeanAdvisoryCache>,
}

impl WorkbenchLeanCache {
    fn decl_index(&self, ws: &crate::workspace::Workspace) -> &crate::lean::LeanDeclIndex {
        self.decl_index.get_or_init(|| {
            crate::lean::LeanDeclIndex::build_with_cache(ws, &mut self.advisory_cache.borrow_mut())
        })
    }
}

pub(super) struct LeanPaneRender {
    pub(super) html: String,
    pub(super) has_pane: bool,
    pub(super) file_idx_by_canon: BTreeMap<std::path::PathBuf, usize>,
    pub(super) target_line_by_check: BTreeMap<String, usize>,
}

fn render_lean_imports_bar(
    decl_index: &crate::lean::LeanDeclIndex,
    advisories: &[crate::lean::LeanAdvisory],
    idx: usize,
    closure: &crate::lean::LeanImportClosure,
) -> String {
    let show_advisories = idx == 0 && !advisories.is_empty();
    if closure.imports.is_empty() && !show_advisories {
        return String::new();
    }
    let mut list_items = String::new();
    for imp_rel in closure.imports.keys() {
        let owners_html = decl_index
            .by_file
            .get(imp_rel)
            .map(|rows| {
                let mut seen_cards: BTreeSet<(String, String)> = BTreeSet::new();
                let mut links = Vec::new();
                for (_, owner) in rows {
                    if seen_cards.insert((owner.thread.clone(), owner.card_id.clone())) {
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
        list_items.push_str(r#"<li class="t-warn">Import scan reached 256-file cap.</li>"#);
    }
    if show_advisories {
        for adv in advisories {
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
}

pub(super) fn render_lean_column(ctx: &ClaimPaneCtx<'_>) -> LeanPaneRender {
    let bound_lean_files = crate::lean::card_bound_lean_files(ctx.ws, &ctx.td.slug, ctx.cid_raw);
    let mut file_idx_by_canon: BTreeMap<std::path::PathBuf, usize> = BTreeMap::new();
    let mut target_line_by_check: BTreeMap<String, usize> = BTreeMap::new();
    if bound_lean_files.is_empty() {
        return LeanPaneRender {
            html: String::new(),
            has_pane: false,
            file_idx_by_canon,
            target_line_by_check,
        };
    }

    const MAX_LEAN_VIEW_BYTES: usize = 256 * 1024;
    let local_cache;
    let lc = match ctx.render_cache {
        Some(rc) => &rc.lean,
        None => {
            local_cache = WorkbenchLeanCache::default();
            &local_cache
        }
    };
    let decl_index = lc.decl_index(ctx.ws);
    let advisories = crate::lean::collect_card_lean_advisories_with_cache(
        ctx.ws,
        decl_index,
        &ctx.td.slug,
        ctx.cid_raw,
        &mut lc.advisory_cache.borrow_mut(),
    );
    let mut file_opts = String::new();
    let mut panels_html = String::new();
    let mut any_target_line = false;

    for (idx, (rel_path, abs_path, mod_opt)) in bound_lean_files.iter().enumerate() {
        let canon_key = abs_path.canonicalize().unwrap_or_else(|_| abs_path.clone());
        file_idx_by_canon.insert(canon_key.clone(), idx);
        file_opts.push_str(&format!(
            r#"<option value="{idx}">{p}</option>"#,
            p = escape_html(rel_path)
        ));

        let (raw_opt, decls, closure) = {
            let mut adv_cache = lc.advisory_cache.borrow_mut();
            let raw_opt = adv_cache.raw_text(abs_path).map(str::to_string);
            let decls = adv_cache.decls_for(abs_path).to_vec();
            let closure = adv_cache
                .closure_for(&ctx.ws.root, &ctx.td.dir, abs_path, mod_opt.as_deref())
                .clone();
            (raw_opt, decls, closure)
        };

        let mut file_targets: Vec<(String, Option<usize>)> = Vec::new();
        let mut seen_t: BTreeSet<String> = BTreeSet::new();
        let mut matching_checks: Vec<&CheckSpec> = Vec::new();
        for ch in &ctx.doc.frontmatter.checks {
            if ch.kind == CheckKind::FormalProof
                && let Ok(p) = crate::workspace::safe_join(&ctx.td.dir, &ch.path)
                && p.canonicalize().unwrap_or(p) == canon_key
            {
                matching_checks.push(ch);
                if let Some(ref t) = ch.target {
                    let ln = crate::lean::find_decl_line(&decls, t);
                    if let Some(l) = ln {
                        target_line_by_check.insert(ch.id.clone(), l);
                    }
                    if seen_t.insert(t.clone()) {
                        file_targets.push((t.clone(), ln));
                    }
                }
            }
        }
        let is_primary_lean_file = ctx
            .doc
            .frontmatter
            .lean_file
            .as_deref()
            .and_then(|lf| crate::workspace::safe_join(&ctx.td.dir, lf).ok())
            .is_some_and(|p| p.canonicalize().unwrap_or(p) == canon_key)
            || idx == 0;
        if is_primary_lean_file {
            for ld in &ctx.doc.frontmatter.lean_decls {
                if seen_t.insert(ld.clone()) {
                    let ln = crate::lean::find_decl_line(&decls, ld);
                    file_targets.push((ld.clone(), ln));
                }
            }
        }

        let target_lines: BTreeSet<usize> = file_targets.iter().filter_map(|(_, l)| *l).collect();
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
            let rec = ctx.ev.and_then(|e| e.checks.get(&ch.id));
            let (cls, lbl) = match rec {
                None => ("muted", "Unrun"),
                Some(r) if !is_check_receipt_current_cached(ctx.td, ch, r, ctx.st) => (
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

        let imports_bar = render_lean_imports_bar(decl_index, &advisories, idx, &closure);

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
    let html = format!(
        r#"<div class="ws-lean-col">
  <div class="col-bar">
    <span>{header_left}</span>
    {jump_btn}
  </div>
  {panels_html}
</div>"#
    );

    LeanPaneRender {
        html,
        has_pane: true,
        file_idx_by_canon,
        target_line_by_check,
    }
}
