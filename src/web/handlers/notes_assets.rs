use crate::crystallize::snapshot_figure_revision;
use crate::markdown::{extract_trail_refs, note_file_slug};
use crate::merkle::{WorkspaceEvaluation, parse_card_ref};
use crate::model::{CardKind, EpistemicState, TaintCategory};
use crate::web::handlers::notes::{MAX_FIGURE_BYTES, find_blocked_external_resource};
use crate::web::http::{load_ws_cached, require_thread, verify_mutation};
use crate::web::state::AppState;
use crate::workspace::{
    ThreadData, Workspace, atomic_write_bytes, is_valid_slug, sanitize_flat_note_name, slugify,
    write_new_file_exclusive,
};
use axum::{
    Json,
    body::Body,
    extract::{Path as AxPath, Query, State},
    http::{HeaderMap, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::UNIX_EPOCH;

#[derive(Deserialize, Default)]
pub struct UploadFigureQuery {
    #[serde(default)]
    name: String,
    #[serde(default)]
    replace: Option<u8>,
}

fn sanitize_upload_name(raw_name: &str) -> Result<(String, String), &'static str> {
    let trimmed = raw_name.trim();
    if trimmed.is_empty()
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || trimmed.bytes().any(|b| b <= 0x1f || b == 0x7f)
    {
        return Err("invalid figure filename");
    }
    let path = Path::new(trimmed);
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    if !matches!(ext.as_str(), "svg" | "png" | "html") {
        return Err("unsupported figure type (expected .svg, .png, or .html)");
    }
    let stem_raw = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("figure");
    let stem = slugify(stem_raw);
    let clean_stem = if stem.is_empty() {
        "figure".to_string()
    } else {
        stem.chars().take(64).collect()
    };
    Ok((clean_stem, ext))
}

/// Verify `threads/<thread>/notes/figures` is a real non-symlink directory confined within the
/// canonical workspace root, creating `notes/` and `notes/figures/` when absent.
fn ensure_confined_figures_dir(root: &Path, thread: &str) -> Result<PathBuf, &'static str> {
    let canon_root = root.canonicalize().map_err(|_| "workspace root missing")?;
    let thread_dir = root.join("threads").join(thread);
    if !thread_dir.is_dir() {
        return Err("thread not found");
    }
    let notes_dir = thread_dir.join("notes");
    if notes_dir.exists() {
        let md = fs::symlink_metadata(&notes_dir).map_err(|_| "cannot stat notes dir")?;
        if md.file_type().is_symlink() || !md.is_dir() {
            return Err("refusing symlinked notes directory");
        }
    } else {
        fs::create_dir_all(&notes_dir).map_err(|_| "failed to create notes directory")?;
    }
    let fig_dir = notes_dir.join("figures");
    if fig_dir.exists() {
        let md = fs::symlink_metadata(&fig_dir).map_err(|_| "cannot stat figures dir")?;
        if md.file_type().is_symlink() || !md.is_dir() {
            return Err("refusing symlinked figures directory");
        }
    } else {
        fs::create_dir_all(&fig_dir).map_err(|_| "failed to create figures directory")?;
    }
    let canon_fig = fig_dir
        .canonicalize()
        .map_err(|_| "cannot resolve figures dir")?;
    if !canon_fig.starts_with(&canon_root) {
        return Err("figures directory escapes workspace root");
    }
    Ok(canon_fig)
}

