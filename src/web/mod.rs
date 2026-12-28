pub mod assets;
mod cached_workspace;
mod fingerprint;
mod handlers;
pub(crate) mod http;
pub mod state;
pub mod types;
pub(crate) mod urls;
pub mod views;

#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) use fingerprint::workspace_fingerprint;
pub use http::validate_serve_bind_policy;
pub use state::{AppState, generate_csrf_token};

use crate::workspace::Workspace;
use anyhow::Result;
use axum::{
    Router,
    extract::{Request, State},
    http::{HeaderValue, Method, header},
    middleware::{self, Next},
    response::{IntoResponse, Response},
    routing::{MethodRouter, get, post},
};
use http::validate_host_header;
use std::path::PathBuf;
use std::sync::Arc;
use types::AccessMode;

async fn security_headers_middleware(
    State(state): State<Arc<AppState>>,
    req: Request,
    next: Next,
) -> Response {
    if let Err(err) = validate_host_header(&state.allowed_hosts, req.headers()) {
        return err.into_response();
    }

    let path = req.uri().path();
    let is_ms_preview_tex = path
        .strip_prefix("/manuscript/")
        .and_then(|s| s.strip_suffix("/preview-tex"))
        .is_some_and(|slug| !slug.is_empty() && !slug.contains('/'));
    let is_read_only_preview =
        path.ends_with("/api/preview") || path.ends_with("/api/preview-md") || is_ms_preview_tex;
    let is_mutating = !matches!(*req.method(), Method::GET | Method::HEAD) && !is_read_only_preview;
    let mut resp = next.run(req).await;
    if is_mutating && !resp.status().is_client_error() {
        state.invalidate_workspace_cache();
    }
    let hdrs = resp.headers_mut();
    hdrs.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    hdrs.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("same-origin"),
    );
    hdrs.insert(
        header::X_FRAME_OPTIONS,
        HeaderValue::from_static("SAMEORIGIN"),
    );
    hdrs.entry(header::CONTENT_SECURITY_POLICY).or_insert_with(|| {
        HeaderValue::from_static(
            "default-src 'self'; script-src 'self'; style-src 'self' 'unsafe-inline'; img-src 'self' data:; font-src 'self' data:; frame-src 'self'; frame-ancestors 'self'; object-src 'self'; base-uri 'self'; form-action 'self'",
        )
    });
    resp
}

