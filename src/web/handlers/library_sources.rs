use super::library::append_thread_param;
use crate::library::{
    EditSourceOpts, ManualSourceOpts, PdfAddOptions, SourceTarget, add_arxiv_source,
    add_doi_source, add_grouped_reference_excerpt, add_reference_source, add_url_pdf_with_options,
    classify_source_target, edit_library_source, import_bibtex_str,
};
use crate::model::SourceKind;
use crate::web::http::{json_error, verify_mutation, wants_json};
use crate::web::state::AppState;
use crate::web::types::percent_encode_query;
use crate::workspace::{is_valid_slug, safe_join};
use axum::{
    Form,
    extract::{Path as AxPath, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use std::sync::Arc;

fn redirect_lib_err_t(msg: &str, t: Option<&str>, root: &std::path::Path) -> Response {
    let clipped: String = msg.chars().take(280).collect();
    let url = append_thread_param(
        &format!("/library?err={}", percent_encode_query(&clipped)),
        t,
        root,
    );
    Redirect::to(&url).into_response()
}

fn redirect_source_err(
    source: &str,
    excerpt: Option<&str>,
    msg: &str,
    t: Option<&str>,
    root: &std::path::Path,
) -> Response {
    let clipped: String = msg.chars().take(280).collect();
    let base = match excerpt {
        Some(ex) => format!(
            "/library/{source}/e/{ex}?err={}",
            percent_encode_query(&clipped)
        ),
        None => format!("/library/{source}?err={}", percent_encode_query(&clipped)),
    };
    let url = append_thread_param(&base, t, root);
    Redirect::to(&url).into_response()
}

fn redirect_added(
    slug: &str,
    msg_q: &str,
    flagged: bool,
    t: Option<&str>,
    root: &std::path::Path,
) -> Response {
    let base = if flagged {
        format!("/library/{slug}")
    } else {
        format!("/library/{slug}?msg={msg_q}")
    };
    Redirect::to(&append_thread_param(&base, t, root)).into_response()
}

fn format_bibtex_import_response(
    root: &std::path::Path,
    raw_bibtex: &str,
    unref: bool,
    t_opt: Option<&str>,
    json_mode: bool,
) -> Response {
    match import_bibtex_str(root, raw_bibtex, None, None, None, unref) {
        Ok(rep) => {
            if let Some((first_slug, _)) = rep.added.first() {
                let skip_part = if rep.skipped.is_empty() {
                    String::new()
                } else {
                    format!(" ({} skipped)", rep.skipped.len())
                };
                let msg = format!("Imported {} BibTeX source(s){skip_part}", rep.added.len());
                if json_mode {
                    return axum::Json(serde_json::json!({
                        "ok": true,
                        "source": first_slug,
                        "added": rep.added.iter().map(|(s, _)| s).collect::<Vec<_>>(),
                        "skipped": rep.skipped.len(),
                        "msg": msg,
                    }))
                    .into_response();
                }
                redirect_added(first_slug, &percent_encode_query(&msg), false, t_opt, root)
            } else {
                let reason = rep
                    .skipped
                    .first()
                    .map(|(k, r)| format!("Skipped `{k}` ({r})"))
                    .unwrap_or_else(|| "All BibTeX entries already exist.".to_string());
                if json_mode {
                    return json_error(StatusCode::BAD_REQUEST, reason);
                }
                redirect_lib_err_t(&reason, t_opt, root)
            }
        }
        Err(e) => {
            if json_mode {
                json_error(StatusCode::BAD_REQUEST, e.to_string())
            } else {
                redirect_lib_err_t(&e.to_string(), t_opt, root)
            }
        }
    }
}

async fn handle_quick_source_target(
    root: &std::path::Path,
    raw_target: &str,
    t_opt: Option<&str>,
    json_mode: bool,
) -> Response {
    let err_out = |msg: &str| {
        if json_mode {
            json_error(StatusCode::BAD_REQUEST, msg)
        } else {
            redirect_lib_err_t(msg, t_opt, root)
        }
    };
    let ok_src = |slug: &str, msg_plain: &str, msg_q: &str, flagged: bool| {
        if json_mode {
            axum::Json(serde_json::json!({
                "ok": true,
                "source": slug,
                "excerpt": serde_json::Value::Null,
                "flagged": flagged,
                "msg": msg_plain,
            }))
            .into_response()
        } else {
            redirect_added(slug, msg_q, flagged, t_opt, root)
        }
    };
    match classify_source_target(raw_target, false) {
        SourceTarget::Empty => err_out(
            "Enter an arXiv ID, DOI, Stacks/Kerodon/Mathlib reference, PDF URL, or BibTeX entry.",
        ),
        SourceTarget::InlineBibtex(bib) => {
            format_bibtex_import_response(root, &bib, false, t_opt, json_mode)
        }
        SourceTarget::Arxiv { id: aid, doi, .. } => {
            match add_arxiv_source(root, &aid, None).await {
                Ok((slug, src)) => {
                    if let Some(d) = doi
                        && let Err(e) = crate::library::mutate_library_index(root, |idx| {
                            if let Some(s) = idx.sources.get_mut(&slug) {
                                s.doi = Some(d);
                            }
                            Ok(())
                        })
                    {
                        return err_out(&e.to_string());
                    }
                    ok_src(
                        &slug,
                        "Added arXiv source",
                        "Added%20arXiv%20source",
                        !src.scan_flags.is_empty(),
                    )
                }
                Err(e) => err_out(&e.to_string()),
            }
        }
        SourceTarget::GroupedRef {
            spec: grouped,
            label,
            locator: loc,
        } => match add_grouped_reference_excerpt(root, &grouped, None, None, None) {
            Ok(out) => {
                let verb = if out.reused_excerpt {
                    "Opened"
                } else {
                    "Added"
                };
                let msg = format!("{verb} {label} {loc}");
                if json_mode {
                    return axum::Json(serde_json::json!({
                        "ok": true,
                        "source": out.source_id,
                        "excerpt": out.excerpt_slug,
                        "flagged": false,
                        "msg": msg,
                    }))
                    .into_response();
                }
                let base = if let Some(ex) = out.excerpt_slug {
                    format!(
                        "/library/{}/e/{ex}?msg={}",
                        out.source_id,
                        percent_encode_query(&msg)
                    )
                } else {
                    format!(
                        "/library/{}?msg={}",
                        out.source_id,
                        percent_encode_query(&msg)
                    )
                };
                let url = append_thread_param(&base, t_opt, root);
                Redirect::to(&url).into_response()
            }
            Err(e) => err_out(&e.to_string()),
        },
        SourceTarget::Doi(_) => {
            match add_doi_source(root, raw_target.trim(), None, None, None, false).await {
                Ok((slug, src)) => ok_src(
                    &slug,
                    "Added DOI source",
                    "Added%20DOI%20source",
                    !src.scan_flags.is_empty(),
                ),
                Err(e) => err_out(&e.to_string()),
            }
        }
        SourceTarget::UrlPdf(url) => {
            match add_url_pdf_with_options(root, &url, &PdfAddOptions::default()).await {
                Ok((slug, src)) => ok_src(
                    &slug,
                    "Added PDF source",
                    "Added%20PDF%20source",
                    !src.scan_flags.is_empty(),
                ),
                Err(e) => err_out(&e.to_string()),
            }
        }
        SourceTarget::LocalPath(_) | SourceTarget::Unknown => err_out(
            "Unrecognized target. Enter an arXiv ID, DOI (`10.xxxx/...`), `stacks:<TAG>`, `kerodon:<TAG>`, `mathlib:<Decl>`, direct PDF URL, or paste BibTeX (`@...`). For manual books or notes switch to Manual reference in `+ Add source`.",
        ),
    }
}

#[derive(Deserialize, Default)]
pub struct AddSourceForm {
    csrf: String,
    #[serde(default)]
    mode: String,
    #[serde(default)]
    target: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    id: String,
    #[serde(default)]
    citation: String,
    #[serde(default)]
    doi: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    identifier: String,
    #[serde(default)]
    ref_note: String,
    #[serde(default)]
    unrefereed: Option<String>,
    #[serde(default)]
    bibtex: String,
    #[serde(default)]
    t: Option<String>,
}

pub async fn library_add_source_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Form(form): Form<AddSourceForm>,
) -> Response {
    let json_mode = wants_json(&headers);
    if let Err((code, msg)) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return if json_mode {
            json_error(code, msg)
        } else {
            (code, msg).into_response()
        };
    }
    let unref = matches!(
        form.unrefereed
            .as_deref()
            .map(str::trim)
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("1" | "true" | "on" | "yes")
    );
    let t_opt = form.t.as_deref();
    match form.mode.trim() {
        "manual" => {
            let kind = SourceKind::parse(&form.kind).unwrap_or(SourceKind::Reference);
            fn opt_str(s: &str) -> Option<&str> {
                let t = s.trim();
                (!t.is_empty()).then_some(t)
            }
            match add_reference_source(
                &state.root,
                &ManualSourceOpts {
                    id: opt_str(&form.id),
                    kind,
                    citation: form.citation.trim(),
                    doi: opt_str(&form.doi),
                    url: opt_str(&form.url),
                    identifier: opt_str(&form.identifier),
                    ref_note: opt_str(&form.ref_note),
                    bibtex: None,
                    unrefereed: unref,
                    transcript: None,
                },
            ) {
                Ok((slug, _)) => {
                    if json_mode {
                        return axum::Json(serde_json::json!({
                            "ok": true,
                            "source": slug,
                            "excerpt": serde_json::Value::Null,
                            "msg": "Added reference source",
                        }))
                        .into_response();
                    }
                    let url = append_thread_param(
                        &format!("/library/{slug}?msg=Added%20reference%20source"),
                        t_opt,
                        &state.root,
                    );
                    Redirect::to(&url).into_response()
                }
                Err(e) => {
                    if json_mode {
                        json_error(StatusCode::BAD_REQUEST, e.to_string())
                    } else {
                        redirect_lib_err_t(&e.to_string(), t_opt, &state.root)
                    }
                }
            }
        }
        "bibtex" => {
            format_bibtex_import_response(&state.root, &form.bibtex, unref, t_opt, json_mode)
        }
        _ => handle_quick_source_target(&state.root, &form.target, t_opt, json_mode).await,
    }
}

