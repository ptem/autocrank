use super::{
    FenceState, atomic_write_bytes, is_h2_heading, is_valid_slug, match_h2_keyword,
    read_evidence_strict, serialize_toml_frontmatter, split_body_sections_for_kind,
    split_frontmatter,
};
use crate::merkle::{canonicalize_text, compute_card_statement_hash, sha256_bytes};
use crate::model::{CardKind, ClaimFrontmatter};
use serde::Deserialize;
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CardEditMode {
    Sections,
    NoteOnly,
    Raw,
}

#[derive(Debug, Clone, Deserialize)]
pub struct StructuredCardEdit {
    pub expected_sha256: String,
    pub mode: CardEditMode,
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
    #[serde(default)]
    pub raw_text: Option<String>,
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

fn validate_no_control_bytes(s: &str, field: &str) -> Result<(), CardEditError> {
    if let Some(ctrl) = s
        .bytes()
        .find(|&c| c < 0x20 && !matches!(c, b'\n' | b'\r' | b'\t'))
    {
        return Err(CardEditError::BadInput(format!(
            "{field} contains ASCII control byte 0x{ctrl:02x}"
        )));
    }
    Ok(())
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

fn canonical_primary_heading(kind: CardKind) -> &'static str {
    match kind {
        CardKind::Claim => "Statement",
        CardKind::Definition => "Definition",
        CardKind::Example => "Example",
        CardKind::DeadEnd => "Approach",
    }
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
    validate_no_control_bytes(&stmt, canonical_primary_heading(kind))?;
    validate_no_control_bytes(&proof, canonical_secondary_heading(kind))?;
    validate_no_control_bytes(&notes, "Notes")?;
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
    validate_no_control_bytes(&notes, "Notes")?;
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
        let (dep_t, dep_c) = crate::merkle::parse_card_ref(thread, val);
        if dep_t == thread && dep_c == claim {
            return Err(CardEditError::BadInput(format!(
                "card cannot reference itself in `{field}`"
            )));
        }
        if !is_valid_slug(dep_t) || !is_valid_slug(dep_c) {
            return Err(CardEditError::BadInput(format!(
                "invalid card reference `{val}`"
            )));
        }
        let norm = if dep_t == thread {
            dep_c.to_string()
        } else {
            format!("{dep_t}/{dep_c}")
        };
        let target_ref = crate::merkle::parse_card_ref(thread, &norm);
        if !out
            .iter()
            .any(|x| crate::merkle::parse_card_ref(thread, x) == target_ref)
        {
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
        validate_no_control_bytes(val, "Source reference")?;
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
        validate_no_control_bytes(val, "Convention reference")?;
        if !out.iter().any(|x| x == val) {
            out.push(val.to_string());
        }
    }
    Ok(out)
}

fn check_statement_lock(
    root: &Path,
    thread: &str,
    claim: &str,
    old_kind: CardKind,
    old_stmt: &str,
    new_kind: CardKind,
    new_stmt: &str,
) -> Result<(), CardEditError> {
    let ev =
        read_evidence_strict(root, thread, claim).map_err(|e| CardEditError::Io(e.to_string()))?;
    if let Some(locked_sh) = ev.and_then(|e| e.locked_statement_hash) {
        let old_sh = compute_card_statement_hash(old_kind, old_stmt);
        let new_sh = compute_card_statement_hash(new_kind, new_stmt);
        if new_sh != locked_sh && new_sh != old_sh {
            return Err(CardEditError::StatementLocked(
                "Statement is locked. Unlock statement before editing the statement or card kind."
                    .into(),
            ));
        }
    }
    Ok(())
}

fn sorted_dedup(vals: &[String]) -> Vec<String> {
    let mut v = vals.to_vec();
    v.sort();
    v.dedup();
    v
}

fn hashed_content_changed(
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
        || sorted_dedup(&old_fm.deps) != sorted_dedup(&new_fm.deps)
        || sorted_dedup(&old_fm.sources) != sorted_dedup(&new_fm.sources)
        || sorted_dedup(&old_fm.conventions) != sorted_dedup(&new_fm.conventions)
}

fn apply_sections_frontmatter(
    thread: &str,
    claim: &str,
    fm: &mut ClaimFrontmatter,
    edit: &StructuredCardEdit,
) -> Result<(), CardEditError> {
    if let Some(ref title) = edit.title {
        let trimmed = title.trim();
        if trimmed.is_empty() {
            return Err(CardEditError::BadInput("Card title cannot be empty".into()));
        }
        validate_no_control_bytes(trimmed, "Title")?;
        fm.title = trimmed.to_string();
    }
    if fm.kind == CardKind::DeadEnd {
        if let Some(ref rw) = edit.revisit_when {
            let trimmed = rw.trim();
            validate_no_control_bytes(trimmed, "Revisit condition")?;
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
/// concurrency (`expected_sha256`), fail-closed statement-lock enforcement, canonical heading &
/// fence boundary checks, and `update_claim_link`-equivalent link validation.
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
    let path = root
        .join("threads")
        .join(thread)
        .join("cards")
        .join(format!("{claim}.md"));
    if !path.is_file() {
        return Err(CardEditError::NotFound(format!(
            "card `{thread}/{claim}` not found"
        )));
    }
    let existing_bytes = fs::read(&path).map_err(|e| CardEditError::Io(e.to_string()))?;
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

    let updated_raw = match edit.mode {
        CardEditMode::Raw => {
            let raw = edit
                .raw_text
                .as_deref()
                .ok_or_else(|| CardEditError::BadInput("missing `raw_text`".into()))?;
            validate_no_control_bytes(raw, "Card content")?;
            let (raw_fm, _) = split_frontmatter(raw)
                .map_err(|e| CardEditError::BadInput(format!("Invalid card frontmatter: {e}")))?;
            if raw_fm.title.trim().is_empty() {
                return Err(CardEditError::BadInput("Card title cannot be empty".into()));
            }
            raw.to_string()
        }
        CardEditMode::NoteOnly => {
            let new_notes = edit.notes.as_deref().unwrap_or(&old_notes);
            splice_notes_only(&raw_existing, old_fm.kind, &old_stmt, &old_proof, new_notes)?
        }
        CardEditMode::Sections => {
            let mut fm = old_fm.clone();
            apply_sections_frontmatter(thread, claim, &mut fm, edit)?;
            let next_stmt = edit.statement.as_deref().unwrap_or(&old_stmt);
            let next_proof = if fm.proof_file.is_some() {
                old_proof.as_str()
            } else {
                edit.proof.as_deref().unwrap_or(&old_proof)
            };
            let next_notes = edit.notes.as_deref().unwrap_or(&old_notes);
            let new_body = build_and_verify_card_body(fm.kind, next_stmt, next_proof, next_notes)?;
            serialize_toml_frontmatter(&fm, &new_body)
                .map_err(|e| CardEditError::Io(e.to_string()))?
        }
    };

    let (new_fm, new_body) = split_frontmatter(&updated_raw)
        .map_err(|e| CardEditError::BadInput(format!("Invalid card frontmatter: {e}")))?;
    let (new_stmt, new_proof, _) = split_body_sections_for_kind(&new_body, new_fm.kind);

    check_statement_lock(
        root,
        thread,
        claim,
        old_fm.kind,
        &old_stmt,
        new_fm.kind,
        &new_stmt,
    )?;

    let statement_changed = compute_card_statement_hash(old_fm.kind, &old_stmt)
        != compute_card_statement_hash(new_fm.kind, &new_stmt);
    let hash_changed = hashed_content_changed(
        &old_fm, &old_stmt, &old_proof, &new_fm, &new_stmt, &new_proof,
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
    use crate::workspace::{Workspace, create_card_with_seed, init_workspace, lock_card_statement};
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
                mode: CardEditMode::NoteOnly,
                title: None,
                statement: None,
                proof: None,
                notes: Some("Updated heuristic note.".into()),
                revisit_when: None,
                deps: None,
                targets: None,
                sources: None,
                conventions: None,
                raw_text: None,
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
                mode: CardEditMode::Sections,
                title: None,
                statement: Some("Tampered $x > 1$.".into()),
                proof: None,
                notes: None,
                revisit_when: None,
                deps: None,
                targets: None,
                sources: None,
                conventions: None,
                raw_text: None,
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
                mode: CardEditMode::Raw,
                title: None,
                statement: None,
                proof: None,
                notes: None,
                revisit_when: None,
                deps: None,
                targets: None,
                sources: None,
                conventions: None,
                raw_text: Some(initial.replace("Original", "Tampered")),
            },
        )
        .unwrap_err();
        assert!(matches!(err_raw, CardEditError::StatementLocked(_)));

        // Editing proof while locked succeeds
        let ok_proof = edit_card_structured(
            dir.path(),
            "t1",
            "c1",
            &StructuredCardEdit {
                expected_sha256: sha,
                mode: CardEditMode::Sections,
                title: None,
                statement: None,
                proof: Some("Proof v2.".into()),
                notes: None,
                revisit_when: None,
                deps: None,
                targets: None,
                sources: None,
                conventions: None,
                raw_text: None,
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
                mode: CardEditMode::Sections,
                title: None,
                statement: Some("Original $x > 0$.".into()),
                proof: None,
                notes: None,
                revisit_when: None,
                deps: None,
                targets: None,
                sources: None,
                conventions: None,
                raw_text: None,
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
                mode: CardEditMode::NoteOnly,
                title: None,
                statement: None,
                proof: None,
                notes: Some("Hi".into()),
                revisit_when: None,
                deps: None,
                targets: None,
                sources: None,
                conventions: None,
                raw_text: None,
            },
        )
        .unwrap_err();
        match conflict {
            CardEditError::Conflict { disk_raw } => assert!(disk_raw.contains("Alpha lemma")),
            other => panic!("expected Conflict, got {other:?}"),
        }

        // Unclosed fence rejected
        let fence_err = edit_card_structured(
            dir.path(),
            "t1",
            "c1",
            &StructuredCardEdit {
                expected_sha256: sha.clone(),
                mode: CardEditMode::Sections,
                title: None,
                statement: Some("```lean\ntheorem foo := by".into()),
                proof: None,
                notes: None,
                revisit_when: None,
                deps: None,
                targets: None,
                sources: None,
                conventions: None,
                raw_text: None,
            },
        )
        .unwrap_err();
        assert!(matches!(fence_err, CardEditError::BadInput(_)));

        // Self-dep rejected
        let self_dep = edit_card_structured(
            dir.path(),
            "t1",
            "c1",
            &StructuredCardEdit {
                expected_sha256: sha,
                mode: CardEditMode::Sections,
                title: None,
                statement: None,
                proof: None,
                notes: None,
                revisit_when: None,
                deps: Some(vec!["t1/c1".into()]),
                targets: None,
                sources: None,
                conventions: None,
                raw_text: None,
            },
        )
        .unwrap_err();
        assert!(matches!(self_dep, CardEditError::BadInput(_)));
    }
}
