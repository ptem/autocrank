use super::{
    FenceState, atomic_write_bytes, canonical_primary_heading, is_h2_heading, is_valid_slug,
    match_h2_keyword, normalize_card_ref_for_field, read_evidence_strict,
    serialize_toml_frontmatter, split_body_sections_for_kind, split_frontmatter,
    validate_no_control_bytes,
};
use crate::fsutil::{canonicalize_text, sha256_bytes};
use crate::identifiers::parse_card_ref;
use crate::model::compute_card_statement_hash;
use crate::model::{CardKind, ClaimFrontmatter, ThreadConfig, ThreadStatus};
use serde::Deserialize;
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Default, Deserialize)]
pub struct SectionsEdit {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub statement: Option<String>,
    #[serde(default)]
    pub proof: Option<String>,
    #[serde(default)]
    pub notes: Option<String>,
    #[serde(default)]
    pub revisit_when: Option<String>,
    #[serde(default)]
    pub deps: Option<Vec<String>>,
    #[serde(default)]
    pub targets: Option<Vec<String>>,
    #[serde(default)]
    pub sources: Option<Vec<String>>,
    #[serde(default)]
    pub conventions: Option<Vec<String>>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum CardEditPayload {
    Sections(SectionsEdit),
    NoteOnly {
        #[serde(default)]
        notes: Option<String>,
    },
    Raw {
        raw_text: String,
    },
}

#[derive(Debug, Clone, Deserialize)]
pub struct StructuredCardEdit {
    pub expected_sha256: String,
    #[serde(flatten)]
    pub payload: CardEditPayload,
}

#[derive(Debug, Clone)]
pub struct CardEditOutcome {
    pub raw_sha256: String,
    pub hash_changed: bool,
    pub statement_changed: bool,
}

#[derive(Debug, Clone)]
pub enum CardEditError {
    Conflict { disk_raw: String },
    StatementLocked(String),
    BadInput(String),
    NotFound(String),
    Io(String),
}

impl CardEditError {
    pub(crate) fn into_anyhow(self) -> anyhow::Error {
        match self {
            CardEditError::Conflict { .. } => anyhow::anyhow!("concurrent card edit conflict"),
            CardEditError::StatementLocked(m)
            | CardEditError::BadInput(m)
            | CardEditError::NotFound(m)
            | CardEditError::Io(m) => anyhow::anyhow!("{m}"),
        }
    }
}

fn check_no_control_bytes(s: &str, field: &str) -> Result<(), CardEditError> {
    validate_no_control_bytes(s, field).map_err(CardEditError::BadInput)
}

fn validate_fences_closed(s: &str, field: &str) -> Result<(), CardEditError> {
    let mut fence = FenceState::default();
    for line in s.lines() {
        fence.step(line);
    }
    if fence.is_open() {
        return Err(CardEditError::BadInput(format!(
            "{field} contains an unclosed fenced code block"
        )));
    }
    Ok(())
}

fn canonical_secondary_heading(kind: CardKind) -> &'static str {
    match kind {
        CardKind::DeadEnd => "Obstruction",
        CardKind::Claim | CardKind::Definition | CardKind::Example => "Proof",
    }
}

fn build_and_verify_card_body(
    kind: CardKind,
    stmt_raw: &str,
    proof_raw: &str,
    notes_raw: &str,
) -> Result<String, CardEditError> {
    let stmt = stmt_raw.replace("\r\n", "\n").trim().to_string();
    let proof = proof_raw.replace("\r\n", "\n").trim().to_string();
    let notes = notes_raw.replace("\r\n", "\n").trim().to_string();
    check_no_control_bytes(&stmt, canonical_primary_heading(kind))?;
    check_no_control_bytes(&proof, canonical_secondary_heading(kind))?;
    check_no_control_bytes(&notes, "Notes")?;
    validate_fences_closed(&stmt, canonical_primary_heading(kind))?;
    validate_fences_closed(&proof, canonical_secondary_heading(kind))?;
    validate_fences_closed(&notes, "Notes")?;

    let mut body = format!("\n## {}\n", canonical_primary_heading(kind));
    if !stmt.is_empty() {
        body.push('\n');
        body.push_str(&stmt);
        body.push('\n');
    }

    let emit_secondary = matches!(kind, CardKind::Claim | CardKind::DeadEnd) || !proof.is_empty();
    if emit_secondary {
        body.push_str(&format!("\n## {}\n", canonical_secondary_heading(kind)));
        if !proof.is_empty() {
            body.push('\n');
            body.push_str(&proof);
            body.push('\n');
        }
    }

    if !notes.is_empty() {
        body.push_str("\n## Notes\n\n");
        body.push_str(&notes);
        body.push('\n');
    }

    let (rt_stmt, rt_proof, rt_notes) = split_body_sections_for_kind(&body, kind);
    if rt_stmt != stmt || rt_proof != proof || rt_notes != notes {
        return Err(CardEditError::BadInput(
            "Invalid `## ` heading across section boundaries: use `### ` for subheadings inside Statement, Proof, or Notes."
                .into(),
        ));
    }
    Ok(body)
}

