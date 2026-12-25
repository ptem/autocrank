use crate::library::{
    BatchVerifyError, BatchVerifyItem, SaveExcerptError, StructuredExcerptEdit,
    excerpt_verify_hash, load_library,
};
use crate::web::http::{json_error, verify_mutation};
use crate::web::state::AppState;
use crate::workspace::is_valid_slug;
use crate::workspace_ops::{
    accept_tex_match_and_restamp, commit_verified_excerpts_and_restamp,
    edit_excerpt_structured_and_restamp,
};
use axum::{
    Json,
    extract::{Path as AxPath, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use std::sync::Arc;

#[derive(Deserialize)]
pub struct StructuredEditPayload {
    pub expected_sha256: String,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub locator: Option<String>,
    #[serde(default)]
    pub pages: Option<String>,
    #[serde(default)]
    pub page_start: Option<u32>,
    pub verbatim: String,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub context: Option<Vec<String>>,
    #[serde(default)]
    pub conventions: Option<Vec<String>>,
    #[serde(default)]
    pub standing_assumptions: Option<String>,
    #[serde(default)]
    pub defaults_text: Option<String>,
    #[serde(default)]
    pub verify: bool,
}

fn parse_defaults_lines(raw: &str) -> Result<std::collections::BTreeMap<String, String>, String> {
    let mut out = std::collections::BTreeMap::new();
    for (idx, raw_line) in raw.replace("\r\n", "\n").lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            return Err(format!(
                "Line {} in defaults must be `key = value`",
                idx + 1
            ));
        };
        let kt = k.trim();
        let vt = v.trim().trim_matches('"');
        crate::conventions::validate_default_assignment(kt, vt, true)
            .map_err(|e| format!("Line {}: {e}", idx + 1))?;
        out.insert(kt.to_string(), vt.to_string());
    }
    Ok(out)
}

/// `POST /library/{source}/e/{excerpt}/edit`: structured Hash-Boundary Editor save.
pub async fn library_edit_excerpt_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath((source, excerpt)): AxPath<(String, String)>,
    Json(payload): Json<StructuredEditPayload>,
) -> Response {
    if let Err((code, msg)) = verify_mutation(&state, &headers, None) {
        return json_error(code, msg);
    }
    if !is_valid_slug(&source) || !is_valid_slug(&excerpt) {
        return json_error(StatusCode::BAD_REQUEST, "Invalid source or excerpt slug");
    }
    let root = state.root.clone();
    let src_bg = source.clone();
    let ex_bg = excerpt.clone();
    let sha = payload.expected_sha256;
    let want_verify = payload.verify;
    let parsed_defaults = match payload.defaults_text.as_deref() {
        Some(raw) => match parse_defaults_lines(raw) {
            Ok(m) => Some(m),
            Err(msg) => return json_error(StatusCode::BAD_REQUEST, msg),
        },
        None => None,
    };
    let fields = StructuredExcerptEdit {
        title: payload.title,
        locator: payload.locator,
        pages: payload.pages,
        page_start: payload.page_start,
        verbatim: payload.verbatim,
        notes: payload.notes,
        context: payload.context,
        conventions: payload.conventions,
        standing_assumptions: payload.standing_assumptions,
        defaults: parsed_defaults,
    };
    let res = state
        .run_evidence_blocking(move || {
            let out = edit_excerpt_structured_and_restamp(
                &root,
                &src_bg,
                &ex_bg,
                &sha,
                &fields,
                want_verify,
            )?;
            let lib = load_library(&root);
            let doc = lib.excerpts.get(&src_bg).and_then(|m| m.get(&ex_bg));
            let new_raw_sha = doc
                .map(|d| crate::merkle::sha256_bytes(d.raw_text.as_bytes()))
                .unwrap_or_default();
            let new_body_hash = doc.map(excerpt_verify_hash).unwrap_or_default();
            let eff_status = lib.effective_excerpt_status(&src_bg, &ex_bg).prompt_tag();
            Ok::<_, SaveExcerptError>((out, new_raw_sha, new_body_hash, eff_status))
        })
        .await;

    match res {
        Ok(Ok((out, raw_sha256, body_hash, effective_status))) => axum::Json(serde_json::json!({
            "ok": true,
            "source": source,
            "excerpt": excerpt,
            "verified": out.verified,
            "auto_verified": out.auto_verified,
            "raw_sha256": raw_sha256,
            "body_hash": body_hash,
            "effective_status": effective_status,
        }))
        .into_response(),
        Ok(Err(SaveExcerptError::BadInput(m))) => json_error(StatusCode::BAD_REQUEST, m),
        Ok(Err(SaveExcerptError::NotFound(m))) => json_error(StatusCode::NOT_FOUND, m),
        Ok(Err(SaveExcerptError::Conflict(m))) => json_error(StatusCode::CONFLICT, m),
        Ok(Err(SaveExcerptError::Internal(e))) => {
            json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
        }
        Err(e) => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("task failed: {e}"),
        ),
    }
}