#[derive(Deserialize, Default)]
pub struct EditSourceForm {
    csrf: String,
    #[serde(default)]
    citation: String,
    #[serde(default)]
    kind: String,
    #[serde(default)]
    doi: String,
    #[serde(default)]
    url: String,
    #[serde(default)]
    identifier: String,
    #[serde(default)]
    ref_note: String,
    #[serde(default)]
    t: Option<String>,
    #[serde(default)]
    excerpt: Option<String>,
}

pub async fn library_edit_source_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(source): AxPath<String>,
    Form(form): Form<EditSourceForm>,
) -> Response {
    let json_mode = wants_json(&headers);
    if let Err((code, msg)) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return if json_mode {
            json_error(code, msg)
        } else {
            (code, msg).into_response()
        };
    }
    if !is_valid_slug(&source) {
        return if json_mode {
            json_error(StatusCode::BAD_REQUEST, "Invalid source slug")
        } else {
            (StatusCode::BAD_REQUEST, "Invalid source slug").into_response()
        };
    }
    let t_opt = form.t.as_deref();
    let valid_excerpt: Option<&str> = form.excerpt.as_deref().map(str::trim).filter(|ex| {
        !ex.is_empty()
            && is_valid_slug(ex)
            && safe_join(
                &state.root.join("library").join("excerpts"),
                &format!("{source}/{ex}.md"),
            )
            .is_ok_and(|p| p.is_file())
    });
    let parsed_kind = if form.kind.trim().is_empty() {
        None
    } else {
        match SourceKind::parse(&form.kind) {
            Some(k) => Some(k),
            None => {
                let m = format!("Invalid source kind `{}`", form.kind.trim());
                return if json_mode {
                    json_error(StatusCode::BAD_REQUEST, m)
                } else {
                    redirect_source_err(&source, valid_excerpt, &m, t_opt, &state.root)
                };
            }
        }
    };
    match edit_library_source(
        &state.root,
        &source,
        &EditSourceOpts {
            citation: Some(&form.citation),
            kind: parsed_kind,
            doi: Some(&form.doi),
            url: Some(&form.url),
            identifier: Some(&form.identifier),
            ref_note: Some(&form.ref_note),
        },
    ) {
        Ok((_, citation_changed)) => {
            let msg = if citation_changed {
                "Updated source metadata (citation changed; citing card hashes recomputed)"
            } else {
                "Updated source metadata"
            };
            if json_mode {
                return axum::Json(serde_json::json!({
                    "ok": true,
                    "source": source,
                    "citation_changed": citation_changed,
                    "msg": msg,
                }))
                .into_response();
            }
            let base = match valid_excerpt {
                Some(ex) => format!("/library/{source}/e/{ex}?msg={}", percent_encode_query(msg)),
                None => format!("/library/{source}?msg={}", percent_encode_query(msg)),
            };
            let url = append_thread_param(&base, t_opt, &state.root);
            Redirect::to(&url).into_response()
        }
        Err(e) => {
            if json_mode {
                json_error(StatusCode::BAD_REQUEST, e.to_string())
            } else {
                redirect_source_err(&source, valid_excerpt, &e.to_string(), t_opt, &state.root)
            }
        }
    }
}