fn find_notes_block_range(body: &str) -> Option<(usize, usize)> {
    let mut fence = FenceState::default();
    let mut offset = 0usize;
    let mut start: Option<usize> = None;
    for chunk in body.split_inclusive('\n') {
        let line = chunk.trim_end_matches(&['\r', '\n'][..]);
        if !fence.step(line) {
            if start.is_none() {
                if match_h2_keyword(line, &["notes"]).is_some() {
                    start = Some(offset);
                }
            } else if is_h2_heading(line) && match_h2_keyword(line, &["notes"]).is_none() {
                return Some((start.unwrap_or(0), offset));
            }
        }
        offset += chunk.len();
    }
    start.map(|s| (s, body.len()))
}

fn splice_notes_only(
    raw_existing: &str,
    kind: CardKind,
    old_stmt: &str,
    old_proof: &str,
    new_notes_raw: &str,
) -> Result<String, CardEditError> {
    let notes = new_notes_raw.replace("\r\n", "\n").trim().to_string();
    check_no_control_bytes(&notes, "Notes")?;
    validate_fences_closed(&notes, "Notes")?;

    let stripped_bom = raw_existing
        .strip_prefix('\u{feff}')
        .unwrap_or(raw_existing);
    let norm = stripped_bom.replace("\r\n", "\n");
    let Some((_, body_str, _)) = crate::model::strip_frontmatter_block(&norm)
        .map_err(|d| CardEditError::BadInput(format!("unterminated frontmatter `{d}`")))?
    else {
        return Err(CardEditError::BadInput("missing TOML frontmatter".into()));
    };

    let prefix = &norm[..norm.len() - body_str.len()];
    let new_body = if let Some((ns, ne)) = find_notes_block_range(body_str) {
        let before = body_str[..ns].trim_end_matches('\n');
        let after = body_str[ne..].trim_start_matches('\n');
        let mut out = String::new();
        out.push_str(before);
        if !notes.is_empty() {
            if !out.is_empty() {
                out.push_str("\n\n");
            } else {
                out.push('\n');
            }
            out.push_str("## Notes\n\n");
            out.push_str(&notes);
            out.push('\n');
        } else if !out.is_empty() {
            out.push('\n');
        }
        if !after.is_empty() {
            if !out.is_empty() {
                out.push('\n');
            }
            out.push_str(after);
            if !out.ends_with('\n') {
                out.push('\n');
            }
        }
        out
    } else if notes.is_empty() {
        body_str.to_string()
    } else {
        let trimmed = body_str.trim_end_matches('\n');
        format!("{trimmed}\n\n## Notes\n\n{notes}\n")
    };

    let updated = format!("{prefix}{new_body}");
    let (_, rt_body) = split_frontmatter(&updated)
        .map_err(|e| CardEditError::BadInput(format!("invalid card after note update: {e}")))?;
    let (rt_stmt, rt_proof, rt_notes) = split_body_sections_for_kind(&rt_body, kind);
    if rt_stmt != old_stmt || rt_proof != old_proof || rt_notes != notes {
        return Err(CardEditError::BadInput(
            "Invalid `## ` heading inside Notes: use `### ` for subheadings so hashed sections stay unchanged."
                .into(),
        ));
    }
    Ok(updated)
}

fn normalize_card_refs(
    thread: &str,
    claim: &str,
    field: &str,
    vals: &[String],
) -> Result<Vec<String>, CardEditError> {
    let mut out: Vec<String> = Vec::new();
    for raw in vals {
        let val = raw.trim();
        if val.is_empty() {
            continue;
        }
        let norm = normalize_card_ref_for_field(thread, claim, field, val)
            .map_err(CardEditError::BadInput)?;
        let target_ref = parse_card_ref(thread, &norm);
        if !out.iter().any(|x| parse_card_ref(thread, x) == target_ref) {
            out.push(norm);
        }
    }
    Ok(out)
}

fn normalize_sources(
    audited_excerpt: Option<&str>,
    vals: &[String],
) -> Result<Vec<String>, CardEditError> {
    let mut out: Vec<String> = Vec::new();
    for raw in vals {
        let val = raw.trim();
        if val.is_empty() {
            continue;
        }
        check_no_control_bytes(val, "Source reference")?;
        if let Some(ae) = audited_excerpt
            && crate::library::parse_source_ref(ae) == crate::library::parse_source_ref(val)
        {
            return Err(CardEditError::BadInput(format!(
                "cannot link `{val}` in `sources`: this card already audits it via `audited_excerpt`"
            )));
        }
        let target_ref = crate::library::parse_source_ref(val);
        if !out
            .iter()
            .any(|x| crate::library::parse_source_ref(x) == target_ref)
        {
            out.push(val.to_string());
        }
    }
    Ok(out)
}

