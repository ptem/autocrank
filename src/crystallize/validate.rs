use super::{CrystallizeOpts, CrystallizeRowPreview, RowSimCtx};
use crate::merkle::{CardKey, compute_card_statement_hash};
use crate::model::{CardKind, ClaimDoc, ClaimFrontmatter, default_runners};
use crate::referee::MAX_INLINED_CHECK_BYTES;
use crate::workspace::{
    CardLinkField, FenceState, Workspace, demote_h2_outside_fences, is_h2_heading, is_valid_slug,
    match_h2_keyword, parse_claim_file, read_evidence_strict, sanitize_flat_note_name,
    serialize_toml_frontmatter, split_body_sections_for_kind,
};
use anyhow::{Context, Result, bail};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

pub(super) fn effective_runners(ws: &Workspace) -> BTreeMap<String, Vec<String>> {
    let mut map = default_runners();
    for (k, v) in &ws.config.runners {
        map.insert(k.to_ascii_lowercase(), v.clone());
    }
    map
}

pub(super) fn verify_triage_ref(td_dir: &Path, triage_ref: Option<&str>) -> bool {
    let Some(raw) = triage_ref.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let clean = raw.strip_prefix("notes/").unwrap_or(raw);
    let Ok(safe) = sanitize_flat_note_name(clean) else {
        return false;
    };
    crate::fsutil::safe_join_strict_child_anchored(td_dir, "notes", &safe)
        .map(|p| fs::symlink_metadata(&p).is_ok_and(|m| !m.file_type().is_symlink() && m.is_file()))
        .unwrap_or(false)
}

pub(super) fn resolve_script_source(td_dir: &Path, source_script: &str) -> Result<PathBuf> {
    let trimmed = source_script.trim();
    let rel = trimmed.strip_prefix("notes/scripts/").unwrap_or(trimmed);
    if rel.is_empty() || rel.contains("..") || rel.starts_with('/') || rel.contains('\\') {
        bail!("source script `{source_script}` must reside under `notes/scripts/`");
    }
    let path = crate::fsutil::safe_join_strict_child_anchored(td_dir, "notes/scripts", rel)?;
    let raw_meta = fs::symlink_metadata(&path)
        .with_context(|| format!("source script `{source_script}` not found"))?;
    if raw_meta.file_type().is_symlink() || !raw_meta.is_file() {
        bail!("source script `{source_script}` must be a regular non-symlink file");
    }
    Ok(path)
}

pub(super) fn validate_source_script_for_graduation(
    td_dir: &Path,
    source_script: &str,
) -> Result<Vec<u8>> {
    let path = resolve_script_source(td_dir, source_script)?;
    let bytes = fs::read(&path)?;
    if bytes.len() > MAX_INLINED_CHECK_BYTES {
        bail!(
            "script `{source_script}` is {} bytes (exceeds {MAX_INLINED_CHECK_BYTES} B blind-referee inline limit)",
            bytes.len()
        );
    }
    let text = String::from_utf8_lossy(&bytes);
    if script_references_notes_dir(&text) {
        bail!(
            "script `{source_script}` imports or reads from `notes/` (not transitively Merkle-hashed); inline the helper first"
        );
    }
    Ok(bytes)
}

/// Detect Python/Sage/PARI imports or file reads reaching into `notes/` so graduated `checks/`
/// scripts stay self-contained and transitively covered by Merkle hashes.
pub fn script_references_notes_dir(src: &str) -> bool {
    for raw in src.lines() {
        let line = raw.trim();
        if line.starts_with('#') {
            continue;
        }
        let has_path_join_notes = (line.contains("\"notes\"") || line.contains("'notes'"))
            && (line.contains("scripts")
                || line.contains("figures")
                || line.contains("join(")
                || line.contains("/ \"notes\"")
                || line.contains("/ 'notes'"));
        if line.contains("notes/scripts")
            || line.contains("notes/figures")
            || line.contains("notes/")
            || line.contains("from notes ")
            || line.contains("from notes.")
            || line.contains("import notes")
            || has_path_join_notes
        {
            return true;
        }
    }
    false
}