#[derive(Deserialize)]
pub struct SaveSourceScopePayload {
    #[serde(default)]
    pub standing_assumptions: String,
    #[serde(default)]
    pub defaults_text: String,
}

/// `POST /library/{source}/scope`: update source-level `standing_assumptions` and `[defaults]`
/// via the canonical `conventions_ops` ambient-scope path (rejecting locked citing cards).
pub async fn library_save_source_scope_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(source): AxPath<String>,
    axum::Json(payload): axum::Json<SaveSourceScopePayload>,
) -> Response {
    if let Err((code, msg)) = verify_mutation(&state, &headers, None) {
        return json_error(code, msg);
    }
    if !is_valid_slug(&source) {
        return json_error(StatusCode::BAD_REQUEST, "Invalid source slug");
    }
    let mut defaults = std::collections::BTreeMap::new();
    for (idx, raw_line) in payload
        .defaults_text
        .replace("\r\n", "\n")
        .lines()
        .enumerate()
    {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            return json_error(
                StatusCode::BAD_REQUEST,
                format!("Line {} in defaults must be `key = value`", idx + 1),
            );
        };
        let kt = k.trim();
        let vt = v.trim().trim_matches('"');
        if let Err(e) = crate::conventions::validate_default_assignment(kt, vt, true) {
            return json_error(StatusCode::BAD_REQUEST, format!("Line {}: {e}", idx + 1));
        }
        defaults.insert(kt.to_string(), vt.to_string());
    }
    let sa_clean = payload.standing_assumptions.replace("\r\n", "\n");
    let sa_trimmed = sa_clean.trim();
    if !sa_trimmed.is_empty()
        && let Err(e) = crate::fsutil::validate_no_control_bytes(sa_trimmed, "Standing assumptions")
    {
        return json_error(StatusCode::BAD_REQUEST, e.to_string());
    }
    let patch = crate::workspace_ops::AmbientScopePatch {
        standing_assumptions: Some((!sa_trimmed.is_empty()).then(|| sa_trimmed.to_string())),
        replace_root_assumptions: None,
        replace_defaults: Some(defaults),
        set_default: None,
    };
    let target = crate::workspace_ops::AmbientScopeTarget::Source(&source);
    let _g = state.evidence_lock.lock().await;
    if let Ok(ws_loaded) = crate::workspace::Workspace::load(&state.root)
        && let Ok(prev) =
            crate::workspace_ops::preview_ambient_scope_edit(&ws_loaded, target, &patch)
        && prev.locked_cards > 0
    {
        let msg = if prev.locked_cards == 1 {
            format!(
                "Cannot modify standing setup while 1 citing card is statement-locked ({}); unlock it first.",
                prev.locked_samples.join(", ")
            )
        } else {
            format!(
                "Cannot modify standing setup while {} citing cards are statement-locked ({}); unlock them first.",
                prev.locked_cards,
                prev.locked_samples.join(", ")
            )
        };
        return json_error(StatusCode::CONFLICT, msg);
    }
    match crate::workspace_ops::apply_ambient_scope_edit(&state.root, target, &patch) {
        Ok(impact) => {
            let msg = if impact.affected_cards > 0 {
                let card_w = if impact.affected_cards == 1 {
                    "card"
                } else {
                    "cards"
                };
                format!(
                    "Saved source standing setup ({} {card_w} affected, {} stale)",
                    impact.affected_cards, impact.stale_cards
                )
            } else {
                "Saved source standing setup".to_string()
            };
            axum::Json(serde_json::json!({
                "ok": true,
                "source": source,
                "affected_cards": impact.affected_cards,
                "stale_cards": impact.stale_cards,
                "msg": msg,
            }))
            .into_response()
        }
        Err(e) => json_error(StatusCode::BAD_REQUEST, e.to_string()),
    }
}