/// Single-source table of every LocalEdit-only route mounted by `build_router`.
/// Drives both the live Axum router and the automated ReadOnly / CSRF security sweeps in `tests`.
fn local_edit_routes() -> Vec<(&'static str, Method, MethodRouter<Arc<AppState>>)> {
    use handlers::{
        jobs, ledger, library, library_api, library_erratum, library_sources, library_spools,
        library_verify, notes, notes_assets, threads, workbench, workbench_jobs,
    };

    let mut routes = vec![
        (
            "/threads/new",
            Method::POST,
            post(threads::new_thread_handler),
        ),
        (
            "/t/{thread}/settle",
            Method::POST,
            post(threads::settle_thread_handler),
        ),
        (
            "/t/{thread}/reopen",
            Method::POST,
            post(threads::reopen_thread_handler),
        ),
        (
            "/t/{thread}/park",
            Method::POST,
            post(threads::park_thread_handler),
        ),
        (
            "/t/{thread}/exports",
            Method::POST,
            post(threads::toggle_thread_export_handler),
        ),
        (
            "/library/add-source",
            Method::POST,
            post(library_sources::library_add_source_handler),
        ),
        (
            "/library/{source}/edit",
            Method::POST,
            post(library_sources::library_edit_source_handler),
        ),
        (
            "/library/{source}/scope",
            Method::POST,
            post(library_sources::library_save_source_scope_handler),
        ),
        (
            "/library/{source}/clear-flags",
            Method::POST,
            post(library_api::library_clear_flags_handler),
        ),
        (
            "/library/{source}/hydrate",
            Method::POST,
            post(library_api::library_hydrate_source_handler),
        ),
        (
            "/library/{source}/excerpts/new",
            Method::POST,
            post(library::library_new_excerpt_handler),
        ),
        (
            "/library/{source}/e/{excerpt}/edit",
            Method::POST,
            post(library_verify::library_edit_excerpt_handler),
        ),
        (
            "/library/{source}/e/{excerpt}/accept-tex",
            Method::POST,
            post(library_verify::library_accept_tex_handler),
        ),
        (
            "/library/{source}/e/{excerpt}/verify",
            Method::POST,
            post(library::library_verify_excerpt_handler),
        ),
        (
            "/api/library/verify/commit",
            Method::POST,
            post(library_verify::library_verify_commit_handler),
        ),
        (
            "/api/library/remove",
            Method::POST,
            post(library_sources::library_bulk_remove_handler),
        ),
        (
            "/library/{source}/e/{excerpt}/suspect",
            Method::POST,
            post(library::library_suspect_excerpt_handler),
        ),
        (
            "/library/{source}/e/{excerpt}/erratum",
            Method::POST,
            post(library_erratum::library_erratum_excerpt_handler),
        ),
        (
            "/library/{source}/e/{excerpt}/audit",
            Method::POST,
            post(library::library_audit_excerpt_handler),
        ),
        (
            "/t/{thread}/cards/new",
            Method::POST,
            post(workbench::new_claim_handler),
        ),
        (
            "/t/{thread}/notes/new",
            Method::POST,
            post(notes::new_note_handler),
        ),
        (
            "/t/{thread}/conventions/save",
            Method::POST,
            post(ledger::save_convention_handler),
        ),
        (
            "/t/{thread}/conventions/scope",
            Method::POST,
            post(ledger::save_ambient_scope_handler),
        ),
        (
            "/t/{thread}/conventions/delete",
            Method::POST,
            post(ledger::delete_convention_handler),
        ),
        (
            "/t/{thread}/conventions/promote",
            Method::POST,
            post(ledger::promote_convention_handler),
        ),
        (
            "/t/{thread}/conventions/adopt-symbol",
            Method::POST,
            post(library_spools::adopt_spool_symbol_handler),
        ),
        (
            "/t/{thread}/c/{claim}/edit",
            Method::POST,
            post(workbench::edit_claim_handler),
        ),
        (
            "/t/{thread}/c/{claim}/lifecycle",
            Method::POST,
            post(workbench::set_claim_lifecycle_handler),
        ),
        (
            "/t/{thread}/c/{claim}/priority",
            Method::POST,
            post(workbench::set_priority_handler),
        ),
        (
            "/t/{thread}/c/{claim}/kind",
            Method::POST,
            post(workbench::set_card_kind_handler),
        ),
        (
            "/t/{thread}/c/{claim}/lock-statement",
            Method::POST,
            post(workbench::lock_statement_handler),
        ),
        (
            "/t/{thread}/c/{claim}/run-check",
            Method::POST,
            post(workbench_jobs::run_check_handler),
        ),
        (
            "/t/{thread}/c/{claim}/run-referee",
            Method::POST,
            post(workbench_jobs::run_referee_handler),
        ),
        (
            "/t/{thread}/c/{claim}/run-fidelity",
            Method::POST,
            post(workbench_jobs::run_fidelity_handler),
        ),
        (
            "/t/{thread}/c/{claim}/referee",
            Method::POST,
            post(workbench_jobs::record_referee_handler),
        ),
        (
            "/t/{thread}/c/{claim}/verify",
            Method::POST,
            post(workbench_jobs::verify_claim_handler),
        ),
        (
            "/t/{thread}/notes/save",
            Method::POST,
            post(notes::save_note_handler),
        ),
        (
            "/t/{thread}/notes/spawn-trail",
            Method::POST,
            post(notes::spawn_trail_handler),
        ),
        (
            "/t/{thread}/notes/status",
            Method::POST,
            post(notes::set_trail_status_handler),
        ),
        (
            "/t/{thread}/notes/asset/revert",
            Method::POST,
            post(notes::revert_figure_handler),
        ),
        (
            "/t/{thread}/notes/asset/upload",
            Method::POST,
            post(notes_assets::upload_figure_handler).layer(axum::extract::DefaultBodyLimit::max(
                5 * 1024 * 1024 + 64 * 1024,
            )),
        ),
        (
            "/t/{thread}/notes/scripts/run",
            Method::POST,
            post(notes::run_lab_script_handler),
        ),
        (
            "/t/{thread}/notes/crystallize/single",
            Method::POST,
            post(notes::crystallize_single_handler),
        ),
        (
            "/t/{thread}/notes/crystallize/apply",
            Method::POST,
            post(notes::crystallize_apply_handler),
        ),
        (
            "/t/{thread}/notes/crystallize/dismiss",
            Method::POST,
            post(notes::crystallize_dismiss_handler),
        ),
        (
            "/t/{thread}/manuscript/verify",
            Method::POST,
            post(notes::verify_manuscript_handler),
        ),
        (
            "/t/{thread}/compile-pdf",
            Method::POST,
            post(notes::compile_pdf_handler),
        ),
        (
            "/t/{thread}/api/preview",
            Method::POST,
            post(workbench_jobs::preview_claim_handler),
        ),
        (
            "/t/{thread}/api/preview-md",
            Method::POST,
            post(workbench_jobs::preview_md_handler),
        ),
        (
            "/api/jobs/{job_id}/stream",
            Method::GET,
            get(jobs::stream_job_handler),
        ),
        (
            "/api/jobs/{job_id}/cancel",
            Method::POST,
            post(jobs::cancel_job_handler),
        ),
        (
            "/api/referee-status",
            Method::GET,
            get(workbench_jobs::referee_status_handler),
        ),
    ];
    routes.extend(spool_local_edit_routes());
    routes.extend(swarm_sync_settings_local_edit_routes());
    routes.extend(manuscript_local_edit_routes());
    routes
}

