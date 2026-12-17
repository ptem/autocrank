use crate::drivers::load_drivers;
use crate::manuscript::{
    ManuscriptVerdict, SlotAuditExecOptions, SlotFidelityRunResult, SlotProofRunResult,
    VerifyManuscriptOptions, WORKSPACE_MANUSCRIPT_NAMESPACE, compute_all_slot_fingerprints,
    inspect_manuscript, load_manuscript_receipt, load_manuscript_slot_receipts,
    load_paper_manifest, resolve_slot_id, run_slot_fidelity_with_driver,
    run_slot_proof_audit_with_driver, validate_manuscript_slug, verify_manuscript_with_options,
};
use crate::markdown::render_markdown_with_math;
use crate::merkle::evaluate_workspace;
use crate::model::EffortLevel;
use crate::web::http::{form_error_response, load_ws_api, verify_mutation};
use crate::web::state::{
    AppState, append_job_line, next_job_id, percent_encode_query, register_cancellable_job,
    spawn_job_stream_pump, try_claim_active_job,
};
use crate::workspace::Workspace;
use axum::{
    Form, Json,
    extract::{Path as AxPath, Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Redirect, Response},
};
use serde::Deserialize;
use std::sync::Arc;

fn wants_async_job(headers: &HeaderMap) -> bool {
    headers
        .get("x-autocrank-async")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

fn json_err(code: StatusCode, msg: impl Into<String>) -> Response {
    (
        code,
        Json(serde_json::json!({ "ok": false, "error": msg.into() })),
    )
        .into_response()
}

#[derive(Deserialize)]
pub struct VerifyWorkspaceManuscriptForm {
    #[serde(default)]
    csrf: String,
    #[serde(default)]
    driver: String,
    #[serde(default)]
    model: String,
    #[serde(default)]
    effort: String,
}

pub async fn verify_workspace_manuscript_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(slug): AxPath<String>,
    Form(form): Form<VerifyWorkspaceManuscriptForm>,
) -> Response {
    let wants_async = wants_async_job(&headers);
    if let Err((code, msg)) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return if wants_async {
            json_err(code, msg)
        } else {
            (code, msg).into_response()
        };
    }
    if validate_manuscript_slug(&slug).is_err() {
        return if wants_async {
            json_err(StatusCode::BAD_REQUEST, "Invalid manuscript slug")
        } else {
            (StatusCode::BAD_REQUEST, "Invalid manuscript slug").into_response()
        };
    }
    let manifest = match load_paper_manifest(&state.root, &slug) {
        Ok(m) => m,
        Err(e) => {
            return if wants_async {
                json_err(StatusCode::NOT_FOUND, e.to_string())
            } else {
                form_error_response(
                    &headers,
                    &format!("/manuscript/{slug}"),
                    StatusCode::NOT_FOUND,
                    e.to_string(),
                )
            };
        }
    };
    let rel_path = manifest.rel_source_path(&slug);
    let job_id = next_job_id("manuscript");
    let active_key = format!("manuscript:{WORKSPACE_MANUSCRIPT_NAMESPACE}/{rel_path}");
    let active_guard = match try_claim_active_job(&state, active_key, &job_id) {
        Ok(g) => g,
        Err(existing_job_id) => {
            if wants_async {
                return Json(serde_json::json!({
                    "ok": true,
                    "job_id": existing_job_id,
                    "already_running": true,
                    "kind": "seam",
                }))
                .into_response();
            }
            return Redirect::to(&format!(
                "/manuscript/{}?job={existing_job_id}",
                percent_encode_query(&slug)
            ))
            .into_response();
        }
    };
    let (job_guard, cancel_rx) = register_cancellable_job(&state, job_id.clone());
    let state_bg = state;
    let rel_bg = rel_path;
    let driver_bg = form.driver;
    let model_bg = {
        let m = form.model.trim();
        (!m.is_empty()).then(|| m.to_string())
    };
    let effort_opt = EffortLevel::parse(&form.effort);
    let jid_bg = job_id.clone();

    tokio::spawn(async move {
        let _active_guard = active_guard;
        let _job_guard = job_guard;
        if *cancel_rx.borrow() {
            append_job_line(&state_bg, &jid_bg, "[done] cancelled".into());
            return;
        }
        append_job_line(
            &state_bg,
            &jid_bg,
            format!("Starting blind standalone seam audit on `{rel_bg}`..."),
        );
        match Workspace::load(&state_bg.root) {
            Ok(ws) => {
                let eff = crate::settings::load_effective_settings(&ws);
                let resolved_driver = if driver_bg.trim().is_empty() {
                    eff.default_referee_driver
                        .clone()
                        .unwrap_or_else(|| "claude-code".into())
                } else {
                    driver_bg.trim().to_string()
                };
                let effort = effort_opt.unwrap_or(eff.default_referee_effort);
                let (log_tx, pump) = spawn_job_stream_pump(Arc::clone(&state_bg), jid_bg.clone());
                let res = verify_manuscript_with_options(
                    &ws,
                    WORKSPACE_MANUSCRIPT_NAMESPACE,
                    &rel_bg,
                    VerifyManuscriptOptions {
                        driver_name: &resolved_driver,
                        model_override: model_bg.as_deref(),
                        effort,
                        skip_prechecks: false,
                        evidence_lock: Some(&state_bg.evidence_lock),
                        log_tx: Some(&log_tx),
                        cancel_rx: Some(cancel_rx.clone()),
                    },
                )
                .await;
                drop(log_tx);
                let _ = pump.await;
                if *cancel_rx.borrow() {
                    append_job_line(&state_bg, &jid_bg, "[done] cancelled".into());
                    return;
                }
                match res {
                    Ok((pre, rec, inv)) => {
                        if let Some(ref inv) = inv {
                            for w in &inv.warnings {
                                append_job_line(&state_bg, &jid_bg, format!("[warn] {w}"));
                            }
                        }
                        for w in &pre.warnings {
                            append_job_line(
                                &state_bg,
                                &jid_bg,
                                format!("[precheck:warn:{}] {}", w.code, w.message),
                            );
                        }
                        append_job_line(
                            &state_bg,
                            &jid_bg,
                            format!("Verdict: {} ({})", rec.verdict, rec.reviewer),
                        );
                        for m in &rec.must_fix {
                            append_job_line(&state_bg, &jid_bg, format!("[MUST_FIX] {m}"));
                        }
                        for ig in &rec.ignorable {
                            append_job_line(&state_bg, &jid_bg, format!("[IGNORABLE] {ig}"));
                        }
                        append_job_line(
                            &state_bg,
                            &jid_bg,
                            format!("[done] verdict={}", rec.verdict),
                        );
                    }
                    Err(e) => append_job_line(&state_bg, &jid_bg, format!("[error] {e}")),
                }
            }
            Err(e) => append_job_line(&state_bg, &jid_bg, format!("[error] {e}")),
        }
    });

    if wants_async {
        return Json(serde_json::json!({
            "ok": true,
            "job_id": job_id,
            "already_running": false,
            "kind": "seam",
        }))
        .into_response();
    }
    Redirect::to(&format!(
        "/manuscript/{}?job={job_id}",
        percent_encode_query(&slug)
    ))
    .into_response()
}