/// `POST /t/{thread}/notes/asset/upload?name=foo.svg&replace=0|1`
/// Accepts raw binary body (`Content-Type: application/octet-stream`), validates CSRF BEFORE
/// buffering bytes, confines path under `notes/figures/`, blocks external URLs in `.html`,
/// snapshots prior bytes before replace, and writes new files with `O_CREAT | O_EXCL`.
pub async fn upload_figure_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    AxPath(thread): AxPath<String>,
    Query(q): Query<UploadFigureQuery>,
    body: Body,
) -> Response {
    if let Err((code, msg)) = verify_mutation(&state, &headers, None) {
        return (code, Json(serde_json::json!({ "error": msg }))).into_response();
    }
    if !is_valid_slug(&thread) {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "invalid thread slug" })),
        )
            .into_response();
    }
    let (stem, ext) = match sanitize_upload_name(&q.name) {
        Ok(pair) => pair,
        Err(msg) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": msg })),
            )
                .into_response();
        }
    };
    let max_bytes = usize::try_from(MAX_FIGURE_BYTES).unwrap_or(5 * 1024 * 1024);
    let bytes = match axum::body::to_bytes(body, max_bytes).await {
        Ok(b) => b,
        Err(_) => {
            return (
                StatusCode::PAYLOAD_TOO_LARGE,
                Json(serde_json::json!({ "error": "figure exceeds 5 MiB limit" })),
            )
                .into_response();
        }
    };
    if bytes.is_empty() {
        return (
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({ "error": "empty figure upload" })),
        )
            .into_response();
    }
    if ext == "html" {
        let Ok(html_text) = std::str::from_utf8(&bytes) else {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": "HTML figure must be valid UTF-8" })),
            )
                .into_response();
        };
        if let Some((line, url)) = find_blocked_external_resource(html_text) {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({
                    "error": format!("HTML figure blocked: external resource `{url}` on line {line} (Lab figures must be 100% offline)")
                })),
            )
                .into_response();
        }
    }

    let _lock = state.notes_lock.lock().await;
    let fig_dir = match ensure_confined_figures_dir(&state.root, &thread) {
        Ok(d) => d,
        Err(msg) => {
            let status = if msg == "thread not found" {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::BAD_REQUEST
            };
            return (status, Json(serde_json::json!({ "error": msg }))).into_response();
        }
    };

    let replace = q.replace == Some(1);
    let (final_rel, final_path) = if replace {
        let rel = format!("{stem}.{ext}");
        let target = fig_dir.join(&rel);
        if let Ok(md) = fs::symlink_metadata(&target) {
            if md.file_type().is_symlink() {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(serde_json::json!({ "error": "refusing to overwrite symlink" })),
                )
                    .into_response();
            }
            if let Ok(prev_bytes) = fs::read(&target) {
                let _ = snapshot_figure_revision(&state.root, &thread, &rel, &prev_bytes);
            }
        }
        if let Err(e) = atomic_write_bytes(&target, &bytes) {
            return (
                StatusCode::INTERNAL_SERVER_ERROR,
                Json(serde_json::json!({ "error": e.to_string() })),
            )
                .into_response();
        }
        (rel, target)
    } else {
        let mut chosen: Option<(String, PathBuf)> = None;
        for n in 1u32..=999 {
            let rel = if n == 1 {
                format!("{stem}.{ext}")
            } else {
                format!("{stem}-{n}.{ext}")
            };
            let target = fig_dir.join(&rel);
            match write_new_file_exclusive(&target, &bytes) {
                Ok(()) => {
                    chosen = Some((rel, target));
                    break;
                }
                Err(e)
                    if e.downcast_ref::<std::io::Error>()
                        .is_some_and(|ioe| ioe.kind() == std::io::ErrorKind::AlreadyExists) =>
                {
                    continue;
                }
                Err(e) => {
                    return (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        Json(serde_json::json!({ "error": e.to_string() })),
                    )
                        .into_response();
                }
            }
        }
        let Some(pair) = chosen else {
            return (
                StatusCode::CONFLICT,
                Json(serde_json::json!({ "error": "too many figures with that filename" })),
            )
                .into_response();
        };
        pair
    };

    let _ = snapshot_figure_revision(&state.root, &thread, &final_rel, &bytes);
    let md = fs::symlink_metadata(&final_path).ok();
    let mtime_ms = md
        .as_ref()
        .and_then(|m| m.modified().ok())
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map_or(0u64, |d| u64::try_from(d.as_millis()).unwrap_or(u64::MAX));
    let size = md.map_or(bytes.len() as u64, |m| m.len());
    let url = format!("/t/{thread}/notes/asset/{final_rel}");
    Json(serde_json::json!({
        "ok": true,
        "rel": final_rel,
        "url": url,
        "ext": ext,
        "mtime_ms": mtime_ms,
        "size": size,
    }))
    .into_response()
}