#[derive(Deserialize)]
pub struct LibraryBulkRemovePayload {
    pub targets: Vec<String>,
    #[serde(default)]
    pub dry_run: bool,
    #[serde(default)]
    pub allow_verified: bool,
}

#[derive(serde::Serialize)]
struct BulkRemoveBlockedItem {
    target: String,
    reason: String,
}

fn parse_remove_target(raw: &str) -> Result<(String, Option<String>), String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("empty target".to_string());
    }
    match trimmed.split_once('#') {
        Some((s, e)) => {
            let st = s.trim();
            let et = e.trim();
            if !is_valid_slug(st) || !is_valid_slug(et) {
                return Err(format!("invalid excerpt target `{trimmed}`"));
            }
            Ok((st.to_string(), Some(et.to_string())))
        }
        None => {
            if !is_valid_slug(trimmed) {
                return Err(format!("invalid source target `{trimmed}`"));
            }
            Ok((trimmed.to_string(), None))
        }
    }
}

#[derive(serde::Serialize)]
struct BulkRemoveOutcome {
    removed: Vec<String>,
    blocked: Vec<BulkRemoveBlockedItem>,
    verified_excerpts: usize,
}

struct BulkTargetPlan {
    key: String,
    sid: String,
    ex_opt: Option<String>,
    verified_count: usize,
    impact: crate::workspace_ops::LibraryRefImpact,
}