#[derive(Deserialize)]
pub struct SlotAuditForm {
    #[serde(default)]
    csrf: String,
    #[serde(default)]
    slot: String,
    #[serde(default)]
    driver: String,
    #[serde(default)]
    model: String,
    #[serde(default)]
    effort: String,
}

#[derive(Clone, Copy)]
enum SlotAuditKind {
    Fidelity,
    Proof,
}

impl SlotAuditKind {
    fn tag(self) -> &'static str {
        match self {
            Self::Fidelity => "fidelity",
            Self::Proof => "proof",
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Fidelity => "statement fidelity",
            Self::Proof => "slot proof audit",
        }
    }
}

fn run_slot_audit_job(
    state: Arc<AppState>,
    headers: HeaderMap,
    slug: String,
    form: SlotAuditForm,
    kind: SlotAuditKind,
) -> Response {
    let wants_async = wants_async_job(&headers);
    if let Err((code, msg)) = verify_mutation(&state, &headers, Some(&form.csrf)) {
        return if wants_async {
            json_err(code, msg)
        } else {
            (code, msg).into_response()
        };
    }
    if validate_manuscript_slug(&slug).is_err() {
        return json_err(StatusCode::BAD_REQUEST, "Invalid manuscript slug");
    }
    let ws = match load_ws_api(&state) {
        Ok(w) => w,
        Err(resp) => return resp,
    };
    let ws_eval = evaluate_workspace(&ws);
    let insp = match inspect_manuscript(&ws, &ws_eval, &slug) {
        Ok(i) => i,
        Err(e) => return json_err(StatusCode::NOT_FOUND, e.to_string()),
    };
    let slot_id = match resolve_slot_id(&insp, &form.slot) {
        Ok(s) => s,
        Err(e) => return json_err(StatusCode::BAD_REQUEST, e.to_string()),
    };

    let job_id = next_job_id(&format!("ms-{}", kind.tag()));
    let active_key = format!("ms-slot:{}:{slug}:{slot_id}", kind.tag());
    let active_guard = match try_claim_active_job(&state, active_key, &job_id) {
        Ok(g) => g,
        Err(existing_job_id) => {
            if wants_async {
                return Json(serde_json::json!({
                    "ok": true,
                    "job_id": existing_job_id,
                    "slot": slot_id,
                    "kind": kind.tag(),
                    "already_running": true,
                }))
                .into_response();
            }
            return Redirect::to(&format!(
                "/manuscript/{}?job={existing_job_id}",
                percent_encode_query(&slug)
            ))
            .into_response();
        }
    };
    let (job_guard, cancel_rx) = register_cancellable_job(&state, job_id.clone());
    let state_bg = state;
    let slug_bg = slug.clone();
    let slot_bg = slot_id.clone();
    let driver_bg = form.driver;
    let model_bg = {
        let m = form.model.trim();
        (!m.is_empty()).then(|| m.to_string())
    };
    let effort_opt = EffortLevel::parse(&form.effort);
    let jid_bg = job_id.clone();

    tokio::spawn(async move {
        let _active_guard = active_guard;
        let _job_guard = job_guard;
        if *cancel_rx.borrow() {
            append_job_line(&state_bg, &jid_bg, "[done] cancelled".into());
            return;
        }
        append_job_line(
            &state_bg,
            &jid_bg,
            format!("Starting blind {} on `{slot_bg}`...", kind.label()),
        );
        let ws = match Workspace::load(&state_bg.root) {
            Ok(w) => w,
            Err(e) => {
                append_job_line(&state_bg, &jid_bg, format!("[error] workspace load: {e:#}"));
                return;
            }
        };
        let ws_eval = evaluate_workspace(&ws);
        let insp = match inspect_manuscript(&ws, &ws_eval, &slug_bg) {
            Ok(i) => i,
            Err(e) => {
                append_job_line(&state_bg, &jid_bg, format!("[error] inspect: {e:#}"));
                return;
            }
        };
        let eff = crate::settings::load_effective_settings(&ws);
        let resolved_driver = if driver_bg.trim().is_empty() {
            eff.default_referee_driver
                .clone()
                .unwrap_or_else(|| "claude-code".into())
        } else {
            driver_bg.trim().to_string()
        };
        let drivers = match load_drivers(&ws.root) {
            Ok(d) => d,
            Err(e) => {
                append_job_line(&state_bg, &jid_bg, format!("[error] drivers load: {e:#}"));
                return;
            }
        };
        let Some(drv_cfg) = drivers.drivers.get(&resolved_driver) else {
            append_job_line(
                &state_bg,
                &jid_bg,
                format!("[error] unknown driver `{resolved_driver}` in drivers.toml"),
            );
            return;
        };
        let effort = effort_opt.unwrap_or(eff.default_referee_effort);
        let (log_tx, pump) = spawn_job_stream_pump(Arc::clone(&state_bg), jid_bg.clone());
        let exec_opts = SlotAuditExecOptions {
            ws_root: &ws.root,
            driver_name: &resolved_driver,
            driver: drv_cfg,
            model: model_bg,
            effort,
            step_timeout: None,
            log_tx: Some(&log_tx),
            cancel_rx: Some(cancel_rx),
            evidence_lock: Some(&state_bg.evidence_lock),
        };
        match kind {
            SlotAuditKind::Fidelity => {
                let res =
                    run_slot_fidelity_with_driver(&ws, &ws_eval, &insp, &slot_bg, &exec_opts).await;
                drop(log_tx);
                let _ = pump.await;
                match res {
                    Ok(SlotFidelityRunResult::Cancelled) => {
                        append_job_line(&state_bg, &jid_bg, "[done] cancelled".into());
                    }
                    Ok(SlotFidelityRunResult::Completed(out)) => {
                        for w in &out.invocation.warnings {
                            append_job_line(&state_bg, &jid_bg, format!("[warn] {w}"));
                        }
                        append_job_line(
                            &state_bg,
                            &jid_bg,
                            format!(
                                "Verdict: {} ({})",
                                out.record.verdict,
                                out.record.meta_summary()
                            ),
                        );
                        if !out.record.summary.trim().is_empty() {
                            append_job_line(
                                &state_bg,
                                &jid_bg,
                                format!("Summary: {}", out.record.summary.trim()),
                            );
                        }
                        append_job_line(
                            &state_bg,
                            &jid_bg,
                            format!("[done] verdict={}", out.record.verdict),
                        );
                    }
                    Err(e) => append_job_line(&state_bg, &jid_bg, format!("[error] {e:#}")),
                }
            }
            SlotAuditKind::Proof => {
                let res =
                    run_slot_proof_audit_with_driver(&ws, &ws_eval, &insp, &slot_bg, &exec_opts)
                        .await;
                drop(log_tx);
                let _ = pump.await;
                match res {
                    Ok(SlotProofRunResult::Cancelled) => {
                        append_job_line(&state_bg, &jid_bg, "[done] cancelled".into());
                    }
                    Ok(SlotProofRunResult::Completed(out)) => {
                        for w in &out.invocation.warnings {
                            append_job_line(&state_bg, &jid_bg, format!("[warn] {w}"));
                        }
                        append_job_line(
                            &state_bg,
                            &jid_bg,
                            format!(
                                "Verdict: {} ({})",
                                out.record.verdict,
                                out.record.meta_summary()
                            ),
                        );
                        if !out.record.summary.trim().is_empty() {
                            append_job_line(
                                &state_bg,
                                &jid_bg,
                                format!("Summary: {}", out.record.summary.trim()),
                            );
                        }
                        append_job_line(
                            &state_bg,
                            &jid_bg,
                            format!("[done] verdict={}", out.record.verdict),
                        );
                    }
                    Err(e) => append_job_line(&state_bg, &jid_bg, format!("[error] {e:#}")),
                }
            }
        }
    });

    if wants_async {
        return Json(serde_json::json!({
            "ok": true,
            "job_id": job_id,
            "slot": slot_id,
            "kind": kind.tag(),
            "already_running": false,
        }))
        .into_response();
    }
    Redirect::to(&format!(
        "/manuscript/{}?job={job_id}",
        percent_encode_query(&slug)
    ))
    .into_response()
}

