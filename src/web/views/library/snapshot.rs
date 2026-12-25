use crate::library::{
    EffectiveExcerptStatus, IndexedTexEnvs, MAX_TRANSCRIPT_BYTES, ParsedSourceMeta, TexDiffLine,
    cached_pdf_page_count, clean_tex_env_inner, compute_canonical_ref_codes,
    compute_tex_diff_lines, excerpt_canonical_url, excerpt_verify_hash,
    extract_latest_suspect_reason, has_doubt_marker, is_formatting_only_tex_diff, is_stub_excerpt,
    list_source_tex_envs_for_source, parse_rosetta_for_source, parse_scan_flag, parse_source_meta,
    parse_source_ref, parse_transcript_page_coverage, pdftoppm_available,
    resolve_excerpt_context_ref, resolve_local_pdf_blob, strip_suspect_bullet_from_notes,
};
use crate::manuscript::WorkspaceManuscriptCitations;
use crate::markdown::{render_markdown_in_workspace, rewrite_html_links};
use crate::merkle::{WorkspaceEvaluation, evaluate_workspace};
use crate::model::{
    BadgeTone, CardKind, ExcerptVerifyMethod, LibrarySource, Lifecycle, SourceProvenance,
};
use crate::web::types::AccessMode;
use crate::web::urls;
use crate::workspace::{ThreadData, Workspace, safe_join};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;