pub(super) fn check_statement_lock_for_link(
    ctx: &RowSimCtx<'_>,
    slug: &str,
    existing: &ClaimDoc,
    field: CardLinkField,
    target: &str,
    blockers: &mut Vec<String>,
) {
    let ws_orig = ctx.ws_orig;
    let ws_clone = &*ctx.ws_clone;
    let thread = ctx.thread;
    let ev = match read_evidence_strict(&ws_orig.root, thread, slug) {
        Ok(opt) => opt,
        Err(e) => {
            blockers.push(format!(
                "corrupt evidence receipt for `{thread}/{slug}` (fail-closed lock check): {e}"
            ));
            return;
        }
    };
    let Some(ev) = ev else {
        return;
    };
    if ev.locked_statement_hash.is_none() && ev.locked_interface_hash.is_none() {
        return;
    }
    if let Some(ref locked_hash) = ev.locked_statement_hash {
        let cur_hash =
            compute_card_statement_hash(existing.frontmatter.kind, &existing.statement_section);
        if cur_hash != *locked_hash {
            blockers.push(format!("card `{slug}` already violates its statement lock"));
            return;
        }
    }
    if let Some(ref locked_ih) = ev.locked_interface_hash {
        let cur_ih = crate::merkle::compute_card_interface_hash(ws_orig, thread, slug);
        if cur_ih != *locked_ih {
            blockers.push(format!(
                "card `{slug}` already violates its semantic interface lock (bound convention or upstream definition changed)"
            ));
            return;
        }
    }
    if matches!(
        existing.frontmatter.kind,
        CardKind::Definition | CardKind::Example
    ) {
        blockers.push(format!(
            "card `{slug}` is statement-LOCKED; unlock (`autocrank lock-statement {thread} {slug} --unlock`) before modifying links"
        ));
        return;
    }
    if field == CardLinkField::Conventions {
        blockers.push(format!(
            "card `{slug}` is statement-LOCKED; cannot rewire `conventions` without `autocrank lock-statement {thread} {slug} --unlock` + `referee fidelity`"
        ));
        return;
    }
    if field == CardLinkField::Deps
        && let Some((dt, dc)) = resolve_dep_key(thread, target)
        && ws_clone
            .card(&dt, &dc)
            .is_some_and(|d| d.frontmatter.kind == CardKind::Definition)
    {
        blockers.push(format!(
            "card `{slug}` is statement-LOCKED; cannot wire Definition dependency `{target}` without unlocking first"
        ));
    }
}