fn format_ref_block_reason(
    key: &str,
    impact: &crate::workspace_ops::LibraryRefImpact,
    remaining_ctx: usize,
) -> String {
    format!(
        "refusing to remove `{key}`: referenced by {} card(s), {} audit card(s), {} excerpt(s) (pass `--force` to override)",
        impact.citing_cards.len(),
        impact.audited_by_cards.len(),
        remaining_ctx
    )
}

fn count_remaining_context(
    impact: &crate::workspace_ops::LibraryRefImpact,
    accepted_keys: &std::collections::BTreeSet<String>,
    accepted_sources: &std::collections::BTreeSet<String>,
) -> usize {
    impact
        .context_excerpts
        .iter()
        .filter(|ctx| {
            let src_part = ctx.split('#').next().unwrap_or("");
            !accepted_keys.contains(ctx.as_str()) && !accepted_sources.contains(src_part)
        })
        .count()
}

fn plan_bulk_remove_targets(
    ws: &crate::workspace::Workspace,
    normalized: &[(String, String, Option<String>)],
    allow_verified: bool,
) -> (Vec<BulkTargetPlan>, Vec<BulkRemoveBlockedItem>) {
    let lib = &ws.library;
    let mut pending = Vec::new();
    let mut blocked = Vec::new();

    for (key, sid, ex_opt) in normalized {
        if !lib.index.sources.contains_key(sid) {
            blocked.push(BulkRemoveBlockedItem {
                target: key.clone(),
                reason: format!("unknown library source `{sid}`"),
            });
            continue;
        }
        let verified_count = if let Some(ex) = ex_opt {
            if lib.excerpts.get(sid).and_then(|m| m.get(ex)).is_none() {
                blocked.push(BulkRemoveBlockedItem {
                    target: key.clone(),
                    reason: format!("unknown excerpt `{key}`"),
                });
                continue;
            }
            let is_ver = lib.effective_excerpt_status(sid, ex)
                == crate::library::EffectiveExcerptStatus::Verified;
            if is_ver && !allow_verified {
                blocked.push(BulkRemoveBlockedItem {
                    target: key.clone(),
                    reason: "verified excerpt cannot be bulk-discarded".to_string(),
                });
                continue;
            }
            usize::from(is_ver)
        } else {
            let v_cnt = lib
                .excerpts
                .get(sid)
                .map(|m| {
                    m.keys()
                        .filter(|ex| {
                            lib.effective_excerpt_status(sid, ex)
                                == crate::library::EffectiveExcerptStatus::Verified
                        })
                        .count()
                })
                .unwrap_or(0);
            if v_cnt > 0 && !allow_verified {
                blocked.push(BulkRemoveBlockedItem {
                    target: key.clone(),
                    reason: format!("contains {v_cnt} verified excerpt(s)"),
                });
                continue;
            }
            v_cnt
        };

        let impact = crate::workspace_ops::collect_source_ref_impact_in_workspace(
            ws,
            sid,
            ex_opt.as_deref(),
        );
        if !impact.citing_cards.is_empty() || !impact.audited_by_cards.is_empty() {
            blocked.push(BulkRemoveBlockedItem {
                target: key.clone(),
                reason: format_ref_block_reason(key, &impact, impact.context_excerpts.len()),
            });
            continue;
        }
        pending.push(BulkTargetPlan {
            key: key.clone(),
            sid: sid.clone(),
            ex_opt: ex_opt.clone(),
            verified_count,
            impact,
        });
    }
    (pending, blocked)
}