#[derive(Debug, Clone, Serialize)]
pub struct ThreadBrief {
    pub slug: String,
    pub title: String,
    pub mode: String,
    pub status: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ManuscriptBrief {
    pub slug: String,
    pub title: String,
    pub href: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SharedConventionItem {
    pub key: String,
    pub symbol: String,
    pub symbol_html: String,
    pub definition: String,
    pub definition_html: String,
    pub source_notation: Option<String>,
    pub source_notation_html: Option<String>,
    pub katex_macro: Option<(String, String)>,
    pub expanded_tex: Option<String>,
    pub ledger_href: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ScanFlagItem {
    pub raw: String,
    pub code: String,
    pub label: String,
    pub detail: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CardRefItem {
    pub key: String,
    pub thread: String,
    pub card: String,
    pub title: String,
    pub href: String,
    pub tone: String,
    pub state_label: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExcerptIndexItem {
    pub slug: String,
    pub title: String,
    pub locator: Option<String>,
    pub pages: Option<String>,
    pub page_start: Option<u32>,
    pub display_locator: Option<String>,
    pub status: String,
    pub effective_status: String,
    pub receipt_method: Option<String>,
    pub signed_by: Option<String>,
    pub verified_at: Option<String>,
    pub suspect: bool,
    pub suspect_reason: Option<String>,
    pub erratum: Option<String>,
    pub superseded_by: Option<String>,
    pub context: Vec<String>,
    pub conventions: Vec<String>,
    pub standing_assumptions: Option<String>,
    pub standing_assumptions_html: Option<String>,
    pub defaults: BTreeMap<String, String>,
    pub used_by: Vec<CardRefItem>,
    pub audited_by: Vec<CardRefItem>,
    pub manuscripts: Vec<String>,
    pub has_doubt: bool,
    pub is_stub: bool,
    pub body_hash: String,
    pub raw_sha256: String,
    pub verbatim_text: String,
    pub notes_text: String,
    pub canonical_url: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SourceIndexItem {
    pub id: String,
    pub version_etag: String,
    pub ref_code: String,
    pub citation: String,
    pub title: String,
    pub authors: String,
    pub year: String,
    pub cite_key: String,
    pub kind: String,
    pub kind_badge: String,
    pub provenance: String,
    pub is_caveat: bool,
    pub is_tainted: bool,
    pub arxiv_id: Option<String>,
    pub doi: Option<String>,
    pub url: Option<String>,
    pub canonical_url: Option<String>,
    pub identifier: Option<String>,
    pub ref_note: String,
    pub standing_assumptions: Option<String>,
    pub standing_assumptions_html: Option<String>,
    pub defaults: BTreeMap<String, String>,
    pub bibtex: Option<String>,
    pub has_pdf: bool,
    pub expects_pdf: bool,
    pub can_hydrate_remote: bool,
    pub has_tex: bool,
    pub has_transcript: bool,
    pub transcript_pages: Vec<String>,
    pub scan_flags: Vec<ScanFlagItem>,
    pub used_by: Vec<CardRefItem>,
    pub bare_cites: usize,
    pub threads: Vec<String>,
    pub manuscripts: Vec<String>,
    pub direct_dependents: usize,
    pub total_dependents: usize,
    pub excerpts: Vec<ExcerptIndexItem>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExcerptDetailItem {
    pub verbatim_html: String,
    pub notes_html: String,
    pub raw_sha256: String,
    pub body_hash: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct TexEnvSummary {
    pub index: usize,
    pub env_name: String,
    pub is_trusted: bool,
    pub label: Option<String>,
    pub preview: String,
    pub body: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExcerptTexDiff {
    pub env_index: usize,
    pub env_name: String,
    pub is_trusted: bool,
    pub label: Option<String>,
    pub exact: bool,
    pub formatting_only: bool,
    pub tex_block: String,
    pub lines: Vec<TexDiffLine>,
}

#[derive(Debug, Clone, Serialize)]
pub struct SourceNotationMapItem {
    pub key: String,
    pub symbol: String,
    pub symbol_html: String,
    pub expr: String,
    pub expr_html: String,
    pub where_label: String,
    pub full_note: String,
    pub diverges: bool,
    pub applies_specifically: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct SourceDetailPayload {
    pub source_id: String,
    pub pdf_page_count: Option<u32>,
    pub excerpts: BTreeMap<String, ExcerptDetailItem>,
    pub transcript_rel: Option<String>,
    pub transcript_html: Option<String>,
    pub transcript_pages: Vec<String>,
    pub tex_envs: Vec<TexEnvSummary>,
    pub tex_diffs: BTreeMap<String, ExcerptTexDiff>,
    pub notation_maps: Vec<SourceNotationMapItem>,
    pub conventions_by_paper_href: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SpoolMountSummary {
    pub mount: String,
    pub pack_name: String,
    pub kind: String,
    pub version: String,
    pub trust: String,
    pub file_sha256: String,
    pub hydrated: bool,
    pub cited_count: usize,
    pub suspect_count: usize,
    pub scan_flags: Vec<String>,
    pub has_remote_url: bool,
    pub note: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CitedSpoolItemSummary {
    pub mount: String,
    pub id: String,
    pub ref_str: String,
    pub kind: String,
    pub state: String,
    pub title: String,
    pub locator: String,
    pub suspect: bool,
    pub used_by: Vec<CardRefItem>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LibraryWorkspaceSnapshot {
    pub version_etag: String,
    pub active_thread: String,
    pub read_only: bool,
    pub static_export: bool,
    pub include_pdfs: bool,
    pub pdf_png_available: bool,
    pub static_prefix: String,
    pub threads: Vec<ThreadBrief>,
    pub manuscripts: Vec<ManuscriptBrief>,
    pub conventions: Vec<SharedConventionItem>,
    pub sources: Vec<SourceIndexItem>,
    pub spools: Vec<SpoolMountSummary>,
    pub cited_spools: Vec<CitedSpoolItemSummary>,
    pub missing_spool_count: usize,
}

#[derive(Debug, Clone, Serialize)]
pub struct LibraryBootPayload {
    pub initial_tab: String,
    pub selected_source: Option<String>,
    pub selected_excerpt: Option<String>,
    pub selected_spool_ref: Option<String>,
    pub initial_spool_mount: Option<String>,
    pub initial_from: Option<String>,
    pub initial_page: Option<u32>,
    pub initial_query: Option<String>,
    pub flash: Option<String>,
    pub flash_err: Option<String>,
    pub snapshot: LibraryWorkspaceSnapshot,
    pub initial_detail: Option<SourceDetailPayload>,
}

pub fn resolve_source_transcript_on_disk(
    ws: &Workspace,
    sid: &str,
    src: &LibrarySource,
) -> Option<(String, String)> {
    let lib_dir = ws.root.join("library");
    let tr_dir = lib_dir.join("transcripts");
    let default_rel = format!("transcripts/{sid}.md");
    let rel = src.transcript.as_deref().unwrap_or(&default_rel);
    let p = safe_join(&lib_dir, rel).ok()?;
    if !p.starts_with(&tr_dir) || !p.is_file() {
        return None;
    }
    if fs::metadata(&p).is_ok_and(|m| m.len() as usize > MAX_TRANSCRIPT_BYTES) {
        return None;
    }
    let text = fs::read_to_string(&p).ok()?;
    Some((rel.to_string(), text))
}

fn effective_status_code(st: EffectiveExcerptStatus) -> &'static str {
    st.prompt_tag()
}

pub fn build_library_snapshot(
    ws: &Workspace,
    active_thread: &ThreadData,
    mode: AccessMode,
    static_depth: usize,
) -> LibraryWorkspaceSnapshot {
    let ms = WorkspaceManuscriptCitations::collect(ws);
    build_library_snapshot_with_ms(ws, active_thread, &ms, mode, static_depth)
}

pub fn build_library_snapshot_with_eval(
    ws: &Workspace,
    eval: &WorkspaceEvaluation,
    active_thread: &ThreadData,
    mode: AccessMode,
    static_depth: usize,
) -> LibraryWorkspaceSnapshot {
    let ms = WorkspaceManuscriptCitations::collect(ws);
    build_library_snapshot_inner(ws, eval, active_thread, &ms, mode, static_depth)
}

#[derive(Default)]
struct ReverseCitationMaps {
    src_used_by: BTreeMap<String, Vec<CardRefItem>>,
    src_bare_cites: BTreeMap<String, usize>,
    ex_used_by: BTreeMap<(String, String), Vec<CardRefItem>>,
    ex_audited_by: BTreeMap<(String, String), Vec<CardRefItem>>,
    src_threads: BTreeMap<String, BTreeSet<String>>,
}

fn card_tone_str(tone: BadgeTone) -> &'static str {
    match tone {
        BadgeTone::Success => "ok",
        BadgeTone::Primary => "live",
        BadgeTone::Warning => "warn",
        BadgeTone::Error => "err",
        BadgeTone::Muted => "mute",
    }
}

fn collect_reverse_citation_maps(
    ws: &Workspace,
    eval: &WorkspaceEvaluation,
    card_href: &dyn Fn(&str, &str) -> String,
) -> ReverseCitationMaps {
    let mut maps = ReverseCitationMaps::default();
    for (t_slug, td) in &ws.threads {
        for (c_id, cdoc) in &td.claims {
            if cdoc.frontmatter.lifecycle != Lifecycle::Active {
                continue;
            }
            let (tone, state_label) = eval
                .card(t_slug, c_id)
                .map(|st| (card_tone_str(st.tone).to_string(), st.label.clone()))
                .unwrap_or_else(|| ("mute".to_string(), String::new()));
            let cref = CardRefItem {
                key: format!("{t_slug}/{c_id}"),
                thread: t_slug.clone(),
                card: c_id.clone(),
                title: cdoc.frontmatter.title.clone(),
                href: card_href(t_slug, c_id),
                tone,
                state_label,
            };
            let is_dead = cdoc.frontmatter.kind == CardKind::DeadEnd;
            for raw in &cdoc.frontmatter.sources {
                let (sid, ex_opt) = parse_source_ref(raw);
                if sid.is_empty() {
                    continue;
                }
                maps.src_threads
                    .entry(sid.to_string())
                    .or_default()
                    .insert(t_slug.clone());
                if !is_dead {
                    let s_list = maps.src_used_by.entry(sid.to_string()).or_default();
                    if !s_list.iter().any(|x| x.key == cref.key) {
                        s_list.push(cref.clone());
                    }
                    if let Some(ex) = ex_opt {
                        let e_list = maps
                            .ex_used_by
                            .entry((sid.to_string(), ex.to_string()))
                            .or_default();
                        if !e_list.iter().any(|x| x.key == cref.key) {
                            e_list.push(cref.clone());
                        }
                    } else {
                        *maps.src_bare_cites.entry(sid.to_string()).or_default() += 1;
                    }
                }
            }
            if let Some(ref ae) = cdoc.frontmatter.audited_excerpt {
                let (sid, ex_opt) = parse_source_ref(ae);
                if !sid.is_empty() {
                    maps.src_threads
                        .entry(sid.to_string())
                        .or_default()
                        .insert(t_slug.clone());
                    if let Some(ex) = ex_opt {
                        maps.ex_audited_by
                            .entry((sid.to_string(), ex.to_string()))
                            .or_default()
                            .push(cref.clone());
                    }
                }
            }
        }
    }
    maps
}

struct SourceIndexBuildCtx<'a> {
    ws: &'a Workspace,
    active_thread: &'a str,
    maps: &'a ReverseCitationMaps,
    ms_cites: &'a WorkspaceManuscriptCitations,
    source_dependents: &'a BTreeMap<String, (usize, usize, bool)>,
}

fn build_source_index_item(
    ctx: &SourceIndexBuildCtx<'_>,
    sid: &str,
    src: &LibrarySource,
    etag_buf: &mut String,
) -> (SourceIndexItem, Vec<String>) {
    let ws = ctx.ws;
    let maps = ctx.maps;
    let ms_cites = ctx.ms_cites;
    let source_dependents = ctx.source_dependents;
    let meta = parse_source_meta(sid, src);
    let has_pdf = resolve_local_pdf_blob(&ws.root, sid, src).is_ok();
    let expects_pdf = src.expects_pdf_blob();
    let can_hydrate_remote =
        !has_pdf && (src.arxiv_id.is_some() || src.downloadable_pdf_url().is_some());
    let has_tex = src
        .tex_dir
        .as_ref()
        .is_some_and(|d| ws.root.join("library").join(d).is_dir());
    let transcript_loaded = resolve_source_transcript_on_disk(ws, sid, src);
    let has_transcript = transcript_loaded.is_some();
    let transcript_pages = match (&src.transcript, transcript_loaded.as_ref()) {
        (Some(_), Some((_, text))) => crate::library::parse_transcript_page_coverage(text),
        _ => Vec::new(),
    };
    let canonical_url = src
        .canonical_doi_url()
        .or_else(|| src.safe_web_url().map(str::to_string));
    let scan_flags: Vec<ScanFlagItem> = src
        .scan_flags
        .iter()
        .map(|raw| {
            let (code, detail) = parse_scan_flag(raw);
            ScanFlagItem {
                raw: raw.clone(),
                code: code.to_string(),
                label: super::super::source_flags::human_flag_label(code).to_string(),
                detail: detail.to_string(),
            }
        })
        .collect();
    let (direct_dependents, total_dependents, _) =
        source_dependents.get(sid).copied().unwrap_or((0, 0, false));
    let (title, authors, year, cite_key, surnames) = (
        meta.title,
        meta.authors,
        meta.year,
        meta.cite_key,
        meta.surnames,
    );

    let mut excerpts: Vec<ExcerptIndexItem> = ws
        .library
        .excerpts
        .get(sid)
        .map(|ex_map| {
            ex_map
                .iter()
                .map(|(ex_slug, doc)| {
                    let eff = ws.library.effective_excerpt_status(sid, ex_slug);
                    let rec = ws
                        .library
                        .excerpt_receipts
                        .get(sid)
                        .and_then(|m| m.get(ex_slug));
                    let body_hash = excerpt_verify_hash(doc);
                    let raw_sha256 = crate::merkle::sha256_bytes(doc.raw_text.as_bytes());
                    let ex_sa = doc
                        .frontmatter
                        .standing_assumptions
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .map(str::to_string);
                    let ex_sa_html = ex_sa
                        .as_deref()
                        .map(|s| render_markdown_in_workspace(s, ws, ctx.active_thread));
                    let context: Vec<String> = doc
                        .frontmatter
                        .context
                        .iter()
                        .map(|c| {
                            let (cs, ce) = resolve_excerpt_context_ref(sid, c);
                            format!("{cs}#{ce}")
                        })
                        .collect();
                    let used_by = maps
                        .ex_used_by
                        .get(&(sid.to_string(), ex_slug.clone()))
                        .cloned()
                        .unwrap_or_default();
                    let audited_by = maps
                        .ex_audited_by
                        .get(&(sid.to_string(), ex_slug.clone()))
                        .cloned()
                        .unwrap_or_default();
                    let ms_list: Vec<String> = ms_cites
                        .by_excerpt
                        .get(&(sid.to_string(), ex_slug.clone()))
                        .map(|s| s.iter().cloned().collect())
                        .unwrap_or_default();
                    let suspect_reason = if doc.frontmatter.suspect {
                        extract_latest_suspect_reason(&doc.notes_section)
                    } else {
                        None
                    };
                    let item = ExcerptIndexItem {
                        slug: ex_slug.clone(),
                        title: doc.frontmatter.title.clone(),
                        locator: doc.frontmatter.locator.clone(),
                        pages: doc.frontmatter.pages.clone(),
                        page_start: doc.frontmatter.effective_page_start(),
                        display_locator: doc.frontmatter.display_locator(),
                        status: doc.frontmatter.status.label().to_string(),
                        effective_status: effective_status_code(eff).to_string(),
                        receipt_method: rec.map(|r| r.method.label().to_string()),
                        signed_by: rec
                            .filter(|r| r.method == ExcerptVerifyMethod::HumanVerified)
                            .and_then(|r| r.signed_by.clone()),
                        verified_at: rec.map(|r| r.verified_at.to_rfc3339()),
                        suspect: doc.frontmatter.suspect,
                        suspect_reason,
                        erratum: doc.frontmatter.erratum_note().map(str::to_string),
                        superseded_by: doc.frontmatter.superseded_by_card().map(str::to_string),
                        context,
                        conventions: doc.frontmatter.conventions.clone(),
                        standing_assumptions: ex_sa,
                        standing_assumptions_html: ex_sa_html,
                        defaults: doc.frontmatter.defaults.clone(),
                        used_by,
                        audited_by,
                        manuscripts: ms_list,
                        has_doubt: has_doubt_marker(&doc.notes_section)
                            || has_doubt_marker(&doc.verbatim_body),
                        is_stub: is_stub_excerpt(doc),
                        body_hash: body_hash.clone(),
                        raw_sha256: raw_sha256.clone(),
                        verbatim_text: doc.verbatim_body.trim().to_string(),
                        notes_text: doc.notes_section.trim().to_string(),
                        canonical_url: excerpt_canonical_url(src, &doc.frontmatter),
                    };
                    etag_buf.push_str(&format!(
                        "{sid}#{ex_slug}:{}:{}:{}:{}:{};",
                        raw_sha256,
                        item.effective_status,
                        item.suspect,
                        item.erratum.as_deref().unwrap_or(""),
                        item.used_by.len()
                    ));
                    item
                })
                .collect()
        })
        .unwrap_or_default();

    // True page/locator order rather than raw alphabetical slug order
    excerpts.sort_by(|a, b| {
        a.page_start
            .unwrap_or(u32::MAX)
            .cmp(&b.page_start.unwrap_or(u32::MAX))
            .then_with(|| a.slug.cmp(&b.slug))
    });

    let used_by = maps.src_used_by.get(sid).cloned().unwrap_or_default();
    let bare_cites = maps.src_bare_cites.get(sid).copied().unwrap_or(0);
    let src_thr: Vec<String> = maps
        .src_threads
        .get(sid)
        .map(|s| s.iter().cloned().collect())
        .unwrap_or_default();
    let src_ms: Vec<String> = ms_cites
        .by_source
        .get(sid)
        .map(|s| s.iter().cloned().collect())
        .unwrap_or_default();

    let mut src_etag_buf = String::with_capacity(256);
    for ex in &excerpts {
        src_etag_buf.push_str(&format!(
            "E:{}:{}:{}:{}:{}:{}:{};",
            ex.slug,
            ex.raw_sha256,
            ex.effective_status,
            ex.suspect,
            ex.erratum.as_deref().unwrap_or(""),
            ex.used_by.len(),
            ex.audited_by.len()
        ));
        for u in &ex.used_by {
            src_etag_buf.push_str(&format!("u:{}:{};", u.key, u.tone));
        }
        for a in &ex.audited_by {
            src_etag_buf.push_str(&format!("a:{}:{};", a.key, a.tone));
        }
        for m in &ex.manuscripts {
            src_etag_buf.push_str(m);
            src_etag_buf.push(',');
        }
    }
    let transcript_hash = transcript_loaded
        .as_ref()
        .map(|(_, text)| crate::merkle::sha256_bytes(text.as_bytes()))
        .unwrap_or_default();
    let src_sa = src
        .standing_assumptions
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let src_sa_html = src_sa
        .as_deref()
        .map(|s| render_markdown_in_workspace(s, ws, ctx.active_thread));
    let src_defs_sig: String = src
        .defaults
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join(",");
    src_etag_buf.push_str(&format!(
        "S:{sid}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{}:{};",
        src.citation,
        src.effective_kind().label(),
        src.provenance.label(),
        src.doi.as_deref().unwrap_or(""),
        src.url.as_deref().unwrap_or(""),
        src.identifier.as_deref().unwrap_or(""),
        src.ref_note,
        src_sa.as_deref().unwrap_or(""),
        src_defs_sig,
        src.bibtex.as_deref().unwrap_or(""),
        has_pdf,
        has_tex,
        transcript_hash,
        src.scan_flags.join("|"),
        used_by.len(),
        src_ms.join(","),
    ));
    for u in &used_by {
        src_etag_buf.push_str(&format!("su:{}:{};", u.key, u.tone));
    }
    let src_version_etag = crate::merkle::sha256_bytes(src_etag_buf.as_bytes())[..16].to_string();
    etag_buf.push_str(&format!("SE:{sid}:{src_version_etag};"));

    (
        SourceIndexItem {
            id: sid.to_string(),
            version_etag: src_version_etag,
            ref_code: String::new(),
            citation: src.citation.clone(),
            title,
            authors,
            year,
            cite_key,
            kind: src.effective_kind().label().to_string(),
            kind_badge: src.effective_kind().short_badge().to_string(),
            provenance: src.provenance.label().to_string(),
            is_caveat: src.provenance.is_caveat_source(),
            is_tainted: src.provenance.is_tainted(),
            arxiv_id: src.arxiv_id.clone(),
            doi: src.doi.clone(),
            url: src.safe_web_url().map(str::to_string),
            canonical_url,
            identifier: src.identifier.clone(),
            ref_note: src.ref_note.clone(),
            standing_assumptions: src_sa,
            standing_assumptions_html: src_sa_html,
            defaults: src.defaults.clone(),
            bibtex: src.bibtex.clone(),
            has_pdf,
            expects_pdf,
            can_hydrate_remote,
            has_tex,
            has_transcript,
            transcript_pages,
            scan_flags,
            used_by,
            bare_cites,
            threads: src_thr,
            manuscripts: src_ms,
            direct_dependents,
            total_dependents,
            excerpts,
        },
        surnames,
    )
}

pub fn build_library_snapshot_with_ms(
    ws: &Workspace,
    active_thread: &ThreadData,
    ms_cites: &WorkspaceManuscriptCitations,
    mode: AccessMode,
    static_depth: usize,
) -> LibraryWorkspaceSnapshot {
    let eval = evaluate_workspace(ws);
    build_library_snapshot_inner(ws, &eval, active_thread, ms_cites, mode, static_depth)
}

fn build_library_snapshot_inner(
    ws: &Workspace,
    eval: &WorkspaceEvaluation,
    active_thread: &ThreadData,
    ms_cites: &WorkspaceManuscriptCitations,
    mode: AccessMode,
    static_depth: usize,
) -> LibraryWorkspaceSnapshot {
    let is_static = mode.is_static_export();
    let prefix = if is_static && static_depth > 0 {
        "../".repeat(static_depth)
    } else {
        String::new()
    };
    let card_href = |t: &str, c: &str| {
        if is_static && static_depth > 0 {
            format!("{prefix}t/{t}/c/{c}/index.html")
        } else {
            urls::card_url(t, c)
        }
    };
    let rw = |html: String| {
        if is_static && static_depth > 0 {
            rewrite_html_links(&html, static_depth)
        } else {
            html
        }
    };
    let maps = collect_reverse_citation_maps(ws, eval, &card_href);
    let source_dependents = crate::frontier::precompute_source_dependents(ws);
    let threads: Vec<ThreadBrief> = ws
        .threads
        .iter()
        .map(|(slug, td)| ThreadBrief {
            slug: slug.clone(),
            title: td.config.title.clone(),
            mode: td.config.mode.to_string(),
            status: td.config.status.label().to_string(),
        })
        .collect();
    let manuscripts: Vec<ManuscriptBrief> = ms_cites
        .manuscripts
        .iter()
        .map(|(slug, title)| ManuscriptBrief {
            slug: slug.clone(),
            title: title.clone(),
            href: if is_static && static_depth > 0 {
                format!("{prefix}manuscript/{slug}/index.html")
            } else {
                urls::manuscript_url(
                    Some(slug),
                    (!is_static).then_some(active_thread.slug.as_str()),
                )
            },
        })
        .collect();

    let render_md = |s: &str| rw(render_markdown_in_workspace(s, ws, &active_thread.slug));
    let conventions: Vec<SharedConventionItem> = ws
        .conventions
        .symbols
        .iter()
        .map(|(key, cv)| {
            let sn = cv
                .source_notation
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_string);
            let ledger_href = if is_static && static_depth > 0 {
                format!(
                    "{prefix}t/{}/ledger/index.html#shared-conv-{key}",
                    active_thread.slug
                )
            } else {
                urls::thread_ledger_url(&active_thread.slug, Some(&format!("shared-conv-{key}")))
            };
            SharedConventionItem {
                key: key.clone(),
                symbol: cv.symbol.clone(),
                symbol_html: crate::web::views::ledger_sym::render_convention_symbol_html(
                    &cv.symbol,
                ),
                definition: cv.definition.clone(),
                definition_html: render_md(&cv.definition),
                source_notation_html: sn.as_deref().map(render_md),
                source_notation: sn,
                katex_macro: cv.effective_tex_macro(key),
                expanded_tex: cv.normalized_expanded_tex().map(str::to_string),
                ledger_href,
            }
        })
        .collect();

    let mut etag_buf = String::new();
    let mut sources = Vec::with_capacity(ws.library.index.sources.len());
    let mut surnames_per_source = Vec::with_capacity(ws.library.index.sources.len());
    let src_ctx = SourceIndexBuildCtx {
        ws,
        active_thread: &active_thread.slug,
        maps: &maps,
        ms_cites,
        source_dependents: &source_dependents,
    };
    for (sid, src) in &ws.library.index.sources {
        let (item, surnames) = build_source_index_item(&src_ctx, sid, src, &mut etag_buf);
        sources.push(item);
        surnames_per_source.push(surnames);
    }
    let ref_inputs: Vec<(&str, &str, &[String])> = sources
        .iter()
        .zip(surnames_per_source.iter())
        .map(|(src, surnames)| (src.id.as_str(), src.year.as_str(), surnames.as_slice()))
        .collect();
    let ref_codes = compute_canonical_ref_codes(&ref_inputs);
    for (src, code) in sources.iter_mut().zip(ref_codes) {
        src.ref_code = code;
    }
    for cv in &conventions {
        let (km_k, km_v) = cv
            .katex_macro
            .as_ref()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .unwrap_or(("", ""));
        etag_buf.push_str(&format!(
            "C:{}:{}:{}:{km_k}={km_v}:{}:{};",
            cv.key,
            cv.symbol,
            cv.definition,
            cv.source_notation.as_deref().unwrap_or(""),
            cv.expanded_tex.as_deref().unwrap_or("")
        ));
    }
    let (spools, cited_spools, missing_spool_count) =
        build_spools_snapshot_data(ws, eval, &card_href, &mut etag_buf);
    LibraryWorkspaceSnapshot {
        version_etag: crate::merkle::sha256_bytes(etag_buf.as_bytes())[..16].to_string(),
        active_thread: active_thread.slug.clone(),
        read_only: mode.is_read_only(),
        static_export: is_static,
        include_pdfs: !mode.static_omits_library_pdfs(),
        pdf_png_available: !is_static && pdftoppm_available(),
        static_prefix: prefix,
        threads,
        manuscripts,
        conventions,
        sources,
        spools,
        cited_spools,
        missing_spool_count,
    }
}

fn build_spools_snapshot_data(
    ws: &Workspace,
    eval: &WorkspaceEvaluation,
    card_href: &dyn Fn(&str, &str) -> String,
    etag_buf: &mut String,
) -> (Vec<SpoolMountSummary>, Vec<CitedSpoolItemSummary>, usize) {
    let mut citers_by_ref: BTreeMap<(String, String), Vec<CardRefItem>> = BTreeMap::new();
    for (th, td) in &ws.threads {
        for (cid, doc) in &td.claims {
            if doc.frontmatter.lifecycle != Lifecycle::Active {
                continue;
            }
            let st = eval.card(th, cid);
            let card_item = CardRefItem {
                key: format!("{th}/{cid}"),
                thread: th.clone(),
                card: cid.clone(),
                title: doc.frontmatter.title.clone(),
                href: card_href(th, cid),
                tone: st
                    .map(|s| match s.tone {
                        BadgeTone::Success => "ok",
                        BadgeTone::Primary => "primary",
                        BadgeTone::Warning => "warn",
                        BadgeTone::Error => "err",
                        BadgeTone::Muted => "muted",
                    })
                    .unwrap_or("muted")
                    .to_string(),
                state_label: st.map(|s| s.label.clone()).unwrap_or_default(),
            };
            let mut seen = BTreeSet::new();
            for raw in doc
                .frontmatter
                .deps
                .iter()
                .chain(doc.frontmatter.sources.iter())
            {
                if let Some((m, id)) = crate::identifiers::parse_spool_ref(raw)
                    && seen.insert((m.to_string(), id.to_string()))
                {
                    citers_by_ref
                        .entry((m.to_string(), id.to_string()))
                        .or_default()
                        .push(card_item.clone());
                }
            }
        }
    }

    let mut spools = Vec::new();
    let mut missing_spool_count = 0usize;
    for (mount, m) in &ws.spools.config.spools {
        let hydrated = crate::spool::find_hydrated_spool_blob(&m.file_sha256).is_some();
        if !hydrated {
            missing_spool_count += 1;
        }
        let pins = ws.spools.pins.get(mount);
        let cited_count = pins.map_or(0, |pf| pf.pins.len());
        let suspect_count = pins.map_or(0, |pf| pf.suspect.len());
        etag_buf.push_str(&format!(
            "SP:{mount}:{}:{}:{}:{}:{cited_count}:{suspect_count};",
            m.version,
            m.trust.label(),
            &m.file_sha256[..12.min(m.file_sha256.len())],
            if hydrated { 1 } else { 0 }
        ));
        spools.push(SpoolMountSummary {
            mount: mount.clone(),
            pack_name: m.pack_name.clone(),
            kind: m.kind.clone(),
            version: m.version.clone(),
            trust: m.trust.label().to_string(),
            file_sha256: m.file_sha256.clone(),
            hydrated,
            cited_count,
            suspect_count,
            scan_flags: m.scan_flags.clone(),
            has_remote_url: m.sources.iter().any(|s| !s.trim().is_empty()),
            note: m.origin_note.clone().unwrap_or_default(),
        });
    }

    let mut cited_spools = Vec::new();
    for (mount, pf) in &ws.spools.pins {
        for (id, pin) in &pf.pins {
            let used_by = citers_by_ref
                .remove(&(mount.clone(), id.clone()))
                .unwrap_or_default();
            cited_spools.push(CitedSpoolItemSummary {
                mount: mount.clone(),
                id: id.clone(),
                ref_str: format!("@{mount}/{id}"),
                kind: pin.kind.clone(),
                state: pin.state.clone(),
                title: pin.title.clone(),
                locator: pin.locator.clone(),
                suspect: pf.suspect.contains_key(id),
                used_by,
            });
        }
    }
    for ((mount, id), used_by) in citers_by_ref {
        cited_spools.push(CitedSpoolItemSummary {
            mount: mount.clone(),
            id: id.clone(),
            ref_str: format!("@{mount}/{id}"),
            kind: "unknown".into(),
            state: "unpinned".into(),
            title: format!("@{mount}/{id}"),
            locator: String::new(),
            suspect: ws.spools.get_suspect(&mount, &id).is_some(),
            used_by,
        });
    }
    (spools, cited_spools, missing_spool_count)
}

/// Build the per-source rich detail payload (pre-rendered KaTeX-safe Markdown HTML for excerpts,
/// tracked transcript HTML, unpacked `.tex` theorem environments, and closest `.tex` diffs).
pub fn build_source_detail(
    ws: &Workspace,
    active_thread: &ThreadData,
    sid: &str,
    mode: AccessMode,
    static_depth: usize,
) -> Option<SourceDetailPayload> {
    let src = ws.library.index.sources.get(sid)?;
    let is_static = mode.is_static_export();
    let rw = |html: String| -> String {
        if is_static && static_depth > 0 {
            rewrite_html_links(&html, static_depth)
        } else {
            html
        }
    };

    let (transcript_rel, transcript_html, transcript_pages) =
        match resolve_source_transcript_on_disk(ws, sid, src) {
            Some((rel, text)) => {
                let pages = parse_transcript_page_coverage(&text);
                let rendered = rw(render_markdown_in_workspace(&text, ws, &active_thread.slug));
                (Some(rel), Some(rendered), pages)
            }
            None => (None, None, Vec::new()),
        };

    let raw_envs = if src.provenance == SourceProvenance::OpenedTex && src.tex_dir.is_some() {
        list_source_tex_envs_for_source(&ws.root, sid, src).unwrap_or_default()
    } else {
        Vec::new()
    };
    let indexed_envs = IndexedTexEnvs::new(raw_envs);
    let include_tex_body = !is_static && !mode.is_read_only();
    let tex_envs: Vec<TexEnvSummary> = indexed_envs
        .entries()
        .iter()
        .map(|e| TexEnvSummary {
            index: e.index,
            env_name: e.env_name.clone(),
            is_trusted: e.is_trusted,
            label: e.label.clone(),
            preview: e.preview.clone(),
            body: if include_tex_body {
                if e.is_trusted {
                    clean_tex_env_inner(&e.inner)
                } else {
                    e.full_block.clone()
                }
            } else {
                String::new()
            },
        })
        .collect();

    let pdf_page_count = if !is_static {
        resolve_local_pdf_blob(&ws.root, sid, src)
            .ok()
            .and_then(|p| cached_pdf_page_count(&p))
    } else {
        None
    };

    let meta = parse_source_meta(sid, src);
    let mut cited_convs: BTreeSet<String> = BTreeSet::new();
    let mut excerpts = BTreeMap::new();
    let mut tex_diffs = BTreeMap::new();
    if let Some(ex_map) = ws.library.excerpts.get(sid) {
        for (ex_slug, doc) in ex_map {
            for ck in &doc.frontmatter.conventions {
                cited_convs.insert(ck.clone());
            }
            let verbatim_html = rw(crate::web::views::ui::render_excerpt_display_html(
                &doc.verbatim_body,
                ws,
                &active_thread.slug,
            ));
            let suspect_reason = if doc.frontmatter.suspect {
                extract_latest_suspect_reason(&doc.notes_section)
            } else {
                None
            };
            let display_notes =
                strip_suspect_bullet_from_notes(&doc.notes_section, suspect_reason.as_deref());
            let notes_html = if display_notes.is_empty() {
                String::new()
            } else {
                rw(render_markdown_in_workspace(
                    &display_notes,
                    ws,
                    &active_thread.slug,
                ))
            };
            let body_hash = excerpt_verify_hash(doc);
            let raw_sha256 = crate::merkle::sha256_bytes(doc.raw_text.as_bytes());
            excerpts.insert(
                ex_slug.clone(),
                ExcerptDetailItem {
                    verbatim_html,
                    notes_html,
                    raw_sha256,
                    body_hash,
                },
            );
            if !indexed_envs.is_empty()
                && let Some((env, exact)) = indexed_envs.closest_diff(&doc.verbatim_body)
            {
                let diff_target =
                    if env.is_trusted && !doc.verbatim_body.trim_start().starts_with("\\begin{") {
                        clean_tex_env_inner(&env.inner)
                    } else {
                        env.full_block.clone()
                    };
                let formatting_only =
                    !exact && is_formatting_only_tex_diff(&doc.verbatim_body, &diff_target);
                let lines = if exact {
                    Vec::new()
                } else {
                    compute_tex_diff_lines(&doc.verbatim_body, &diff_target)
                };
                tex_diffs.insert(
                    ex_slug.clone(),
                    ExcerptTexDiff {
                        env_index: env.index,
                        env_name: env.env_name,
                        is_trusted: env.is_trusted,
                        label: env.label,
                        exact,
                        formatting_only,
                        tex_block: env.full_block,
                        lines,
                    },
                );
            }
        }
    }

    let notation_maps =
        build_source_notation_maps(ws, active_thread, sid, &meta, &cited_convs, &rw);
    let has_linked_convs = !cited_convs.is_empty();
    let conventions_by_paper_href = if is_static && static_depth > 0 {
        let pref = "../".repeat(static_depth);
        if has_linked_convs {
            format!(
                "{pref}t/{}/ledger/index.html?source={}",
                active_thread.slug,
                crate::web::types::percent_encode_query(sid)
            )
        } else {
            format!("{pref}t/{}/ledger/index.html", active_thread.slug)
        }
    } else if has_linked_convs {
        urls::thread_ledger_for_source_url(&active_thread.slug, sid)
    } else {
        urls::thread_ledger_url(&active_thread.slug, None)
    };

    Some(SourceDetailPayload {
        source_id: sid.to_string(),
        pdf_page_count,
        excerpts,
        transcript_rel,
        transcript_html,
        transcript_pages,
        tex_envs,
        tex_diffs,
        notation_maps,
        conventions_by_paper_href,
    })
}

fn build_source_notation_maps(
    ws: &Workspace,
    active_thread: &ThreadData,
    sid: &str,
    meta: &ParsedSourceMeta,
    cited_convs: &BTreeSet<String>,
    rw: &dyn Fn(String) -> String,
) -> Vec<SourceNotationMapItem> {
    let thread_slug = active_thread.slug.as_str();
    let mut merged: BTreeMap<&str, &crate::model::Convention> = BTreeMap::new();
    for (k, cv) in &ws.conventions.symbols {
        merged.insert(k.as_str(), cv);
    }
    for (k, cv) in &active_thread.conventions.symbols {
        merged.insert(k.as_str(), cv);
    }
    let mut notation_maps = Vec::new();
    for (key, cv) in merged {
        let sn = cv
            .source_notation
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let matched = sn.and_then(|raw| {
            parse_rosetta_for_source(
                &cv.symbol,
                raw,
                sid,
                &meta.cite_key,
                &meta.authors,
                &meta.year,
            )
        });
        let is_cited = cited_convs.contains(key);
        let Some(m) = matched else {
            if is_cited {
                let symbol_html =
                    crate::web::views::ledger_sym::render_convention_symbol_html(&cv.symbol);
                notation_maps.push(SourceNotationMapItem {
                    key: key.to_string(),
                    symbol: cv.symbol.clone(),
                    symbol_html: symbol_html.clone(),
                    expr: cv.symbol.clone(),
                    expr_html: symbol_html,
                    where_label: String::new(),
                    full_note: sn.unwrap_or_default().to_string(),
                    diverges: false,
                    applies_specifically: true,
                });
            }
            continue;
        };
        if !m.applies_specifically && !is_cited {
            continue;
        }
        let symbol_html = crate::web::views::ledger_sym::render_convention_symbol_html(&cv.symbol);
        let expr_html = rw(render_markdown_in_workspace(&m.expr, ws, thread_slug));
        notation_maps.push(SourceNotationMapItem {
            key: key.to_string(),
            symbol: cv.symbol.clone(),
            symbol_html,
            expr: m.expr,
            expr_html,
            where_label: m.where_label,
            full_note: sn.unwrap_or_default().to_string(),
            diverges: m.diverges,
            applies_specifically: m.applies_specifically,
        });
    }
    notation_maps
}