pub(super) fn validate_rendered_card_invariants(
    ws: &Workspace,
    thread: &str,
    slug: &str,
    raw: &str,
    opts: &CrystallizeOpts,
    blockers: &mut Vec<String>,
) {
    let doc = match parse_claim_file(raw) {
        Ok(d) => d,
        Err(e) => {
            blockers.push(format!("rendered card failed parser validation: {e}"));
            return;
        }
    };
    if let Err(msg) = crate::fsutil::validate_no_control_bytes(raw, "card content") {
        blockers.push(msg);
    }
    if doc.frontmatter.title.contains('\n') || doc.frontmatter.title.contains('\r') {
        blockers.push("card title must be a single line".to_string());
    }
    // Verify zero non-Notes `## ` headings after `## Notes` (prevents silent leakage into Proof).
    if has_heading_after_notes(&doc.body) {
        blockers.push(
            "found a `## ` heading after `## Notes` (would leak into hashed `## Proof`)"
                .to_string(),
        );
    }
    // Blind-referee isolation: reject raw `DEAD:` or `notes/` tokens in hashed sections.
    let (stmt, proof, _) = split_body_sections_for_kind(&doc.body, doc.frontmatter.kind);
    for (label, text) in [
        ("title", doc.frontmatter.title.as_str()),
        ("statement", stmt.as_str()),
        ("proof", proof.as_str()),
    ] {
        if contains_forbidden_hashed_token(text) {
            blockers.push(format!(
                "hashed `{label}` contains raw `DEAD:` or `notes/` token (route to unhashed `## Notes`)"
            ));
        }
    }
    // Validate `deps` targets exist (including pinned non-corpus `@mount/id` spool deps) and never include `DeadEnd`.
    for dep in &doc.frontmatter.deps {
        if let Some((mount, item_id)) = crate::identifiers::parse_spool_ref(dep) {
            let Some(m) = ws.spools.get_mount(mount) else {
                blockers.push(format!(
                    "unknown spool mount `@{mount}` in dependency `{dep}`"
                ));
                continue;
            };
            if m.kind.eq_ignore_ascii_case("corpus") {
                blockers.push(format!(
                    "corpus spool `@{mount}` cannot appear in `deps` (cite `{dep}` in `sources` instead)"
                ));
                continue;
            }
            let Some(pin) = ws
                .spools
                .pins
                .get(mount)
                .and_then(|pf| pf.pins.get(item_id))
            else {
                blockers.push(format!(
                    "unpinned spool item `{dep}` in `deps` (pin it via `autocrank link` first)"
                ));
                continue;
            };
            if !crate::spool::SpoolItem::is_known_dep_kind(&pin.kind) {
                blockers.push(format!(
                    "spool item `{dep}` has kind `{}` and must be cited in `sources`, not `deps`",
                    pin.kind
                ));
            }
            continue;
        }
        match resolve_dep_key(thread, dep) {
            Some((dt, dc)) => match ws.card(&dt, &dc) {
                None => blockers.push(format!("unknown dependency `{dep}`")),
                Some(target_doc) if target_doc.frontmatter.kind == CardKind::DeadEnd => {
                    blockers.push(format!(
                        "`DeadEnd` card `{dep}` cannot appear in `deps` (use `## Notes` or `DeadEnd.targets`)"
                    ));
                }
                Some(_) => {}
            },
            None => blockers.push(format!("malformed dependency `{dep}`")),
        }
    }
    // Validate `DeadEnd.targets` entries reference existing, non-self cards.
    for tgt in &doc.frontmatter.targets {
        match resolve_dep_key(thread, tgt) {
            Some((tt, tc)) => {
                if tt == thread && tc == slug {
                    blockers.push(format!("`targets` cannot reference self (`{tgt}`)"));
                } else if ws.card(&tt, &tc).is_none() {
                    blockers.push(format!("unknown target card `{tgt}` in `targets`"));
                }
            }
            None => blockers.push(format!("malformed target `{tgt}` in `targets`")),
        }
    }
    // Validate `sources` excerpts: check `suspect` and indirect `audited_excerpt` cycles.
    validate_card_sources(ws, thread, slug, &doc, opts, blockers);
}

fn has_indirect_audited_excerpt_cycle(
    ws: &Workspace,
    thread: &str,
    slug: &str,
    doc: &ClaimDoc,
    mut seeds: Vec<(String, String)>,
) -> Option<String> {
    let audited = doc.frontmatter.audited_excerpt.as_ref()?;
    let (asid, Some(aeslug)) = crate::library::parse_source_ref(audited) else {
        return None;
    };
    collect_upstream_excerpt_seeds(ws, thread, slug, &doc.frontmatter.deps, &mut seeds);
    let visited = ws.library.walk_excerpt_bfs(seeds, None);
    visited
        .iter()
        .any(|v| v.source_id == asid && v.excerpt_slug == aeslug)
        .then(|| audited.clone())
}

pub(super) fn validate_card_sources(
    ws: &Workspace,
    thread: &str,
    slug: &str,
    doc: &ClaimDoc,
    opts: &CrystallizeOpts,
    blockers: &mut Vec<String>,
) {
    let mut seeds = Vec::new();
    for raw_src in &doc.frontmatter.sources {
        let (sid, Some(eslug)) = crate::library::parse_source_ref(raw_src) else {
            continue;
        };
        seeds.push((sid.to_string(), eslug.to_string()));
        if let Some(ex) = ws.library.excerpts.get(sid).and_then(|m| m.get(eslug))
            && ex.frontmatter.suspect
            && !opts.allow_human_suspect_override
        {
            blockers.push(format!(
                "cited excerpt `{raw_src}` is flagged `suspect` (requires human override in web modal)"
            ));
        }
    }
    if let Some(audited) = has_indirect_audited_excerpt_cycle(ws, thread, slug, doc, seeds) {
        blockers.push(format!(
            "indirect circular `audited_excerpt` cycle involving `{audited}`"
        ));
    }
}