fn card_kind_tag(kind: CardKind) -> &'static str {
    match kind {
        CardKind::Claim => "CLAIM",
        CardKind::Definition => "DEF",
        CardKind::Example => "EX",
        CardKind::DeadEnd => "DEAD",
    }
}

fn card_ac_status(
    ws_eval: &WorkspaceEvaluation,
    thread: &str,
    slug: &str,
    kind: CardKind,
) -> &'static str {
    if kind == CardKind::DeadEnd {
        return "DEAD";
    }
    let Some(st) = ws_eval.threads.get(thread).and_then(|t| t.states.get(slug)) else {
        return "OK";
    };
    if st
        .taint_entries
        .iter()
        .any(|te| te.category == TaintCategory::SuspectSource)
    {
        return "SUSPECT";
    }
    match st.state {
        EpistemicState::HumanVerified | EpistemicState::FormalProved => "OK",
        EpistemicState::RefereedPass => "SIGNOFF",
        EpistemicState::RefereeGap | EpistemicState::Falsified | EpistemicState::Cycle => "GAP",
        EpistemicState::Stale => "STALE",
        EpistemicState::Definition | EpistemicState::Example => "OK",
        EpistemicState::DeadEnd => "DEAD",
        _ => "DRAFT",
    }
}

/// `GET /t/{thread}/notes/ac-index` — lazy JSON index powering Lab's shared `[[`, `\`, and `/`
/// caret-anchored autocomplete.
pub async fn lab_ac_index_handler(
    State(state): State<Arc<AppState>>,
    AxPath(thread): AxPath<String>,
) -> Result<Response, Response> {
    let cw = load_ws_cached(&state)?;
    let ws = &cw.ws;
    let td = require_thread(ws, &thread)?;
    let ws_eval = cw.eval();

    let mut cards = Vec::new();
    let mut dead_ends = Vec::new();
    for (slug, doc) in &td.claims {
        let kind = doc.frontmatter.kind;
        let entry = serde_json::json!({
            "slug": slug,
            "title": doc.frontmatter.title,
            "kind": card_kind_tag(kind),
            "status": card_ac_status(&ws_eval, &td.slug, slug, kind),
            "insert": format!("[[{slug}]]"),
        });
        if kind == CardKind::DeadEnd {
            dead_ends.push(entry);
        } else {
            cards.push(entry);
        }
    }

    let mut cross_cards = Vec::new();
    for (t_slug, other_td) in &ws.threads {
        if t_slug == &td.slug {
            continue;
        }
        for (slug, doc) in &other_td.claims {
            let qual = format!("{t_slug}/{slug}");
            cross_cards.push(serde_json::json!({
                "slug": qual,
                "title": doc.frontmatter.title,
                "kind": card_kind_tag(doc.frontmatter.kind),
                "status": card_ac_status(&ws_eval, t_slug, slug, doc.frontmatter.kind),
                "insert": format!("[[{qual}]]"),
            }));
        }
    }

    let mut excerpts = Vec::new();
    for (sid, map) in &ws.library.excerpts {
        for (ex_slug, ex_doc) in map {
            let key = format!("{sid}#{ex_slug}");
            let status = if ex_doc.frontmatter.suspect {
                "SUSPECT"
            } else {
                ws.library
                    .effective_excerpt_status(sid, ex_slug)
                    .short_label()
            };
            excerpts.push(serde_json::json!({
                "slug": key,
                "title": ex_doc.frontmatter.title,
                "locator": ex_doc.frontmatter.locator.as_deref().unwrap_or(""),
                "status": status,
                "insert": format!("[[{key}]]"),
            }));
        }
    }

    // Merge workspace-root and thread-local conventions + KaTeX macros.
    let mut macros = Vec::new();
    let mut seen_macros = BTreeSet::new();
    let katex_map = crate::manuscript::workspace_katex_macros_map(ws, None);
    for (cmd, expansion) in &katex_map {
        if seen_macros.insert(cmd.clone()) {
            macros.push(serde_json::json!({
                "cmd": cmd,
                "def": expansion,
                "insert": cmd,
            }));
        }
    }
    for (key, sym) in ws
        .conventions
        .symbols
        .iter()
        .chain(td.conventions.symbols.iter())
    {
        if !sym.symbol.trim().is_empty() && seen_macros.insert(sym.symbol.trim().to_string()) {
            macros.push(serde_json::json!({
                "cmd": sym.symbol.trim(),
                "def": format!("{key}: {}", sym.definition.trim()),
                "insert": sym.symbol.trim(),
            }));
        }
    }

    let fig_assets = crate::web::views::collect_lab_assets_public(ws, td);
    let figures: Vec<serde_json::Value> = fig_assets
        .into_iter()
        .map(|a| {
            let stem = a.rel.trim_end_matches(&format!(".{}", a.ext));
            serde_json::json!({
                "rel": a.rel,
                "ext": a.ext,
                "insert": format!("![{stem}](figures/{})", a.rel),
            })
        })
        .collect();

    let scripts: Vec<serde_json::Value> = crate::web::views::collect_lab_scripts_public(ws, td)
        .into_iter()
        .map(|s| {
            serde_json::json!({
                "rel": s.rel,
                "runnable": s.runnable,
                "insert": format!("[{}](scripts/{})", s.rel, s.rel),
            })
        })
        .collect();

    Ok(Json(serde_json::json!({
        "thread": td.slug,
        "cards": cards,
        "cross_cards": cross_cards,
        "excerpts": excerpts,
        "dead_ends": dead_ends,
        "macros": macros,
        "figures": figures,
        "scripts": scripts,
    }))
    .into_response())
}