fn normalize_conventions(vals: &[String]) -> Result<Vec<String>, CardEditError> {
    let mut out: Vec<String> = Vec::new();
    for raw in vals {
        let val = raw.trim();
        if val.is_empty() {
            continue;
        }
        check_no_control_bytes(val, "Convention reference")?;
        if !out.iter().any(|x| x == val) {
            out.push(val.to_string());
        }
    }
    Ok(out)
}

fn normalized_dep_keys(thread: &str, deps: &[String]) -> BTreeSet<(String, String)> {
    deps.iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(|s| {
            if let Some((mount, id)) = crate::identifiers::parse_spool_ref(s) {
                (format!("@{mount}"), id.to_string())
            } else {
                let (dt, dc) = parse_card_ref(thread, s);
                (dt.to_string(), dc.to_string())
            }
        })
        .collect()
}

fn normalized_source_key(raw: &str) -> (String, Option<String>) {
    let (sid, ex) = crate::library::parse_source_ref(raw.trim());
    (sid.to_string(), ex.map(str::to_string))
}

fn normalized_source_keys(sources: &[String]) -> BTreeSet<(String, Option<String>)> {
    sources
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(normalized_source_key)
        .collect()
}

fn normalized_opt_source_key(raw: Option<&str>) -> Option<(String, Option<String>)> {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(normalized_source_key)
}