/// Peel removable leaves iteratively so intra-batch context chains and mixed
/// `<source>` + `<source>#<excerpt>` selections behave identically in dry_run and live runs.
fn peel_bulk_remove_order(
    mut pending: Vec<BulkTargetPlan>,
    blocked: &mut Vec<BulkRemoveBlockedItem>,
) -> Vec<BulkTargetPlan> {
    let mut accepted_order: Vec<BulkTargetPlan> = Vec::new();
    let mut accepted_keys = std::collections::BTreeSet::new();
    let mut accepted_sources = std::collections::BTreeSet::new();

    loop {
        let mut progressed = false;
        let mut still_pending = Vec::with_capacity(pending.len());
        for item in pending {
            if item.ex_opt.is_some() && accepted_sources.contains(&item.sid) {
                progressed = true;
                continue;
            }
            if count_remaining_context(&item.impact, &accepted_keys, &accepted_sources) == 0 {
                accepted_keys.insert(item.key.clone());
                if item.ex_opt.is_none() {
                    accepted_sources.insert(item.sid.clone());
                }
                accepted_order.push(item);
                progressed = true;
            } else {
                still_pending.push(item);
            }
        }
        pending = still_pending;
        if !progressed {
            break;
        }
    }

    for item in pending {
        let rem = count_remaining_context(&item.impact, &accepted_keys, &accepted_sources);
        blocked.push(BulkRemoveBlockedItem {
            target: item.key.clone(),
            reason: format_ref_block_reason(&item.key, &item.impact, rem),
        });
    }
    accepted_order
}

