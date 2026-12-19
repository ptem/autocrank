use super::library::append_thread_param;
use crate::library::{
    EditSourceOpts, ManualSourceOpts, PdfAddOptions, add_arxiv_source, add_doi_source,
    add_grouped_reference_excerpt, add_reference_source, add_url_pdf_with_options,
    edit_library_source, import_bibtex_str, parse_grouped_ref_target,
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
    let target = raw_target.trim();
    if target.is_empty() {
        return err_out(
            "Enter an arXiv ID, DOI, Stacks/Kerodon/Mathlib reference, PDF URL, or BibTeX entry.",
        );
    }
    if crate::bibtex::looks_like_bibtex(target) {
        return format_bibtex_import_response(root, target, false, t_opt, json_mode);
    }
    if let Some(aid) = crate::identifiers::normalize_arxiv_id(target) {
        return match add_arxiv_source(root, &aid, None).await {
            Ok((slug, src)) => {
                if let Some(d) = crate::identifiers::normalize_doi(target) {
                    match crate::library::load_library_index_strict(root) {
                        Ok(mut idx) => {
                            if let Some(s) = idx.sources.get_mut(&slug) {
                                s.doi = Some(d);
                                if let Err(e) = crate::library::save_library_index(root, &idx) {
                                    return err_out(&e.to_string());
                                }
                            }
                        }
                        Err(e) => return err_out(&e.to_string()),
                    }
                }
                ok_src(
                    &slug,
                    "Added arXiv source",
                    "Added%20arXiv%20source",
                    !src.scan_flags.is_empty(),
                )
            }
            Err(e) => err_out(&e.to_string()),
        };
    }
    if let Some((grouped, label, loc)) = parse_grouped_ref_target(target) {
        return match add_grouped_reference_excerpt(root, &grouped, None, None, None) {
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
        };
    }
    if crate::identifiers::normalize_doi(target).is_some() {
        return match add_doi_source(root, target, None, None, None, false).await {
            Ok((slug, src)) => ok_src(
                &slug,
                "Added DOI source",
                "Added%20DOI%20source",
                !src.scan_flags.is_empty(),
            ),
            Err(e) => err_out(&e.to_string()),
        };
    }
    if target.starts_with("https://") || target.starts_with("http://") {
        return match add_url_pdf_with_options(root, target, &PdfAddOptions::default()).await {
            Ok((slug, src)) => ok_src(
                &slug,
                "Added PDF source",
                "Added%20PDF%20source",
                !src.scan_flags.is_empty(),
            ),
            Err(e) => err_out(&e.to_string()),
        };
    }
    err_out(
        "Unrecognized target. Enter an arXiv ID, DOI (`10.xxxx/...`), `stacks:<TAG>`, `kerodon:<TAG>`, `mathlib:<Decl>`, direct PDF URL, or paste BibTeX (`@...`). For manual books or notes switch to Manual reference in `+ Add source`.",
    )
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