fn normalized_conv_keys(convs: &[String]) -> BTreeSet<String> {
    convs
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

fn card_kind_on_disk(root: &Path, thread: &str, card: &str) -> Option<CardKind> {
    let path = root
        .join("threads")
        .join(thread)
        .join("cards")
        .join(format!("{card}.md"));
    let raw = fs::read_to_string(path).ok()?;
    let (fm, _) = split_frontmatter(&raw).ok()?;
    Some(fm.kind)
}

pub(crate) fn check_thread_not_settled(root: &Path, thread: &str) -> Result<(), CardEditError> {
    let tc_path = root.join("threads").join(thread).join("thread.toml");
    if !tc_path.is_file() {
        return Ok(());
    }
    let raw = fs::read_to_string(&tc_path).map_err(|e| CardEditError::Io(e.to_string()))?;
    let cfg: ThreadConfig = toml::from_str(&raw)
        .map_err(|e| CardEditError::BadInput(format!("invalid thread.toml for `{thread}`: {e}")))?;
    if cfg.status == ThreadStatus::Settled {
        return Err(CardEditError::BadInput(format!(
            "thread `{thread}` is settled; reopen it via `autocrank thread reopen {thread}` before editing cards"
        )));
    }
    Ok(())
}

/// Shared frontmatter lock check for both UI/CLI edits and `PreToolUse` hooks: blocks edits to
/// `conventions`, `Definition` `deps`, and `Definition`/`Example` links on statement-locked cards.
pub fn check_locked_frontmatter_edit(
    root: &Path,
    thread: &str,
    old_fm: &ClaimFrontmatter,
    new_fm: &ClaimFrontmatter,
) -> Result<(), String> {
    if normalized_conv_keys(&old_fm.conventions) != normalized_conv_keys(&new_fm.conventions) {
        return Err("Statement is locked. Unlock statement before editing `conventions`.".into());
    }
    let old_deps = normalized_dep_keys(thread, &old_fm.deps);
    let new_deps = normalized_dep_keys(thread, &new_fm.deps);
    if matches!(old_fm.kind, CardKind::Definition | CardKind::Example) {
        let links_changed = old_deps != new_deps
            || normalized_source_keys(&old_fm.sources) != normalized_source_keys(&new_fm.sources)
            || normalized_opt_source_key(old_fm.audited_excerpt.as_deref())
                != normalized_opt_source_key(new_fm.audited_excerpt.as_deref());
        if links_changed {
            return Err(
                "Statement is locked. Unlock statement before modifying links on a Definition or Example card."
                    .into(),
            );
        }
    }
    let mut spools_state: Option<crate::model::SpoolWorkspaceState> = None;
    for (dt, dc) in old_deps.symmetric_difference(&new_deps) {
        if let Some(mount) = dt.strip_prefix('@') {
            let st =
                spools_state.get_or_insert_with(|| crate::spool::load_spools_workspace_state(root));
            let blocks = st.corrupt_pins.contains(mount)
                || st
                    .get_pin(mount, dc)
                    .is_none_or(crate::model::SpoolPinEntry::is_definition);
            if blocks {
                return Err(format!(
                    "Statement is locked. Unlock statement before modifying spool Definition dependency `@{mount}/{dc}`."
                ));
            }
            continue;
        }
        if card_kind_on_disk(root, dt, dc) == Some(CardKind::Definition) {
            return Err(format!(
                "Statement is locked. Unlock statement before modifying Definition dependency `{dt}/{dc}`."
            ));
        }
    }
    Ok(())
}

pub(super) fn validate_spool_deps_allowed(
    root: &Path,
    deps: &[String],
) -> Result<(), CardEditError> {
    let mut spools: Option<crate::model::SpoolWorkspaceState> = None;
    for raw in deps {
        let Some((mount, item_id)) = crate::identifiers::parse_spool_ref(raw) else {
            continue;
        };
        let st = spools.get_or_insert_with(|| crate::spool::load_spools_workspace_state(root));
        if let Some(m) = st.get_mount(mount)
            && m.kind.eq_ignore_ascii_case("corpus")
        {
            return Err(CardEditError::BadInput(format!(
                "spool `@{mount}` has kind = `corpus` and belongs in `sources`, not `deps`"
            )));
        }
        if let Some(pin) = st.get_pin(mount, item_id)
            && !crate::spool::SpoolItem::is_known_dep_kind(&pin.kind)
        {
            return Err(CardEditError::BadInput(format!(
                "spool item `@{mount}/{item_id}` has kind `{}` and belongs in `sources`, not `deps`",
                pin.kind
            )));
        }
    }
    Ok(())
}

pub(super) fn check_statement_lock(
    root: &Path,
    thread: &str,
    claim: &str,
    old_fm: &ClaimFrontmatter,
    old_stmt: &str,
    new_fm: &ClaimFrontmatter,
    new_stmt: &str,
) -> Result<(), CardEditError> {
    let ev =
        read_evidence_strict(root, thread, claim).map_err(|e| CardEditError::Io(e.to_string()))?;
    let Some(ev) = ev else {
        return Ok(());
    };
    if ev.locked_statement_hash.is_none() && ev.locked_interface_hash.is_none() {
        return Ok(());
    }
    if let Some(ref locked_sh) = ev.locked_statement_hash {
        let old_sh = compute_card_statement_hash(old_fm.kind, old_stmt);
        let new_sh = compute_card_statement_hash(new_fm.kind, new_stmt);
        if new_sh != *locked_sh && new_sh != old_sh {
            return Err(CardEditError::StatementLocked(
                "Statement is locked. Unlock statement before editing the statement or card kind."
                    .into(),
            ));
        }
    }
    check_locked_frontmatter_edit(root, thread, old_fm, new_fm)
        .map_err(CardEditError::StatementLocked)
}

fn hashed_content_changed(
    thread: &str,
    old_fm: &ClaimFrontmatter,
    old_stmt: &str,
    old_proof: &str,
    new_fm: &ClaimFrontmatter,
    new_stmt: &str,
    new_proof: &str,
) -> bool {
    old_fm.kind != new_fm.kind
        || canonicalize_text(old_stmt) != canonicalize_text(new_stmt)
        || canonicalize_text(old_proof) != canonicalize_text(new_proof)
        || old_fm.proof_file != new_fm.proof_file
        || normalized_dep_keys(thread, &old_fm.deps) != normalized_dep_keys(thread, &new_fm.deps)
        || normalized_source_keys(&old_fm.sources) != normalized_source_keys(&new_fm.sources)
        || normalized_opt_source_key(old_fm.audited_excerpt.as_deref())
            != normalized_opt_source_key(new_fm.audited_excerpt.as_deref())
        || normalized_conv_keys(&old_fm.conventions) != normalized_conv_keys(&new_fm.conventions)
}

fn validate_raw_card(thread: &str, claim: &str, raw: &str) -> Result<(), CardEditError> {
    check_no_control_bytes(raw, "Card content")?;
    let (raw_fm, raw_body) = split_frontmatter(raw)
        .map_err(|e| CardEditError::BadInput(format!("Invalid card frontmatter: {e}")))?;
    if raw_fm.title.trim().is_empty() {
        return Err(CardEditError::BadInput("Card title cannot be empty".into()));
    }
    check_no_control_bytes(&raw_fm.title, "Title")?;
    if let Some(ref rw) = raw_fm.revisit_when {
        check_no_control_bytes(rw, "Revisit condition")?;
    }
    validate_fences_closed(&raw_body, "Card body")?;
    let (stmt, proof, notes) = split_body_sections_for_kind(&raw_body, raw_fm.kind);
    validate_fences_closed(&stmt, canonical_primary_heading(raw_fm.kind))?;
    validate_fences_closed(&proof, canonical_secondary_heading(raw_fm.kind))?;
    validate_fences_closed(&notes, "Notes")?;

    let _ = normalize_card_refs(thread, claim, "deps", &raw_fm.deps)?;
    let targets = normalize_card_refs(thread, claim, "targets", &raw_fm.targets)?;
    if !targets.is_empty() && raw_fm.kind != CardKind::DeadEnd {
        return Err(CardEditError::BadInput(
            "`targets` can only be set on `kind = \"dead_end\"` cards".into(),
        ));
    }
    let _ = normalize_sources(raw_fm.audited_excerpt.as_deref(), &raw_fm.sources)?;
    let _ = normalize_conventions(&raw_fm.conventions)?;
    Ok(())
}

fn apply_sections_frontmatter(
    thread: &str,
    claim: &str,
    fm: &mut ClaimFrontmatter,
    edit: &SectionsEdit,
) -> Result<(), CardEditError> {
    if let Some(ref title) = edit.title {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return Err(CardEditError::BadInput("Card title cannot be empty".into()));
        }
        check_no_control_bytes(trimmed, "Title")?;
        fm.title = trimmed.to_string();
    }
    if fm.kind == CardKind::DeadEnd {
        if let Some(ref rw) = edit.revisit_when {
            let trimmed = rw.trim();
            check_no_control_bytes(trimmed, "Revisit condition")?;
            fm.revisit_when = (!trimmed.is_empty()).then(|| trimmed.to_string());
        }
    } else {
        fm.revisit_when = None;
    }
    if let Some(ref deps) = edit.deps {
        fm.deps = normalize_card_refs(thread, claim, "deps", deps)?;
    }
    if let Some(ref targets) = edit.targets {
        let clean_targets = normalize_card_refs(thread, claim, "targets", targets)?;
        if !clean_targets.is_empty() && fm.kind != CardKind::DeadEnd {
            return Err(CardEditError::BadInput(
                "`targets` can only be set on `kind = \"dead_end\"` cards".into(),
            ));
        }
        fm.targets = clean_targets;
    }
    if let Some(ref sources) = edit.sources {
        fm.sources = normalize_sources(fm.audited_excerpt.as_deref(), sources)?;
    }
    if let Some(ref convs) = edit.conventions {
        fm.conventions = normalize_conventions(convs)?;
    }
    Ok(())
}