#[derive(Deserialize, Default)]
pub struct NoteBriefQuery {
    file: Option<String>,
    q: Option<String>,
    fig: Option<String>,
    script: Option<String>,
    mode: Option<String>,
}

/// Emit a compact, file-anchored plain-text brief for pasting into Claude Code / Codex /
/// Antigravity (`mode=closure|questions` for full graph closure or open `[?]` list).
pub async fn note_brief_handler(
    State(state): State<Arc<AppState>>,
    AxPath(thread): AxPath<String>,
    Query(q): Query<NoteBriefQuery>,
) -> Result<Response, Response> {
    let cw = load_ws_cached(&state)?;
    let ws = &cw.ws;
    let td = require_thread(ws, &thread)?;
    let file_name = q
        .file
        .as_deref()
        .and_then(|f| sanitize_flat_note_name(f).ok())
        .unwrap_or_else(|| "scratch.md".to_string());
    let mode = q.mode.as_deref().map(str::trim).unwrap_or("");
    let out = if matches!(mode, "closure" | "questions") {
        let ws_eval = cw.eval();
        build_graph_closure_brief(ws, td, &ws_eval, &file_name, mode)
    } else {
        let mut s = format!("Thread: `{thread}`\nTrail: `threads/{thread}/notes/{file_name}`\n");
        if let Some(fig) = q.fig.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            s.push_str(&format!("Figure: `threads/{thread}/notes/figures/{fig}`\n"));
        }
        if let Some(script) = q.script.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            s.push_str(&format!(
                "Script: `threads/{thread}/notes/scripts/{script}`\n"
            ));
        }
        if let Some(question) = q.q.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            s.push_str(&format!("\nFocus:\n{question}\n"));
        }
        if let Some(note) = td.notes.iter().find(|n| n.slug == file_name) {
            let refs = extract_trail_refs(&note.raw_text);
            if !refs.is_empty() {
                s.push_str(&format!("\nLinked Board/SRC refs: {}\n", refs.join(", ")));
            }
        }
        s
    };
    let mut hdrs = HeaderMap::new();
    hdrs.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("text/plain; charset=utf-8"),
    );
    Ok((hdrs, out).into_response())
}