fn spool_local_edit_routes() -> Vec<(&'static str, Method, MethodRouter<Arc<AppState>>)> {
    use handlers::library_spools;
    vec![
        (
            "/api/spools/store",
            Method::GET,
            get(library_spools::api_spools_store_handler),
        ),
        (
            "/library/spools/add",
            Method::POST,
            post(library_spools::library_spools_add_handler),
        ),
        (
            "/library/spools/upload",
            Method::POST,
            post(library_spools::library_spools_upload_handler)
                .layer(axum::extract::DefaultBodyLimit::disable()),
        ),
        (
            "/library/spools/fetch",
            Method::POST,
            post(library_spools::library_spools_fetch_handler),
        ),
        (
            "/library/spools/{mount}/trust",
            Method::POST,
            post(library_spools::library_spools_trust_handler),
        ),
        (
            "/library/spools/{mount}/remove",
            Method::POST,
            post(library_spools::library_spools_remove_handler),
        ),
        (
            "/library/spools/suspect",
            Method::POST,
            post(library_spools::library_spools_suspect_handler),
        ),
        (
            "/library/spools/adopt",
            Method::POST,
            post(library_spools::library_spools_adopt_handler),
        ),
    ]
}

fn swarm_sync_settings_local_edit_routes()
-> Vec<(&'static str, Method, MethodRouter<Arc<AppState>>)> {
    use handlers::{settings, stats, swarm, sync};
    vec![
        (
            "/api/swarm/start",
            Method::POST,
            post(swarm::start_swarm_handler),
        ),
        (
            "/api/swarm/status",
            Method::GET,
            get(swarm::swarm_status_handler),
        ),
        (
            "/api/swarm/preflight",
            Method::GET,
            get(swarm::swarm_preflight_handler),
        ),
        (
            "/api/swarm/cooldowns/clear",
            Method::POST,
            post(swarm::swarm_clear_cooldowns_handler),
        ),
        (
            "/api/swarm/commit-workspace",
            Method::POST,
            post(swarm::swarm_commit_workspace_handler),
        ),
        (
            "/api/swarm/dismiss",
            Method::POST,
            post(swarm::swarm_dismiss_handler),
        ),
        (
            "/api/swarm/{id}/cancel",
            Method::POST,
            post(swarm::swarm_cancel_handler),
        ),
        (
            "/api/swarm/{id}/stream/{thread}/{card}",
            Method::GET,
            get(swarm::swarm_stream_handler),
        ),
        (
            "/api/swarm/{id}/land/{thread}/{card}",
            Method::POST,
            post(swarm::swarm_land_handler),
        ),
        (
            "/api/swarm/{id}/fidelity/{thread}/{card}",
            Method::POST,
            post(swarm::swarm_fidelity_handler),
        ),
        (
            "/api/swarm/{id}/discard/{thread}/{card}",
            Method::POST,
            post(swarm::swarm_discard_handler),
        ),
        ("/sync", Method::GET, get(sync::sync_page_handler)),
        ("/sync/check", Method::POST, post(sync::sync_check_handler)),
        (
            "/sync/commit",
            Method::POST,
            post(sync::sync_commit_handler),
        ),
        ("/sync/run", Method::POST, post(sync::sync_run_handler)),
        (
            "/sync/resolve",
            Method::POST,
            post(sync::sync_resolve_handler),
        ),
        ("/sync/abort", Method::POST, post(sync::sync_abort_handler)),
        ("/stats", Method::GET, get(stats::stats_page_handler)),
        (
            "/api/stats/audit",
            Method::GET,
            get(stats::stats_audit_export_handler),
        ),
        (
            "/settings",
            Method::GET,
            get(settings::settings_page_handler),
        ),
        (
            "/settings/overlay",
            Method::GET,
            get(settings::settings_overlay_handler),
        ),
        (
            "/settings/local",
            Method::POST,
            post(settings::save_local_settings_handler),
        ),
        (
            "/settings/driver",
            Method::POST,
            post(settings::save_driver_handler),
        ),
        (
            "/settings/workspace",
            Method::POST,
            post(settings::save_workspace_settings_handler),
        ),
        (
            "/settings/runner",
            Method::POST,
            post(settings::save_runner_handler),
        ),
        (
            "/settings/thread",
            Method::POST,
            post(settings::save_thread_settings_handler),
        ),
    ]
}