/// Apply structured (`Sections`, `NoteOnly`) or `Raw` edits to a card file with optimistic
/// concurrency (`expected_sha256`), settled-thread & fail-closed statement-lock enforcement,
/// canonical heading & fence boundary checks, and `update_claim_link`-equivalent link validation.
/// Callers in the web server MUST hold `state.evidence_lock` across this call.
pub fn edit_card_structured(
    root: &Path,
    thread: &str,
    claim: &str,
    edit: &StructuredCardEdit,
) -> Result<CardEditOutcome, CardEditError> {
    if !is_valid_slug(thread) || !is_valid_slug(claim) {
        return Err(CardEditError::BadInput(
            "invalid thread or card slug".into(),
        ));
    }
    let _cards_lock = crate::fsutil::acquire_domain_lock(root, crate::fsutil::LockDomain::Cards)
        .map_err(|e| CardEditError::Io(e.to_string()))?;
    check_thread_not_settled(root, thread)?;
    let cards_dir =
        crate::fsutil::verify_anchored_dir_chain(root, &format!("threads/{thread}/cards"))
            .map_err(|e| CardEditError::Io(e.to_string()))?;
    let path = cards_dir.join(format!("{claim}.md"));
    match fs::symlink_metadata(&path) {
        Ok(md) if !md.file_type().is_symlink() && md.is_file() => {}
        Ok(_) => {
            return Err(CardEditError::BadInput(format!(
                "refusing symlink or non-regular card file `{thread}/{claim}`"
            )));
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Err(CardEditError::NotFound(format!(
                "card `{thread}/{claim}` not found"
            )));
        }
        Err(e) => return Err(CardEditError::Io(e.to_string())),
    }
    let existing_bytes = crate::fsutil::read_regular_file_bounded(
        &path,
        crate::fsutil::MAX_WORKSPACE_TEXT_FILE_BYTES,
    )
    .map_err(|e| CardEditError::Io(e.to_string()))?;
    let cur_sha = sha256_bytes(&existing_bytes);
    let raw_existing = String::from_utf8(existing_bytes)
        .map_err(|e| CardEditError::Io(format!("card file is not valid UTF-8: {e}")))?;
    if cur_sha != edit.expected_sha256 {
        return Err(CardEditError::Conflict {
            disk_raw: raw_existing,
        });
    }

    let (old_fm, old_body) = split_frontmatter(&raw_existing)
        .map_err(|e| CardEditError::BadInput(format!("existing card frontmatter invalid: {e}")))?;
    let (old_stmt, old_proof, old_notes) = split_body_sections_for_kind(&old_body, old_fm.kind);

    let updated_raw = match &edit.payload {
        CardEditPayload::Raw { raw_text } => {
            validate_raw_card(thread, claim, raw_text)?;
            raw_text.clone()
        }
        CardEditPayload::NoteOnly { notes } => {
            let new_notes = notes.as_deref().unwrap_or(&old_notes);
            splice_notes_only(&raw_existing, old_fm.kind, &old_stmt, &old_proof, new_notes)?
        }
        CardEditPayload::Sections(sec) => {
            let mut fm = old_fm.clone();
            apply_sections_frontmatter(thread, claim, &mut fm, sec)?;
            let next_stmt = sec.statement.as_deref().unwrap_or(&old_stmt);
            let next_proof = if fm.proof_file.is_some() {
                old_proof.as_str()
            } else {
                sec.proof.as_deref().unwrap_or(&old_proof)
            };
            let next_notes = sec.notes.as_deref().unwrap_or(&old_notes);
            let new_body = build_and_verify_card_body(fm.kind, next_stmt, next_proof, next_notes)?;
            serialize_toml_frontmatter(&fm, &new_body)
                .map_err(|e| CardEditError::Io(e.to_string()))?
        }
    };

    let (new_fm, new_body) = split_frontmatter(&updated_raw)
        .map_err(|e| CardEditError::BadInput(format!("Invalid card frontmatter: {e}")))?;
    let (new_stmt, new_proof, _) = split_body_sections_for_kind(&new_body, new_fm.kind);

    validate_spool_deps_allowed(root, &new_fm.deps)?;
    check_statement_lock(root, thread, claim, &old_fm, &old_stmt, &new_fm, &new_stmt)?;

    let statement_changed = compute_card_statement_hash(old_fm.kind, &old_stmt)
        != compute_card_statement_hash(new_fm.kind, &new_stmt);
    let hash_changed = hashed_content_changed(
        thread, &old_fm, &old_stmt, &old_proof, &new_fm, &new_stmt, &new_proof,
    );

    atomic_write_bytes(&path, updated_raw.as_bytes())
        .map_err(|e| CardEditError::Io(e.to_string()))?;

    Ok(CardEditOutcome {
        raw_sha256: sha256_bytes(updated_raw.as_bytes()),
        hash_changed,
        statement_changed,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::VerificationMode;
    use crate::workspace::{Workspace, create_card_with_seed, init_workspace};
    use crate::workspace_ops::lock_card_statement;
    use tempfile::TempDir;

    fn setup_ws() -> (TempDir, String) {
        let dir = TempDir::new().unwrap();
        init_workspace(dir.path(), "demo", "t1", VerificationMode::Hybrid).unwrap();
        create_card_with_seed(
            dir.path(),
            "t1",
            "Alpha lemma",
            CardKind::Claim,
            Some("c1"),
            None,
            None,
        )
        .unwrap();
        let raw = fs::read_to_string(dir.path().join("threads/t1/cards/c1.md")).unwrap();
        let sha = sha256_bytes(raw.as_bytes());
        (dir, sha)
    }

    #[test]
    fn note_only_preserves_heading_qualifiers_and_hashed_bytes() {
        let (dir, _) = setup_ws();
        let path = dir.path().join("threads/t1/cards/c1.md");
        let custom = "+++\ntitle = \"Alpha lemma\"\n+++\n\n## Statement (Theorem 3.1)\n\nLet $x > 0$.\n\n## Proof\n\nTrivial.\n\n## Notes\n\nOld note.\n";
        fs::write(&path, custom).unwrap();
        let sha = sha256_bytes(custom.as_bytes());

        let out = edit_card_structured(
            dir.path(),
            "t1",
            "c1",
            &StructuredCardEdit {
                expected_sha256: sha,
                payload: CardEditPayload::NoteOnly {
                    notes: Some("Updated heuristic note.".into()),
                },
            },
        )
        .unwrap();
        assert!(!out.hash_changed);
        assert!(!out.statement_changed);
        let after = fs::read_to_string(&path).unwrap();
        assert!(after.contains("## Statement (Theorem 3.1)"));
        assert!(after.contains("Updated heuristic note."));
        assert!(!after.contains("Old note."));
    }

    #[test]
    fn statement_lock_blocks_sections_and_raw_but_allows_proof_and_recovery() {
        let (dir, _) = setup_ws();
        let path = dir.path().join("threads/t1/cards/c1.md");
        let initial = "+++\ntitle = \"Alpha lemma\"\n+++\n\n## Statement\n\nOriginal $x > 0$.\n\n## Proof\n\nProof v1.\n";
        fs::write(&path, initial).unwrap();
        let ws = Workspace::load(dir.path()).unwrap();
        lock_card_statement(&ws, "t1", "c1", false).unwrap();
        let sha = sha256_bytes(initial.as_bytes());

        // Sections edit changing statement fails closed
        let err = edit_card_structured(
            dir.path(),
            "t1",
            "c1",
            &StructuredCardEdit {
                expected_sha256: sha.clone(),
                payload: CardEditPayload::Sections(SectionsEdit {
                    statement: Some("Tampered $x > 1$.".into()),
                    ..Default::default()
                }),
            },
        )
        .unwrap_err();
        assert!(matches!(err, CardEditError::StatementLocked(_)));

        // Raw edit changing statement also fails closed
        let err_raw = edit_card_structured(
            dir.path(),
            "t1",
            "c1",
            &StructuredCardEdit {
                expected_sha256: sha.clone(),
                payload: CardEditPayload::Raw {
                    raw_text: initial.replace("Original", "Tampered"),
                },
            },
        )
        .unwrap_err();
        assert!(matches!(err_raw, CardEditError::StatementLocked(_)));

        // Editing conventions while locked fails closed
        let err_conv = edit_card_structured(
            dir.path(),
            "t1",
            "c1",
            &StructuredCardEdit {
                expected_sha256: sha.clone(),
                payload: CardEditPayload::Sections(SectionsEdit {
                    conventions: Some(vec!["g".into()]),
                    ..Default::default()
                }),
            },
        )
        .unwrap_err();
        assert!(matches!(err_conv, CardEditError::StatementLocked(_)));

        // Adding a Definition dep while locked fails closed
        create_card_with_seed(
            dir.path(),
            "t1",
            "Def A",
            CardKind::Definition,
            Some("d1"),
            None,
            None,
        )
        .unwrap();
        let err_def_dep = edit_card_structured(
            dir.path(),
            "t1",
            "c1",
            &StructuredCardEdit {
                expected_sha256: sha.clone(),
                payload: CardEditPayload::Sections(SectionsEdit {
                    deps: Some(vec!["d1".into()]),
                    ..Default::default()
                }),
            },
        )
        .unwrap_err();
        assert!(matches!(err_def_dep, CardEditError::StatementLocked(_)));

        // Editing proof while locked succeeds
        let ok_proof = edit_card_structured(
            dir.path(),
            "t1",
            "c1",
            &StructuredCardEdit {
                expected_sha256: sha,
                payload: CardEditPayload::Sections(SectionsEdit {
                    proof: Some("Proof v2.".into()),
                    ..Default::default()
                }),
            },
        )
        .unwrap();
        assert!(ok_proof.hash_changed);
        assert!(!ok_proof.statement_changed);

        // Simulate external agent breaking lock on disk; restoring original statement is allowed
        let broken = "+++\ntitle = \"Alpha lemma\"\n+++\n\n## Statement\n\nAgent drift.\n\n## Proof\n\nProof v2.\n";
        fs::write(&path, broken).unwrap();
        let broken_sha = sha256_bytes(broken.as_bytes());
        edit_card_structured(
            dir.path(),
            "t1",
            "c1",
            &StructuredCardEdit {
                expected_sha256: broken_sha,
                payload: CardEditPayload::Sections(SectionsEdit {
                    statement: Some("Original $x > 0$.".into()),
                    ..Default::default()
                }),
            },
        )
        .unwrap();
    }

    #[test]
    fn conflict_returns_disk_raw_and_validation_rejects_bad_inputs() {
        let (dir, sha) = setup_ws();
        let conflict = edit_card_structured(
            dir.path(),
            "t1",
            "c1",
            &StructuredCardEdit {
                expected_sha256: "0000".into(),
                payload: CardEditPayload::NoteOnly {
                    notes: Some("Hi".into()),
                },
            },
        )
        .unwrap_err();
        match conflict {
            CardEditError::Conflict { disk_raw } => assert!(disk_raw.contains("Alpha lemma")),
            other => panic!("expected Conflict, got {other:?}"),
        }

        // Unclosed fence rejected in Sections and Raw
        let fence_err = edit_card_structured(
            dir.path(),
            "t1",
            "c1",
            &StructuredCardEdit {
                expected_sha256: sha.clone(),
                payload: CardEditPayload::Sections(SectionsEdit {
                    statement: Some("```lean\ntheorem foo := by".into()),
                    ..Default::default()
                }),
            },
        )
        .unwrap_err();
        assert!(matches!(fence_err, CardEditError::BadInput(_)));

        let raw_fence = edit_card_structured(
            dir.path(),
            "t1",
            "c1",
            &StructuredCardEdit {
                expected_sha256: sha.clone(),
                payload: CardEditPayload::Raw {
                    raw_text: "+++\ntitle = \"Alpha\"\n+++\n\n## Statement\n\n```lean\nfoo\n"
                        .into(),
                },
            },
        )
        .unwrap_err();
        assert!(matches!(raw_fence, CardEditError::BadInput(_)));

        // Self-dep rejected in Sections and Raw
        let self_dep = edit_card_structured(
            dir.path(),
            "t1",
            "c1",
            &StructuredCardEdit {
                expected_sha256: sha.clone(),
                payload: CardEditPayload::Sections(SectionsEdit {
                    deps: Some(vec!["t1/c1".into()]),
                    ..Default::default()
                }),
            },
        )
        .unwrap_err();
        assert!(matches!(self_dep, CardEditError::BadInput(_)));

        let raw_self_dep = edit_card_structured(
            dir.path(),
            "t1",
            "c1",
            &StructuredCardEdit {
                expected_sha256: sha.clone(),
                payload: CardEditPayload::Raw {
                    raw_text:
                        "+++\ntitle = \"Alpha\"\ndeps = [\"t1/c1\"]\n+++\n\n## Statement\n\nOk.\n"
                            .into(),
                },
            },
        )
        .unwrap_err();
        assert!(matches!(raw_self_dep, CardEditError::BadInput(_)));

        // Circular audited_excerpt rejected in Raw
        let raw_circ = edit_card_structured(
            dir.path(),
            "t1",
            "c1",
            &StructuredCardEdit {
                expected_sha256: sha.clone(),
                payload: CardEditPayload::Raw {
                    raw_text: "+++\ntitle = \"Alpha\"\naudited_excerpt = \"src1#thm1\"\nsources = [\"src1#thm1\"]\n+++\n\n## Statement\n\nOk.\n"
                        .into(),
                },
            },
        )
        .unwrap_err();
        assert!(matches!(raw_circ, CardEditError::BadInput(_)));

        // Normalized deps ("t1/a" vs "a") do not trigger spurious hash_changed; audited_excerpt does
        create_card_with_seed(
            dir.path(),
            "t1",
            "Helper",
            CardKind::Claim,
            Some("a"),
            None,
            None,
        )
        .unwrap();
        let path = dir.path().join("threads/t1/cards/c1.md");
        let with_prefixed = "+++\ntitle = \"Alpha\"\ndeps = [\"t1/a\"]\n+++\n\n## Statement\n\nOk.\n\n## Proof\n\nOk.\n";
        fs::write(&path, with_prefixed).unwrap();
        let sha_pref = sha256_bytes(with_prefixed.as_bytes());
        let same_dep = edit_card_structured(
            dir.path(),
            "t1",
            "c1",
            &StructuredCardEdit {
                expected_sha256: sha_pref,
                payload: CardEditPayload::Sections(SectionsEdit {
                    deps: Some(vec!["a".into()]),
                    ..Default::default()
                }),
            },
        )
        .unwrap();
        assert!(!same_dep.hash_changed);

        let ae_changed = edit_card_structured(
            dir.path(),
            "t1",
            "c1",
            &StructuredCardEdit {
                expected_sha256: same_dep.raw_sha256,
                payload: CardEditPayload::Raw {
                    raw_text: "+++\ntitle = \"Alpha\"\ndeps = [\"a\"]\naudited_excerpt = \"src1#thm1\"\n+++\n\n## Statement\n\nOk.\n\n## Proof\n\nOk.\n"
                        .into(),
                },
            },
        )
        .unwrap();
        assert!(ae_changed.hash_changed);

        // Settled thread blocks card edits
        let tc_path = dir.path().join("threads/t1/thread.toml");
        let tc_raw = fs::read_to_string(&tc_path).unwrap();
        fs::write(&tc_path, format!("{tc_raw}\nstatus = \"settled\"\n")).unwrap();
        let settled_err = edit_card_structured(
            dir.path(),
            "t1",
            "c1",
            &StructuredCardEdit {
                expected_sha256: ae_changed.raw_sha256,
                payload: CardEditPayload::NoteOnly {
                    notes: Some("Blocked".into()),
                },
            },
        )
        .unwrap_err();
        assert!(matches!(settled_err, CardEditError::BadInput(_)));
    }

    #[test]
    fn structured_card_edit_deserializes_tagged_modes_strictly() {
        let sec: StructuredCardEdit = serde_json::from_str(
            r#"{"expected_sha256":"abc","mode":"sections","title":"T","deps":["a"]}"#,
        )
        .unwrap();
        assert!(matches!(sec.payload, CardEditPayload::Sections(_)));

        let note: StructuredCardEdit =
            serde_json::from_str(r#"{"expected_sha256":"abc","mode":"note_only","notes":"hi"}"#)
                .unwrap();
        assert!(matches!(note.payload, CardEditPayload::NoteOnly { .. }));

        let raw: StructuredCardEdit = serde_json::from_str(
            r#"{"expected_sha256":"abc","mode":"raw","raw_text":"+++\n+++\n"}"#,
        )
        .unwrap();
        assert!(matches!(raw.payload, CardEditPayload::Raw { .. }));

        assert!(
            serde_json::from_str::<StructuredCardEdit>(r#"{"expected_sha256":"abc","mode":"raw"}"#)
                .is_err()
        );
    }
}