pub async fn slot_fidelity_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(slug): AxPath<String>,
    Form(form): Form<SlotAuditForm>,
) -> Response {
    run_slot_audit_job(state, headers, slug, form, SlotAuditKind::Fidelity)
}

pub async fn slot_audit_proof_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(slug): AxPath<String>,
    Form(form): Form<SlotAuditForm>,
) -> Response {
    run_slot_audit_job(state, headers, slug, form, SlotAuditKind::Proof)
}

#[derive(Deserialize)]
pub struct AuditReportQuery {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    slot: Option<String>,
}

/// Read-only JSON endpoint returning `referee-modal.js`-compatible audit report payloads for whole-draft
/// Seam Audits (`?kind=seam`) or per-slot Statement Fidelity / Proof Audits (`?kind=fidelity|proof&slot=...`).
pub async fn manuscript_audit_report_handler(
    State(state): State<Arc<AppState>>,
    AxPath(slug): AxPath<String>,
    Query(q): Query<AuditReportQuery>,
) -> Response {
    if validate_manuscript_slug(&slug).is_err() {
        return json_err(StatusCode::BAD_REQUEST, "Invalid manuscript slug");
    }
    let ws = match load_ws_api(&state) {
        Ok(w) => w,
        Err(resp) => return resp,
    };
    let ws_eval = evaluate_workspace(&ws);
    let insp = match inspect_manuscript(&ws, &ws_eval, &slug) {
        Ok(i) => i,
        Err(e) => return json_err(StatusCode::NOT_FOUND, e.to_string()),
    };

    match q.kind.trim().to_ascii_lowercase().as_str() {
        "seam" | "" => {
            let rel_path = insp.manifest.rel_source_path(&slug);
            let rec_opt =
                load_manuscript_receipt(&ws.root, WORKSPACE_MANUSCRIPT_NAMESPACE, &rel_path);
            let Some(rec) = rec_opt else {
                return Json(serde_json::json!({
                    "modal_title": format!("Seam audit · {}", insp.manifest.title),
                    "card_title": insp.manifest.title,
                    "card_ref": insp.slug,
                    "governing_heading": "NOT RUN",
                    "governing_tone": "muted",
                    "outdated_note": null,
                    "empty_message": "No whole-manuscript seam audit has been recorded yet.",
                    "passes": [],
                    "history": [],
                }))
                .into_response();
            };
            let is_stale = rec.file_hash != insp.source_sha256;
            let tone = match rec.verdict {
                ManuscriptVerdict::Pass => "success",
                ManuscriptVerdict::NeedsRevision => "warning",
                ManuscriptVerdict::Fail => "error",
            };
            let mut md_parts = Vec::new();
            if !rec.summary.trim().is_empty() {
                md_parts.push(format!("### Summary\n{}", rec.summary.trim()));
            }
            if !rec.must_fix.is_empty() {
                md_parts.push(format!(
                    "### Must fix\n{}",
                    rec.must_fix
                        .iter()
                        .map(|m| format!("- {m}"))
                        .collect::<Vec<_>>()
                        .join("\n")
                ));
            }
            if !rec.ignorable.is_empty() {
                md_parts.push(format!(
                    "### Ignorable notes\n{}",
                    rec.ignorable
                        .iter()
                        .map(|i| format!("- {i}"))
                        .collect::<Vec<_>>()
                        .join("\n")
                ));
            }
            let notes_md = md_parts.join("\n\n");
            let notes_html = render_markdown_with_math(&notes_md);
            let outdated_note = is_stale.then(|| {
                format!(
                    "Stale: bound to {}, current source is {}",
                    &rec.file_hash[..8.min(rec.file_hash.len())],
                    &insp.source_sha256[..8.min(insp.source_sha256.len())]
                )
            });
            Json(serde_json::json!({
                "modal_title": format!("Seam audit · {}", insp.manifest.title),
                "card_title": insp.manifest.title,
                "card_ref": insp.slug,
                "governing_heading": format!("Seam audit: {}", rec.verdict),
                "governing_tone": tone,
                "outdated_note": outdated_note,
                "empty_message": "No whole-manuscript seam audit recorded.",
                "passes": [{
                    "index": 1,
                    "heading": format!("Seam audit: {}", rec.verdict),
                    "verdict": rec.verdict.to_string(),
                    "tone": tone,
                    "meta": rec.reviewer,
                    "recorded_at": rec.verified_at.format("%Y-%m-%d %H:%M UTC").to_string(),
                    "unanchored_quote": false,
                    "subchecks": [],
                    "notes_md": notes_md,
                    "notes_html": notes_html,
                }],
                "history": [],
            }))
            .into_response()
        }
        "fidelity" => {
            let raw_slot = q.slot.as_deref().unwrap_or("");
            let slot_id = match resolve_slot_id(&insp, raw_slot) {
                Ok(s) => s,
                Err(e) => return json_err(StatusCode::BAD_REQUEST, e.to_string()),
            };
            let receipts = load_manuscript_slot_receipts(&ws.root, &slug);
            let fps = compute_all_slot_fingerprints(&ws, &ws_eval, &insp);
            let fp = fps.get(&slot_id);
            let ev = receipts.slots.get(&slot_id);
            let slot_label = insp
                .slots
                .get(&slot_id)
                .map(|s| {
                    format!(
                        "{} {} ({})",
                        s.env_label, s.display_number, s.effective_title
                    )
                })
                .unwrap_or_else(|| slot_id.clone());

            let mut passes = Vec::new();
            let mut outdated_note: Option<String> = None;
            let mut governing_heading = "Statement fidelity: NOT RUN".to_string();
            let mut governing_tone = "muted";

            if let Some(rec) = ev.and_then(|e| e.statement_fidelity.as_ref()) {
                let is_cur = fp.is_some_and(|f| rec.matches_fingerprints(f));
                governing_heading = format!("Statement fidelity: {}", rec.verdict);
                governing_tone = rec.verdict.modal_tone();
                if !is_cur {
                    outdated_note = Some(format!(
                        "Stale: bound to {} / defs:{}",
                        rec.short_hash_tag(),
                        &rec.preceding_defs_sha12[..8.min(rec.preceding_defs_sha12.len())]
                    ));
                }
                let notes_md = if rec.notes.trim().is_empty() {
                    rec.summary.clone()
                } else {
                    rec.notes.clone()
                };
                passes.push(serde_json::json!({
                    "index": 1,
                    "heading": format!("Statement fidelity: {}", rec.verdict),
                    "verdict": rec.verdict.to_string(),
                    "tone": rec.verdict.modal_tone(),
                    "meta": rec.meta_summary(),
                    "recorded_at": rec.recorded_at.format("%Y-%m-%d %H:%M UTC").to_string(),
                    "unanchored_quote": false,
                    "subchecks": [],
                    "notes_md": notes_md,
                    "notes_html": render_markdown_with_math(&notes_md),
                }));
            }

            let history: Vec<serde_json::Value> = ev
                .map(|e| e.statement_history.as_slice())
                .unwrap_or(&[])
                .iter()
                .enumerate()
                .rev()
                .map(|(idx, h)| {
                    let is_cur = fp.is_some_and(|f| h.matches_fingerprints(f));
                    let notes_md = if h.notes.trim().is_empty() {
                        h.summary.clone()
                    } else {
                        h.notes.clone()
                    };
                    serde_json::json!({
                        "index": idx + 1,
                        "heading": format!("Fidelity #{}: {}", idx + 1, h.verdict),
                        "verdict": h.verdict.to_string(),
                        "tone": h.verdict.modal_tone(),
                        "short_hash": h.short_hash_tag(),
                        "is_current_hash": is_cur,
                        "meta": h.meta_summary(),
                        "recorded_at": h.recorded_at.format("%Y-%m-%d %H:%M UTC").to_string(),
                        "unanchored_quote": false,
                        "subchecks": [],
                        "notes_md": notes_md,
                        "notes_html": render_markdown_with_math(&notes_md),
                        "summary_only": false,
                    })
                })
                .collect();

            Json(serde_json::json!({
                "modal_title": format!("Statement fidelity · {slot_label}"),
                "card_title": slot_label,
                "card_ref": slot_id,
                "governing_heading": governing_heading,
                "governing_tone": governing_tone,
                "outdated_note": outdated_note,
                "empty_message": "No Statement Fidelity audit recorded for this slot yet.",
                "passes": passes,
                "history": history,
            }))
            .into_response()
        }
        "proof" => {
            let raw_slot = q.slot.as_deref().unwrap_or("");
            let slot_id = match resolve_slot_id(&insp, raw_slot) {
                Ok(s) => s,
                Err(e) => return json_err(StatusCode::BAD_REQUEST, e.to_string()),
            };
            let receipts = load_manuscript_slot_receipts(&ws.root, &slug);
            let fps = compute_all_slot_fingerprints(&ws, &ws_eval, &insp);
            let fp = fps.get(&slot_id);
            let ev = receipts.slots.get(&slot_id);
            let slot_label = insp
                .slots
                .get(&slot_id)
                .map(|s| {
                    format!(
                        "{} {} ({})",
                        s.env_label, s.display_number, s.effective_title
                    )
                })
                .unwrap_or_else(|| slot_id.clone());

            let mut passes = Vec::new();
            let mut outdated_note: Option<String> = None;
            let mut governing_heading = "Proof audit: NOT RUN".to_string();
            let mut governing_tone = "muted";

            if let Some(rec) = ev.and_then(|e| e.proof_audit.as_ref()) {
                let is_cur = fp.is_some_and(|f| rec.matches_fingerprints(f));
                governing_heading = format!("Proof audit: {}", rec.verdict);
                governing_tone = rec.verdict.modal_tone();
                if !is_cur {
                    outdated_note = Some(format!(
                        "Stale: bound to {} / stmt:{}",
                        rec.short_hash_tag(),
                        &rec.slot_stmt_sha12[..8.min(rec.slot_stmt_sha12.len())]
                    ));
                }
                let notes_md = if rec.notes.trim().is_empty() {
                    rec.summary.clone()
                } else {
                    rec.notes.clone()
                };
                passes.push(serde_json::json!({
                    "index": 1,
                    "heading": format!("Proof audit: {}", rec.verdict),
                    "verdict": rec.verdict.to_string(),
                    "tone": rec.verdict.modal_tone(),
                    "meta": rec.meta_summary(),
                    "recorded_at": rec.recorded_at.format("%Y-%m-%d %H:%M UTC").to_string(),
                    "unanchored_quote": false,
                    "subchecks": [],
                    "notes_md": notes_md,
                    "notes_html": render_markdown_with_math(&notes_md),
                }));
            }

            let history: Vec<serde_json::Value> = ev
                .map(|e| e.proof_history.as_slice())
                .unwrap_or(&[])
                .iter()
                .enumerate()
                .rev()
                .map(|(idx, h)| {
                    let is_cur = fp.is_some_and(|f| h.matches_fingerprints(f));
                    let notes_md = if h.notes.trim().is_empty() {
                        h.summary.clone()
                    } else {
                        h.notes.clone()
                    };
                    serde_json::json!({
                        "index": idx + 1,
                        "heading": format!("Proof audit #{}: {}", idx + 1, h.verdict),
                        "verdict": h.verdict.to_string(),
                        "tone": h.verdict.modal_tone(),
                        "short_hash": h.short_hash_tag(),
                        "is_current_hash": is_cur,
                        "meta": h.meta_summary(),
                        "recorded_at": h.recorded_at.format("%Y-%m-%d %H:%M UTC").to_string(),
                        "unanchored_quote": false,
                        "subchecks": [],
                        "notes_md": notes_md,
                        "notes_html": render_markdown_with_math(&notes_md),
                        "summary_only": false,
                    })
                })
                .collect();

            Json(serde_json::json!({
                "modal_title": format!("Proof audit · {slot_label}"),
                "card_title": slot_label,
                "card_ref": slot_id,
                "governing_heading": governing_heading,
                "governing_tone": governing_tone,
                "outdated_note": outdated_note,
                "empty_message": "No Proof Audit recorded for this slot yet.",
                "passes": passes,
                "history": history,
            }))
            .into_response()
        }
        other => json_err(
            StatusCode::BAD_REQUEST,
            format!(
                "unknown audit report kind `{other}` (expected `seam`, `fidelity`, or `proof`)"
            ),
        ),
    }
}