pub(super) fn collect_workspace_audited_excerpt_cycles(
    ws: &Workspace,
) -> BTreeSet<(String, String, String)> {
    let mut out = BTreeSet::new();
    for (thread, td) in &ws.threads {
        for (slug, doc) in &td.claims {
            if doc.frontmatter.audited_excerpt.is_none() {
                continue;
            }
            let mut seeds = Vec::new();
            push_card_excerpt_seeds(&doc.frontmatter.sources, &mut seeds);
            if let Some(audited) = has_indirect_audited_excerpt_cycle(ws, thread, slug, doc, seeds)
            {
                out.insert((thread.clone(), slug.clone(), audited));
            }
        }
    }
    out
}

fn push_card_excerpt_seeds(sources: &[String], seeds: &mut Vec<(String, String)>) {
    for raw_src in sources {
        if let (sid, Some(eslug)) = crate::library::parse_source_ref(raw_src) {
            seeds.push((sid.to_string(), eslug.to_string()));
        }
    }
}

fn collect_upstream_excerpt_seeds(
    ws: &Workspace,
    thread: &str,
    self_slug: &str,
    direct_deps: &[String],
    seeds: &mut Vec<(String, String)>,
) {
    let mut seen: BTreeSet<CardKey> = BTreeSet::new();
    seen.insert(CardKey::new(thread, self_slug));
    let mut queue: std::collections::VecDeque<CardKey> = std::collections::VecDeque::new();
    for d in direct_deps {
        if let Some((dt, dc)) = resolve_dep_key(thread, d) {
            let k = CardKey::new(&dt, &dc);
            if seen.insert(k.clone()) {
                queue.push_back(k);
            }
        }
    }
    while let Some(k) = queue.pop_front() {
        let Some(cd) = ws.card(&k.thread, &k.card) else {
            continue;
        };
        push_card_excerpt_seeds(&cd.frontmatter.sources, seeds);
        for dep in &cd.frontmatter.deps {
            if let Some((dt, dc)) = resolve_dep_key(&k.thread, dep) {
                let dk = CardKey::new(&dt, &dc);
                if seen.insert(dk.clone()) {
                    queue.push_back(dk);
                }
            }
        }
    }
}

fn resolve_dep_key(default_thread: &str, raw: &str) -> Option<(String, String)> {
    let t = raw.trim();
    if t.is_empty() {
        return None;
    }
    if let Some((th, card)) = t.split_once('/') {
        if is_valid_slug(th) && is_valid_slug(card) {
            Some((th.to_string(), card.to_string()))
        } else {
            None
        }
    } else if is_valid_slug(t) {
        Some((default_thread.to_string(), t.to_string()))
    } else {
        None
    }
}

fn has_heading_after_notes(body: &str) -> bool {
    let mut fence = FenceState::default();
    let mut saw_notes = false;
    for line in body.lines() {
        if fence.step(line) {
            continue;
        }
        if !saw_notes && match_h2_keyword(line, &["notes"]).is_some() {
            saw_notes = true;
        } else if saw_notes && is_h2_heading(line) {
            return true;
        }
    }
    false
}

pub(super) fn contains_forbidden_hashed_token(text: &str) -> bool {
    text.contains("DEAD:") || text.contains("notes/")
}

pub(super) fn render_new_card_markdown(
    fm: &ClaimFrontmatter,
    statement: &str,
    proof: &str,
    extra_notes: &str,
    trail_name: &str,
) -> Result<String> {
    let primary_heading = match fm.kind {
        CardKind::Claim => "Statement",
        CardKind::Definition => "Definition",
        CardKind::Example => "Example",
        CardKind::DeadEnd => "Approach",
    };
    let stmt_clean = demote_h2_outside_fences(statement.trim());
    let proof_clean = demote_h2_outside_fences(proof.trim());
    let notes_clean = demote_h2_outside_fences(extra_notes.trim());
    let safe_trail = sanitize_flat_note_name(trail_name)?;

    let mut body = format!("\n## {primary_heading}\n\n{stmt_clean}\n");
    match fm.kind {
        CardKind::Claim => {
            body.push_str("\n## Proof\n\n");
            if proof_clean.is_empty() {
                body.push_str("TODO: develop proof.\n");
            } else {
                body.push_str(&proof_clean);
                body.push('\n');
            }
        }
        CardKind::DeadEnd => {
            body.push_str("\n## Obstruction\n\n");
            if !proof_clean.is_empty() {
                body.push_str(&proof_clean);
                body.push('\n');
            }
        }
        CardKind::Definition | CardKind::Example => {}
    }

    body.push_str(&format!(
        "\n## Notes\n\nPromoted from `notes/{safe_trail}`.\n"
    ));
    if !notes_clean.is_empty() {
        body.push('\n');
        body.push_str(&notes_clean);
        body.push('\n');
    }
    serialize_toml_frontmatter(fm, &body)
}