fn manuscript_local_edit_routes() -> Vec<(&'static str, Method, MethodRouter<Arc<AppState>>)> {
    use handlers::manuscript;
    vec![
        (
            "/settings/manuscript-format",
            Method::POST,
            post(manuscript::save_settings_manuscript_format_handler),
        ),
        (
            "/manuscript/new",
            Method::POST,
            post(manuscript::new_manuscript_handler),
        ),
        (
            "/manuscript/{slug}/structure",
            Method::POST,
            post(manuscript::structure_manuscript_handler),
        ),
        (
            "/manuscript/{slug}/undo",
            Method::POST,
            post(manuscript::undo_manuscript_handler),
        ),
        (
            "/manuscript/{slug}/redo",
            Method::POST,
            post(manuscript::redo_manuscript_handler),
        ),
        (
            "/manuscript/{slug}/preview-tex",
            Method::POST,
            post(manuscript::preview_tex_handler),
        ),
        (
            "/manuscript/{slug}/section/save",
            Method::POST,
            post(manuscript::save_section_tex_handler),
        ),
        (
            "/manuscript/{slug}/meta",
            Method::POST,
            post(manuscript::update_meta_handler),
        ),
        (
            "/manuscript/{slug}/slot/editor",
            Method::GET,
            get(manuscript::slot_editor_handler),
        ),
        (
            "/manuscript/{slug}/slot/edit",
            Method::POST,
            post(manuscript::edit_slot_handler),
        ),
        (
            "/manuscript/{slug}/slot/fidelity",
            Method::POST,
            post(manuscript::slot_fidelity_handler),
        ),
        (
            "/manuscript/{slug}/slot/audit-proof",
            Method::POST,
            post(manuscript::slot_audit_proof_handler),
        ),
        (
            "/manuscript/{slug}/slot/splice-backing",
            Method::POST,
            post(manuscript::splice_backing_handler),
        ),
        (
            "/manuscript/{slug}/prose/save",
            Method::POST,
            post(manuscript::save_prose_handler),
        ),
        (
            "/manuscript/{slug}/cards/sync",
            Method::POST,
            post(manuscript::sync_cards_handler),
        ),
        (
            "/manuscript/{slug}/format",
            Method::POST,
            post(manuscript::save_paper_format_handler),
        ),
        (
            "/manuscript/{slug}/source/save",
            Method::POST,
            post(manuscript::save_source_handler),
        ),
        (
            "/manuscript/{slug}/compile",
            Method::POST,
            post(manuscript::compile_manuscript_handler),
        ),
        (
            "/manuscript/{slug}/export-gerby",
            Method::POST,
            post(manuscript::export_gerby_handler),
        ),
        (
            "/manuscript/{slug}/verify",
            Method::POST,
            post(manuscript::verify_workspace_manuscript_handler),
        ),
    ]
}