#[derive(Deserialize)]
pub struct AcceptTexPayload {
    pub expected_sha256: String,
    pub selector: String,
}

/// `POST /library/{source}/e/{excerpt}/accept-tex`: replace `verbatim_body` from an explicit
/// unpacked `.tex` theorem environment (`env.full_block`) and mint an `OpenedTexExact` receipt.
pub async fn library_accept_tex_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath((source, excerpt)): AxPath<(String, String)>,
    Json(payload): Json<AcceptTexPayload>,
) -> Response {
    if let Err((code, msg)) = verify_mutation(&state, &headers, None) {
        return json_error(code, msg);
    }
    if !is_valid_slug(&source) || !is_valid_slug(&excerpt) {
        return json_error(StatusCode::BAD_REQUEST, "Invalid source or excerpt slug");
    }
    let root = state.root.clone();
    let src_bg = source.clone();
    let ex_bg = excerpt.clone();
    let sha = payload.expected_sha256;
    let sel = payload.selector;
    let res = state
        .run_evidence_blocking(move || {
            accept_tex_match_and_restamp(&root, &src_bg, &ex_bg, &sha, &sel)
        })
        .await;
    match res {
        Ok(Ok(out)) => axum::Json(serde_json::json!({
            "ok": true,
            "source": source,
            "excerpt": excerpt,
            "verified": out.verified,
            "auto_verified": out.auto_verified,
        }))
        .into_response(),
        Ok(Err(SaveExcerptError::BadInput(m))) => json_error(StatusCode::BAD_REQUEST, m),
        Ok(Err(SaveExcerptError::NotFound(m))) => json_error(StatusCode::NOT_FOUND, m),
        Ok(Err(SaveExcerptError::Conflict(m))) => json_error(StatusCode::CONFLICT, m),
        Ok(Err(SaveExcerptError::Internal(e))) => {
            json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
        }
        Err(e) => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("task failed: {e}"),
        ),
    }
}

#[derive(Deserialize)]
pub struct BatchCommitPayload {
    pub items: Vec<BatchVerifyItem>,
}

/// `POST /api/library/verify/commit`: atomic all-or-nothing batch verification commit from
/// Verify Pre-Commit Review modal under `state.evidence_lock`.
pub async fn library_verify_commit_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(payload): Json<BatchCommitPayload>,
) -> Response {
    if let Err((code, msg)) = verify_mutation(&state, &headers, None) {
        return json_error(code, msg);
    }
    let root = state.root.clone();
    let items = payload.items;
    let res = state
        .run_evidence_blocking(move || commit_verified_excerpts_and_restamp(&root, &items))
        .await;
    match res {
        Ok(Ok(out)) => axum::Json(serde_json::json!({
            "ok": true,
            "verified": out.verified,
            "reverted": out.reverted,
            "restamped_cards": out.restamped_cards,
        }))
        .into_response(),
        Ok(Err(BatchVerifyError::BadInput(m))) => json_error(StatusCode::BAD_REQUEST, m),
        Ok(Err(BatchVerifyError::NotFound(m))) => json_error(StatusCode::NOT_FOUND, m),
        Ok(Err(BatchVerifyError::Conflict { message, drifted })) => (
            StatusCode::CONFLICT,
            axum::Json(serde_json::json!({
                "ok": false,
                "error": message,
                "drifted": drifted,
            })),
        )
            .into_response(),
        Ok(Err(BatchVerifyError::Internal(e))) => {
            json_error(StatusCode::INTERNAL_SERVER_ERROR, e.to_string())
        }
        Err(e) => json_error(
            StatusCode::INTERNAL_SERVER_ERROR,
            format!("task failed: {e}"),
        ),
    }
}