pub(super) fn replace_or_insert_proof_section(
    body: &str,
    heading: &str,
    new_proof: &str,
) -> String {
    let clean = demote_h2_outside_fences(new_proof.trim());
    let mut fence = FenceState::default();
    let mut lines_out: Vec<String> = Vec::new();
    let mut in_proof = false;
    let mut replaced = false;
    let mut inserted_before_notes = false;

    for raw_line in body.split_inclusive('\n') {
        let no_nl = raw_line.strip_suffix('\n').unwrap_or(raw_line);
        let fenced = fence.step(no_nl);
        if !fenced {
            if !replaced && match_h2_keyword(no_nl, &["proof", "obstruction"]).is_some() {
                in_proof = true;
                replaced = true;
                if !inserted_before_notes {
                    lines_out.push(format!("## {heading}\n\n{clean}\n\n"));
                }
                continue;
            }
            if in_proof && match_h2_keyword(no_nl, &["notes"]).is_some() {
                in_proof = false;
            }
            if !replaced && !inserted_before_notes && match_h2_keyword(no_nl, &["notes"]).is_some()
            {
                inserted_before_notes = true;
                lines_out.push(format!("## {heading}\n\n{clean}\n\n"));
            }
        }
        if !in_proof {
            lines_out.push(raw_line.to_string());
        }
    }
    let mut out = lines_out.concat();
    if !replaced && !inserted_before_notes {
        if !out.ends_with('\n') {
            out.push('\n');
        }
        out.push_str(&format!("\n## {heading}\n\n{clean}\n"));
    }
    out
}

pub(super) fn populate_downstream_staleness(
    ws: &Workspace,
    eval_before: &crate::merkle::WorkspaceEvaluation,
    eval_after: &crate::merkle::WorkspaceEvaluation,
    thread: &str,
    rows: &mut [CrystallizeRowPreview],
) {
    let mut newly_stale = Vec::new();
    for (ts, tev_after) in &eval_after.threads {
        for (cid, ev_after) in &tev_after.states {
            let changed = eval_before
                .threads
                .get(ts)
                .and_then(|t| t.states.get(cid))
                .is_some_and(|b| b.merkle_hash != ev_after.merkle_hash);
            if changed && ws.card(ts, cid).is_some() {
                let label = if ts == thread {
                    cid.clone()
                } else {
                    format!("{ts}/{cid}")
                };
                newly_stale.push(label);
            }
        }
    }
    for row in rows {
        if matches!(
            row.action.as_str(),
            "create_new" | "link_existing" | "update_proof"
        ) {
            row.stale_downstream = newly_stale.clone();
        }
    }
}

pub(super) fn format_new_file_diff(rel_path: &str, content: &str) -> String {
    let mut out = format!("--- /dev/null\n+++ {rel_path}\n");
    for line in content.lines() {
        out.push('+');
        out.push_str(line);
        out.push('\n');
    }
    out
}

pub(super) fn format_update_diff(rel_path: &str, old: &str, new: &str) -> String {
    let mut out = format!("--- a/{rel_path}\n+++ b/{rel_path}\n");
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();
    for op in crate::diff::lcs_line_diff(&old_lines, &new_lines, 80_000) {
        match op {
            crate::diff::DiffOp::Eq(_, _, _) => {}
            crate::diff::DiffOp::Del(line, _) => {
                out.push('-');
                out.push_str(line);
                out.push('\n');
            }
            crate::diff::DiffOp::Add(line, _) => {
                out.push('+');
                out.push_str(line);
                out.push('\n');
            }
        }
    }
    out
}