fn execute_bulk_remove(
    root: &std::path::Path,
    normalized: &[(String, String, Option<String>)],
    dry_run: bool,
    allow_verified: bool,
) -> anyhow::Result<BulkRemoveOutcome> {
    let ws = crate::workspace::Workspace::load(root)?;
    let (pending, mut blocked) = plan_bulk_remove_targets(&ws, normalized, allow_verified);
    let accepted_order = peel_bulk_remove_order(pending, &mut blocked);

    let mut removed: Vec<String> = Vec::new();
    let mut verified_excerpts: usize = 0;
    for item in accepted_order {
        if dry_run {
            verified_excerpts += item.verified_count;
            removed.push(item.key);
            continue;
        }
        match crate::workspace_ops::remove_source_or_excerpt(root, &item.key, false, false) {
            Ok(_) => {
                verified_excerpts += item.verified_count;
                removed.push(item.key);
            }
            Err(e) => blocked.push(BulkRemoveBlockedItem {
                target: item.key,
                reason: e.to_string(),
            }),
        }
    }

    Ok(BulkRemoveOutcome {
        removed,
        blocked,
        verified_excerpts,
    })
}

/// `POST /api/library/remove`: dry-run preview or bulk removal of unreferenced library sources
/// (`<source>`) or pending excerpts (`<source>#<excerpt>`). Never force-deletes cited items.
pub async fn library_bulk_remove_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    axum::Json(payload): axum::Json<LibraryBulkRemovePayload>,
) -> Response {
    if let Err((code, msg)) = verify_mutation(&state, &headers, None) {
        return json_error(code, msg);
    }
    if payload.targets.is_empty() {
        return json_error(StatusCode::BAD_REQUEST, "No targets specified");
    }
    if payload.targets.len() > 200 {
        return json_error(
            StatusCode::BAD_REQUEST,
            "At most 200 targets may be removed in a single request",
        );
    }
    let mut normalized: Vec<(String, String, Option<String>)> = Vec::new();
    let mut seen = std::collections::BTreeSet::new();
    for raw in &payload.targets {
        let (sid, ex_opt) = match parse_remove_target(raw) {
            Ok(v) => v,
            Err(e) => return json_error(StatusCode::BAD_REQUEST, e),
        };
        let key = match &ex_opt {
            Some(ex) => format!("{sid}#{ex}"),
            None => sid.clone(),
        };
        if seen.insert(key.clone()) {
            normalized.push((key, sid, ex_opt));
        }
    }
    // Evaluate whole sources ahead of child excerpts so mixed `["s", "s#e1"]` batches subsume cleanly.
    normalized.sort_by_key(|(_, _, ex_opt)| usize::from(ex_opt.is_some()));

    let root = state.root.clone();
    let dry_run = payload.dry_run;
    let allow_verified = payload.allow_verified;
    let res = state
        .run_evidence_blocking(move || {
            execute_bulk_remove(&root, &normalized, dry_run, allow_verified)
        })
        .await;
    match res {
        Ok(Ok(outcome)) => axum::Json(serde_json::json!({
            "ok": true,
            "dry_run": dry_run,
            "removed": outcome.removed,
            "blocked": outcome.blocked,
            "verified_excerpts": outcome.verified_excerpts,
        }))
        .into_response(),
        Ok(Err(e)) => json_error(StatusCode::BAD_REQUEST, e.to_string()),
        Err(e) => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("task failed: {e}"),
        ),
    }
}