#[cfg(test)]
fn local_edit_route_specs() -> Vec<(&'static str, Method)> {
    local_edit_routes()
        .into_iter()
        .map(|(path, method, _)| (path, method))
        .collect()
}

pub fn build_router(state: Arc<AppState>) -> Router {
    use handlers::{
        jobs, ledger, library, library_api, library_erratum, library_pdf, library_spools,
        manuscript, notes, notes_assets, routes, threads, workbench,
    };

    let read_routes = Router::new()
        .route("/", get(workbench::index_redirect))
        .route("/graph", get(workbench::workspace_graph_handler))
        .route("/graph/map", get(threads::project_map_handler))
        .route(
            "/t/{thread}/inspector-drawer",
            get(threads::thread_inspector_drawer_handler),
        )
        .route(
            "/signoff-modal",
            get(workbench::workspace_signoff_modal_handler),
        )
        .route("/t/{thread}", get(workbench::thread_workbench_handler))
        .route("/t/{thread}/graph", get(workbench::thread_graph_handler))
        .route(
            "/t/{thread}/signoff-modal",
            get(workbench::thread_signoff_modal_handler),
        )
        .route("/t/{thread}/c/{claim}", get(workbench::workbench_handler))
        .route(
            "/t/{thread}/c/{claim}/signoff-modal",
            get(workbench::card_signoff_modal_handler),
        )
        .route(
            "/t/{thread}/c/{claim}/preview-drawer",
            get(workbench::card_preview_drawer_handler),
        )
        .route(
            "/t/{thread}/c/{claim}/modal",
            get(threads::card_modal_handler),
        )
        .route(
            "/t/{thread}/c/{claim}/referee-report",
            get(jobs::claim_referee_report_handler),
        )
        .route(
            "/t/{thread}/c/{claim}/diff",
            get(workbench::claim_diff_handler),
        )
        .route(
            "/t/{thread}/c/{claim}/referee-prompt",
            get(workbench::referee_prompt_handler),
        )
        .route(
            "/t/{thread}/c/{claim}/context-prompt",
            get(workbench::context_prompt_handler),
        )
        .route(
            "/t/{thread}/c/{claim}/fidelity-prompt",
            get(workbench::fidelity_prompt_handler),
        )
        .route("/t/{thread}/notes", get(notes::notes_handler))
        .route(
            "/t/{thread}/notes/asset/{*path}",
            get(notes::note_asset_handler),
        )
        .route(
            "/t/{thread}/notes/lab-status",
            get(notes::lab_status_handler),
        )
        .route(
            "/t/{thread}/notes/touchpoints",
            get(notes::lab_touchpoints_handler),
        )
        .route(
            "/t/{thread}/notes/brief",
            get(notes_assets::note_brief_handler),
        )
        .route(
            "/t/{thread}/notes/ac-index",
            get(notes_assets::lab_ac_index_handler),
        )
        .route("/t/{thread}/routes", get(routes::routes_handler))
        .route("/t/{thread}/ledger", get(ledger::ledger_handler))
        .route("/t/{thread}/pdf/{*path}", get(notes::pdf_handler))
        .route("/api/version", get(workspace_version_handler))
        .route(
            "/api/library/state",
            get(library_api::library_state_handler),
        )
        .route(
            "/api/library/search",
            get(library_api::library_search_handler),
        )
        .route(
            "/api/spools/search",
            get(library_spools::api_spools_search_handler),
        )
        .route(
            "/api/spools/suggest",
            get(library_spools::api_spools_suggest_handler),
        )
        .route(
            "/api/spools/item",
            get(library_spools::api_spools_item_handler),
        )
        .route(
            "/api/spools/facets",
            get(library_spools::api_spools_facets_handler),
        )
        .route("/library", get(library::library_index_handler))
        .route(
            "/library/spools",
            get(library_spools::library_spools_page_handler),
        )
        .route(
            "/library/spools/{mount}/preview-drawer",
            get(library_spools::library_spool_stack_preview_drawer_handler),
        )
        .route(
            "/library/spools/{mount}/{item}/preview-drawer",
            get(library_spools::library_spool_preview_drawer_handler),
        )
        .route("/library/{source}", get(library::library_source_handler))
        .route(
            "/library/{source}/{item}",
            get(library_spools::library_spool_item_page_handler),
        )
        .route(
            "/library/{source}/detail",
            get(library_api::library_source_detail_handler),
        )
        .route(
            "/library/{source}/preview-drawer",
            get(library_erratum::source_preview_drawer_handler),
        )
        .route(
            "/library/{source}/e/{excerpt}",
            get(library::library_excerpt_handler),
        )
        .route(
            "/library/{source}/e/{excerpt}/preview-drawer",
            get(library_erratum::excerpt_preview_drawer_handler),
        )
        .route(
            "/library/{source}/e/{excerpt}/context-prompt",
            get(library::library_excerpt_context_prompt_handler),
        )
        .route(
            "/library/pdf/{source}",
            get(library_pdf::library_pdf_handler),
        )
        .route(
            "/library/pdf/{source}/page/{page}",
            get(library_pdf::library_pdf_page_handler),
        )
        .route("/manuscript", get(manuscript::manuscript_index_handler))
        .route(
            "/manuscript/{slug}",
            get(manuscript::manuscript_page_handler),
        )
        .route(
            "/manuscript/{slug}/partial",
            get(manuscript::manuscript_partial_handler),
        )
        .route(
            "/manuscript/{slug}/pdf",
            get(manuscript::manuscript_pdf_handler),
        )
        .route(
            "/manuscript/{slug}/diff/{thread}/{card}",
            get(manuscript::manuscript_diff_handler),
        )
        .route(
            "/manuscript/{slug}/audit-report",
            get(manuscript::manuscript_audit_report_handler),
        )
        .route("/favicon.svg", get(assets::serve_favicon_svg))
        .route("/apple-touch-icon.png", get(assets::serve_apple_touch_icon))
        .route("/assets/favicon-32.png", get(assets::serve_favicon_png))
        .route("/assets/app.css", get(assets::serve_app_css))
        .route("/assets/js/{name}", get(assets::serve_app_js))
        .route("/assets/katex.min.js", get(assets::serve_katex_js))
        .route("/assets/katex.min.css", get(assets::serve_katex_css))
        .route(
            "/assets/auto-render.min.js",
            get(assets::serve_katex_autorender),
        )
        .route("/assets/fonts/{name}", get(assets::serve_katex_font));

    let router = if state.mode.is_read_only() {
        read_routes
    } else {
        local_edit_routes()
            .into_iter()
            .fold(read_routes, |r, (path, _, handler)| r.route(path, handler))
    };

    router
        .layer(middleware::from_fn_with_state(
            Arc::clone(&state),
            security_headers_middleware,
        ))
        .with_state(state)
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sigterm) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sigterm.recv().await;
        } else {
            std::future::pending::<()>().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
}