/// Build an enriched graph-closure plain-text brief (`mode = "closure" | "questions" | "section"`)
/// for external harnesses, bundling resolved conventions, card statements, verbatim excerpts,
/// and targeting dead ends.
fn build_graph_closure_brief(
    ws: &Workspace,
    td: &ThreadData,
    ws_eval: &WorkspaceEvaluation,
    file_name: &str,
    mode: &str,
) -> String {
    let note = td.notes.iter().find(|n| n.slug == file_name);
    let raw = note.map_or("", |n| n.raw_text.as_str());
    let mut out = format!(
        "Thread: `{}`\nTrail: `threads/{}/notes/{}`\n",
        td.slug,
        td.slug,
        sanitize_flat_note_name(file_name).unwrap_or_else(|_| note_file_slug(file_name))
    );

    if mode == "questions" {
        let qs: Vec<&str> = raw
            .lines()
            .map(str::trim)
            .filter(|l| l.starts_with("- [?]") || l.starts_with("* [?]"))
            .collect();
        out.push_str(&format!("\nOpen questions ({}):\n", qs.len()));
        if qs.is_empty() {
            out.push_str("(none)\n");
        } else {
            for q in qs {
                out.push_str(&format!("{q}\n"));
            }
        }
        return out;
    }

    let refs = extract_trail_refs(raw);
    let mut conv_lines = Vec::new();
    for (k, v) in ws
        .conventions
        .symbols
        .iter()
        .chain(td.conventions.symbols.iter())
    {
        conv_lines.push(format!(
            "- `{k}` ({}): {}",
            v.symbol.trim(),
            v.definition.trim()
        ));
    }
    if !conv_lines.is_empty() {
        out.push_str("\nShared & thread conventions:\n");
        for l in conv_lines.iter().take(24) {
            out.push_str(l);
            out.push('\n');
        }
    }

    let mut card_blocks = Vec::new();
    let mut dead_blocks = Vec::new();
    let mut src_blocks = Vec::new();
    let mut seen_cards = BTreeSet::new();

    for r in &refs {
        if let Some((sid, ex_slug)) = r.split_once('#') {
            if let Some(ex) = ws.library.excerpts.get(sid).and_then(|m| m.get(ex_slug)) {
                let flag = if ex.frontmatter.suspect {
                    " [SUSPECT]"
                } else {
                    ""
                };
                let body = ex.verbatim_body.trim();
                src_blocks.push(format!(
                    "- `{sid}#{ex_slug}`{flag} ({}): {}",
                    ex.frontmatter.title,
                    body.lines().take(4).collect::<Vec<_>>().join(" ")
                ));
            }
            continue;
        }
        let (t, c) = parse_card_ref(&td.slug, r);
        if let Some(doc) = ws.card(t, c)
            && seen_cards.insert((t.to_string(), c.to_string()))
        {
            let st = card_ac_status(ws_eval, t, c, doc.frontmatter.kind);
            let stmt = doc
                .statement_section
                .trim()
                .lines()
                .take(4)
                .collect::<Vec<_>>()
                .join(" ");
            let line = format!("- `{t}/{c}` [{st}] ({}): {stmt}", doc.frontmatter.title);
            if doc.frontmatter.kind == CardKind::DeadEnd {
                dead_blocks.push(line);
            } else {
                card_blocks.push(line);
            }
        }
    }

    // Also pull any logged DeadEnd cards targeting the referenced claims.
    for (slug, doc) in &td.claims {
        if doc.frontmatter.kind == CardKind::DeadEnd
            && !seen_cards.contains(&(td.slug.clone(), slug.clone()))
            && doc.frontmatter.targets.iter().any(|tgt| {
                let (tt, tc) = parse_card_ref(&td.slug, tgt);
                seen_cards.contains(&(tt.to_string(), tc.to_string()))
            })
        {
            let stmt = doc
                .statement_section
                .trim()
                .lines()
                .take(3)
                .collect::<Vec<_>>()
                .join(" ");
            dead_blocks.push(format!(
                "- `{}/{slug}` [DEAD END] ({}): {stmt}",
                td.slug, doc.frontmatter.title
            ));
        }
    }

    if !card_blocks.is_empty() {
        out.push_str("\nReferenced Board cards:\n");
        for b in &card_blocks {
            out.push_str(b);
            out.push('\n');
        }
    }
    if !src_blocks.is_empty() {
        out.push_str("\nReferenced Library excerpts:\n");
        for b in &src_blocks {
            out.push_str(b);
            out.push('\n');
        }
    }
    if !dead_blocks.is_empty() {
        out.push_str("\nKnown dead ends (do not repeat):\n");
        for b in &dead_blocks {
            out.push_str(b);
            out.push('\n');
        }
    }
    out
}