pub async fn serve_on_listener(
    root: PathBuf,
    listener: tokio::net::TcpListener,
    host: &str,
    mode: AccessMode,
    extra_allow_hosts: &[String],
    is_background: bool,
) -> Result<()> {
    validate_serve_bind_policy(host, mode)?;
    let trimmed_host = host.trim();
    let bare_host = trimmed_host
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed_host);
    let actual_port = listener.local_addr()?.port();
    let csrf_token = generate_csrf_token();
    let formatted_host = match bare_host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V6(v6)) => format!("[{v6}]"),
        _ => bare_host.to_string(),
    };
    let mut allowed_hosts = vec![
        format!("{formatted_host}:{actual_port}"),
        format!("localhost:{actual_port}"),
        format!("127.0.0.1:{actual_port}"),
        format!("[::1]:{actual_port}"),
    ];
    for extra in extra_allow_hosts {
        let trimmed = extra.trim();
        if !trimmed.is_empty()
            && !allowed_hosts
                .iter()
                .any(|h| h.eq_ignore_ascii_case(trimmed))
        {
            allowed_hosts.push(trimmed.to_string());
        }
    }
    let state = Arc::new(AppState::new(
        root.canonicalize()?,
        mode,
        csrf_token,
        allowed_hosts,
    ));

    let shutdown_state = Arc::clone(&state);
    let wait_state = Arc::clone(&state);
    let app = build_router(state);
    {
        use std::io::Write;
        let mut stdout = std::io::stdout().lock();
        let _ = writeln!(
            stdout,
            "autocrank server listening on http://{formatted_host}:{actual_port} ({})",
            if mode.is_read_only() {
                "READ-ONLY"
            } else {
                "local edit + CSRF protected"
            }
        );
        if !is_background {
            let _ = writeln!(stdout, "Press Ctrl+C to stop.");
        }
        let _ = stdout.flush();
    }
    if !mode.is_read_only()
        && let Ok(ws_boot) = Workspace::load(&root)
    {
        let all_claims: Vec<(String, String)> = ws_boot
            .threads
            .iter()
            .flat_map(|(ts, td)| {
                td.claims
                    .iter()
                    .filter(|(_, d)| d.frontmatter.kind == crate::model::CardKind::Claim)
                    .map(move |(cid, _)| (ts.clone(), cid.clone()))
            })
            .collect();
        let env_pre = crate::swarm::inspect_targets_env_preflight(&ws_boot, &all_claims);
        use std::io::Write;
        let mut stdout = std::io::stdout().lock();
        for b in &env_pre.blockers {
            let _ = writeln!(
                stdout,
                "[env] [warn] {}{}",
                b.message,
                b.fix_hint
                    .as_deref()
                    .map(|h| format!(" {h}"))
                    .unwrap_or_default()
            );
        }
        for w in &env_pre.warnings {
            let _ = writeln!(
                stdout,
                "[env] [note] {}{}",
                w.message,
                w.fix_hint
                    .as_deref()
                    .map(|h| format!(" {h}"))
                    .unwrap_or_default()
            );
        }
        let _ = stdout.flush();
    }
    let mut serve_fut = Box::pin(std::future::IntoFuture::into_future(
        axum::serve(listener, app).with_graceful_shutdown(async move {
            shutdown_signal().await;
            shutdown_state.begin_shutdown();
        }),
    ));
    let mut shutdown_rx = wait_state.shutdown_rx();
    let serve_res = tokio::select! {
        res = &mut serve_fut => res,
        () = crate::subprocess::wait_for_cancel(&mut shutdown_rx) => {
            match tokio::time::timeout(std::time::Duration::from_secs(2), &mut serve_fut).await {
                Ok(res) => res,
                Err(_) => Ok(()),
            }
        }
    };
    let _ = wait_state
        .wait_for_bg_tasks(std::time::Duration::from_secs(2))
        .await;
    serve_res?;
    Ok(())
}

async fn workspace_version_handler(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let fp = state.workspace_fingerprint_cached().await.unwrap_or(0);
    (
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::CACHE_CONTROL, "no-store"),
        ],
        format!("{fp:016x}"),
    )
}
