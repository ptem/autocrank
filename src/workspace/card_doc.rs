use super::{ThreadData, atomic_write_bytes, read_evidence_strict};
use crate::model::*;
use anyhow::{Context, Result, anyhow, bail};
use std::fs;
use std::path::Path;

/// Normalize BOM/CRLF and split a `+++` or `---` TOML frontmatter header from its Markdown body.
pub(crate) fn split_toml_frontmatter_raw(raw: &str, kind_label: &str) -> Result<(String, String)> {
    let stripped_bom = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    let norm = stripped_bom.replace("\r\n", "\n");
    if norm.is_empty() {
        bail!("empty {kind_label} file (missing TOML frontmatter)");
    }
    let Some((fm_str, body_str, _)) = crate::model::strip_frontmatter_block(&norm)
        .map_err(|delim| anyhow!("unterminated frontmatter block (missing closing `{delim}`)"))?
    else {
        bail!("missing TOML frontmatter in {kind_label} (expected opening `+++` or `---`)");
    };
    Ok((fm_str.to_string(), body_str.to_string()))
}

/// Serialize a TOML frontmatter struct and Markdown body in canonical `+++` format.
pub(crate) fn serialize_toml_frontmatter<T: serde::Serialize>(
    fm: &T,
    body: &str,
) -> Result<String> {
    Ok(format!("+++\n{}+++\n{body}", toml::to_string_pretty(fm)?))
}

/// Split TOML frontmatter delimited by `+++` (canonical) or `---` from markdown body.
pub fn split_frontmatter(raw: &str) -> Result<(ClaimFrontmatter, String)> {
    let (fm_str, body) = split_toml_frontmatter_raw(raw, "claim")?;

    let fm: ClaimFrontmatter = toml::from_str(&fm_str).map_err(|e| {
        let msg = e.to_string();
        if msg.contains("reference") {
            anyhow!(
                "invalid TOML frontmatter: `kind = \"reference\"` was removed in favor of unified `SRC` excerpts under `library/excerpts/<source>/<slug>.md` (cite them via `sources = [\"source#slug\"]`, or use `kind = \"definition\"` / `kind = \"claim\"`): {e}"
            )
        } else {
            anyhow!("invalid TOML frontmatter: {e}")
        }
    })?;
    Ok((fm, body))
}

#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct FenceState {
    active: Option<(u8, usize)>,
}

impl FenceState {
    /// Feed one line and return `true` if this line is inside (or opens/closes) a CommonMark
    /// fenced code block (` ``` ` or `~~~`, >= 3 fence chars, up to 3 leading spaces).
    pub(crate) fn step(&mut self, line: &str) -> bool {
        let bytes = line.as_bytes();
        let mut indent = 0usize;
        while indent < bytes.len() && bytes[indent] == b' ' {
            indent += 1;
        }
        if indent <= 3 && indent < bytes.len() {
            let ch = bytes[indent];
            if ch == b'`' || ch == b'~' {
                let run = bytes[indent..].iter().take_while(|&&b| b == ch).count();
                if run >= 3 {
                    let after = &line[indent + run..];
                    match self.active {
                        None => {
                            if ch == b'~' || !after.contains('`') {
                                self.active = Some((ch, run));
                                return true;
                            }
                        }
                        Some((fch, flen))
                            if fch == ch && run >= flen && after.trim().is_empty() =>
                        {
                            self.active = None;
                            return true;
                        }
                        _ => {}
                    }
                }
            }
        }
        self.active.is_some()
    }

    pub(crate) fn is_open(&self) -> bool {
        self.active.is_some()
    }
}

/// Return true if `line` is a CommonMark top-level `## ` heading (at most 3 leading spaces).
pub(crate) fn is_h2_heading(line: &str) -> bool {
    let lead_ws = line.len() - line.trim_start().len();
    lead_ws <= 3 && line[lead_ws..].starts_with("## ")
}

/// Match a top-level `## <keyword>...` Markdown heading with an ASCII word boundary after the
/// keyword (allowing EOL, whitespace, `:`, `(`, `-`, etc., while rejecting `## Statements`).
/// Returns `(prefix_before_keyword, matched_keyword, suffix_after_keyword)`.
pub(crate) fn match_h2_keyword<'a>(
    line: &'a str,
    keywords: &[&str],
) -> Option<(&'a str, &'a str, &'a str)> {
    let lead_ws = line.len() - line.trim_start().len();
    if lead_ws > 3 {
        return None;
    }
    let rest = &line[lead_ws..];
    let after_hashes = rest.strip_prefix("## ")?;
    let ws_after = after_hashes.len() - after_hashes.trim_start().len();
    let title = &after_hashes[ws_after..];
    let prefix_len = lead_ws + 3 + ws_after;
    for &kw in keywords {
        if title.len() >= kw.len()
            && title.is_char_boundary(kw.len())
            && title[..kw.len()].eq_ignore_ascii_case(kw)
        {
            let suffix = &title[kw.len()..];
            let boundary_ok = suffix.is_empty()
                || suffix
                    .chars()
                    .next()
                    .is_some_and(|c| !c.is_ascii_alphanumeric() && c != '_');
            if boundary_ok {
                return Some((&line[..prefix_len], &title[..kw.len()], suffix));
            }
        }
    }
    None
}

fn primary_heading_keyword(kind: CardKind) -> &'static str {
    match kind {
        CardKind::Claim => "statement",
        CardKind::Definition => "definition",
        CardKind::Example => "example",
        CardKind::DeadEnd => "approach",
    }
}

/// Partition markdown body into `## Statement` (or `## Definition` / `## Example` / `## Approach`),
/// `## Proof` (or `## Obstruction`), and `## Notes` (case-insensitive heading match outside CommonMark
/// code fences). ONLY `## Notes` is excluded from the Merkle hash; any subsequent non-Notes `## `
/// heading (such as `## Appendix` or `## Proof (continued)`) switches back into `Proof` so it is hashed.
/// Once inside `## Proof` / `## Obstruction`, sub-headings such as `## Example` or `## Definition`
/// stay verbatim inside `proof` rather than hijacking `statement_section`.
pub fn split_body_sections_for_kind(body: &str, kind: CardKind) -> (String, String, String) {
    let primary_kw = primary_heading_keyword(kind);
    let mut statement = Vec::new();
    let mut proof = Vec::new();
    let mut notes = Vec::new();

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Sec {
        Pre,
        Statement,
        Proof,
        Notes,
    }
    let mut cur = Sec::Pre;
    let mut fence = FenceState::default();

    for line in body.lines() {
        if !fence.step(line) {
            if match_h2_keyword(line, &["proof", "obstruction"]).is_some() {
                cur = Sec::Proof;
                continue;
            } else if match_h2_keyword(line, &["notes"]).is_some() {
                cur = Sec::Notes;
                continue;
            } else if cur == Sec::Pre
                && match_h2_keyword(line, &["statement", "definition", "example", "approach"])
                    .is_some()
            {
                cur = Sec::Statement;
                continue;
            } else if cur == Sec::Statement && match_h2_keyword(line, &[primary_kw]).is_some() {
                continue;
            } else if cur == Sec::Notes && is_h2_heading(line) {
                // Any non-Notes top-level heading after `## Notes` is treated as mathematical content.
                cur = Sec::Proof;
            }
        }
        match cur {
            Sec::Pre | Sec::Statement => statement.push(line),
            Sec::Proof => proof.push(line),
            Sec::Notes => notes.push(line),
        }
    }

    (
        statement.join("\n").trim().to_string(),
        proof.join("\n").trim().to_string(),
        notes.join("\n").trim().to_string(),
    )
}

/// Kind-agnostic shorthand for `split_body_sections_for_kind(body, CardKind::Claim)`.
pub fn split_body_sections(body: &str) -> (String, String, String) {
    split_body_sections_for_kind(body, CardKind::Claim)
}

/// Warn when a card's primary `## Statement`/`## Definition`/`## Example`/`## Approach` heading
/// carries a trailing qualifier containing math or quantifier cues, because heading suffixes are
/// rendered in UI previews while excluded from `statement_section`, statement locks, and blind
/// referee prompts (preserving backward compatibility with benign labels like `(Theorem 3.1)`).
pub fn statement_heading_qualifier_warning(body: &str) -> Option<(usize, String)> {
    let mut fence = FenceState::default();
    for (idx, line) in body.lines().enumerate() {
        if fence.step(line) {
            continue;
        }
        if match_h2_keyword(line, &["proof", "obstruction", "notes"]).is_some() {
            break;
        }
        if let Some((_, kw, suffix)) =
            match_h2_keyword(line, &["statement", "definition", "example", "approach"])
        {
            let trimmed = suffix.trim();
            if trimmed.is_empty() {
                return None;
            }
            let has_math_symbol = trimmed
                .chars()
                .any(|c| matches!(c, '$' | '=' | '<' | '>' | '\\'));
            let has_quantifier = trimmed
                .split(|c: char| !c.is_ascii_alphanumeric() && c != '_')
                .any(|w| {
                    matches!(
                        w.to_ascii_lowercase().as_str(),
                        "for"
                            | "if"
                            | "assuming"
                            | "when"
                            | "only"
                            | "where"
                            | "suppose"
                            | "let"
                            | "all"
                            | "every"
                            | "unless"
                            | "provided"
                    )
                });
            if has_math_symbol || has_quantifier {
                return Some((
                    idx + 1,
                    format!(
                        "`## {kw} {trimmed}` puts a mathematical qualifier on the heading line, which is NOT hashed into `statement_section`, statement locks, or blind referee prompts; move hypotheses into the body"
                    ),
                ));
            }
            return None;
        }
    }
    None
}

pub fn parse_claim_file(raw: &str) -> Result<ClaimDoc> {
    let (frontmatter, body) = split_frontmatter(raw)?;
    let (statement_section, proof_section, _notes_section) =
        split_body_sections_for_kind(&body, frontmatter.kind);
    Ok(ClaimDoc {
        raw_text: raw.to_string(),
        frontmatter,
        body,
        statement_section,
        proof_section,
    })
}

pub fn is_valid_slug(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
        && !s.starts_with('-')
}

/// Derive a clean URL/file-safe slug from a human title (max 48 chars, hyphen-separated).
pub fn slugify(title: &str) -> String {
    let mut out = String::new();
    let mut prev_dash = true;
    for ch in title.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
    }
    let trimmed = out.trim_end_matches('-');
    if trimmed.is_empty() {
        return "untitled".to_string();
    }
    if trimmed.len() <= 48 {
        return trimmed.to_string();
    }
    let cut = &trimmed[..48];
    match cut.rfind('-') {
        Some(idx) if idx >= 12 => cut[..idx].to_string(),
        _ => cut.trim_end_matches('-').to_string(),
    }
}

/// Pick a unique slug inside `dir` (checking `<slug><suffix>`), appending `-2`, `-3`, ... on collision
/// while guaranteeing the resulting slug stays within `is_valid_slug`'s 64-character limit.
pub fn unique_slug_in(dir: &Path, base: &str, suffix: &str) -> String {
    let clean = if is_valid_slug(base) {
        base.to_string()
    } else {
        slugify(base)
    };
    if !dir.join(format!("{clean}{suffix}")).exists() {
        return clean;
    }
    let capped = if clean.len() > 58 {
        let cut = clean[..58].trim_end_matches('-');
        if cut.is_empty() { "card" } else { cut }
    } else {
        clean.as_str()
    };
    for n in 2..1000 {
        let cand = format!("{capped}-{n}");
        if !dir.join(format!("{cand}{suffix}")).exists() {
            return cand;
        }
    }
    format!("{capped}-new")
}
/// True when `proof_section` is empty or contains only the untouched starter template placeholder
/// written by `create_card(..., CardKind::Claim)`.
pub fn is_starter_proof_placeholder(proof_section: &str) -> bool {
    let non_empty: Vec<&str> = proof_section
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect();
    if non_empty.is_empty() {
        return true;
    }
    non_empty.len() == 1
        && non_empty[0]
            .to_ascii_lowercase()
            .starts_with("write the proof here")
}

/// True when a card carries either a non-placeholder inline `## Proof` or a declared `proof_file`.
pub fn has_substantive_proof(doc: &ClaimDoc) -> bool {
    doc.frontmatter
        .proof_file
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
        || !is_starter_proof_placeholder(&doc.proof_section)
}

/// Reject ASCII control bytes other than `\n`, `\r`, and `\t` (catches shell-expanded LaTeX
/// escapes like `\beta` -> `0x08` or `\tau` -> `0x09` if unescaped elsewhere).
pub fn validate_no_control_bytes(s: &str, field: &str) -> std::result::Result<(), String> {
    if let Some(ctrl) = s
        .bytes()
        .find(|&c| c < 0x20 && !matches!(c, b'\n' | b'\r' | b'\t'))
    {
        return Err(format!("{field} contains ASCII control byte 0x{ctrl:02x}"));
    }
    Ok(())
}

/// Normalize a single card reference (`slug` or `other-thread/slug`) for `deps` or `targets`,
/// rejecting self-references and invalid slugs.
pub(super) fn normalize_card_ref_for_field(
    thread: &str,
    claim: &str,
    field: &str,
    raw: &str,
) -> std::result::Result<String, String> {
    let val = raw.trim();
    let (dep_t, dep_c) = crate::merkle::parse_card_ref(thread, val);
    if dep_t == thread && dep_c == claim {
        return Err(format!("card cannot reference itself in `{field}`"));
    }
    if !super::is_valid_slug(dep_t) || !super::is_valid_slug(dep_c) {
        return Err(format!("invalid card reference `{val}`"));
    }
    Ok(if dep_t == thread {
        dep_c.to_string()
    } else {
        format!("{dep_t}/{dep_c}")
    })
}

pub(super) fn canonical_primary_heading(kind: CardKind) -> &'static str {
    match kind {
        CardKind::Claim => "Statement",
        CardKind::Definition => "Definition",
        CardKind::Example => "Example",
        CardKind::DeadEnd => "Approach",
    }
}

fn is_starter_obstruction_placeholder(obs: &str) -> bool {
    let t = obs.trim().to_ascii_lowercase();
    t.is_empty() || t.starts_with("record the concrete obstruction")
}

pub(super) fn rewrite_body_for_kind_change(
    body: &str,
    old_kind: CardKind,
    new_kind: CardKind,
    strip_starter_proof: bool,
) -> String {
    let target_kw = canonical_primary_heading(new_kind);
    let mut fence = FenceState::default();
    let mut replaced_primary = false;
    let mut has_proof_heading = false;
    let mut has_obstruction_heading = false;
    let mut skipping_starter_proof = false;
    let mut capturing_obstruction = false;
    let mut captured_obstruction: Vec<String> = Vec::new();
    let mut capturing_proof = false;
    let mut captured_proof: Vec<String> = Vec::new();
    let mut lines_out: Vec<String> = Vec::new();
    let mut first_notes_idx: Option<usize> = None;

    let archive_obstruction = old_kind == CardKind::DeadEnd && new_kind != CardKind::DeadEnd;
    let archive_proof =
        old_kind == CardKind::Claim && new_kind == CardKind::DeadEnd && !strip_starter_proof;

    for raw_line in body.split_inclusive('\n') {
        let (line_no_nl, nl) = match raw_line.strip_suffix('\n') {
            Some(l) => (l, "\n"),
            None => (raw_line, ""),
        };
        let in_fence = fence.step(line_no_nl);

        if skipping_starter_proof {
            if !in_fence && is_h2_heading(line_no_nl) {
                skipping_starter_proof = false;
            } else {
                continue;
            }
        }
        if capturing_obstruction {
            if !in_fence && is_h2_heading(line_no_nl) {
                capturing_obstruction = false;
            } else {
                captured_obstruction.push(raw_line.to_string());
                continue;
            }
        }
        if capturing_proof {
            if !in_fence && is_h2_heading(line_no_nl) {
                capturing_proof = false;
            } else {
                captured_proof.push(raw_line.to_string());
                continue;
            }
        }

        if !in_fence {
            if !replaced_primary
                && let Some((prefix, _kw, suffix)) = match_h2_keyword(
                    line_no_nl,
                    &["statement", "definition", "example", "approach"],
                )
            {
                replaced_primary = true;
                lines_out.push(format!("{prefix}{target_kw}{suffix}{nl}"));
                continue;
            }
            if match_h2_keyword(line_no_nl, &["proof"]).is_some() {
                if strip_starter_proof {
                    skipping_starter_proof = true;
                    continue;
                }
                if archive_proof {
                    capturing_proof = true;
                    continue;
                }
                has_proof_heading = true;
            } else if match_h2_keyword(line_no_nl, &["obstruction"]).is_some() {
                if archive_obstruction {
                    capturing_obstruction = true;
                    continue;
                }
                has_obstruction_heading = true;
            } else if first_notes_idx.is_none()
                && match_h2_keyword(line_no_nl, &["notes"]).is_some()
            {
                first_notes_idx = Some(lines_out.len());
            }
        }

        lines_out.push(raw_line.to_string());
    }

    // Ensure `## Proof` when converting to Claim, or `## Obstruction` when converting to DeadEnd
    let needed_section = if new_kind == CardKind::Claim && !has_proof_heading {
        Some("## Proof\n\nWrite the proof here.\n\n")
    } else if new_kind == CardKind::DeadEnd && !has_obstruction_heading {
        Some("## Obstruction\n\nRecord the concrete obstruction or counterexample here.\n\n")
    } else {
        None
    };

    if let Some(sec_block) = needed_section {
        if let Some(idx) = first_notes_idx {
            let needs_leading_blank = idx > 0
                && !lines_out[idx - 1].trim().is_empty()
                && !lines_out[idx - 1].ends_with("\n\n");
            if needs_leading_blank {
                lines_out.insert(idx, format!("\n{sec_block}"));
            } else {
                lines_out.insert(idx, sec_block.to_string());
            }
        } else {
            let mut joined = lines_out.concat();
            if !joined.is_empty() && !joined.ends_with('\n') {
                joined.push('\n');
            }
            if !joined.is_empty() && !joined.ends_with("\n\n") {
                joined.push('\n');
            }
            joined.push_str(sec_block.trim_end_matches('\n'));
            joined.push('\n');
            lines_out = vec![joined];
        }
    }

    let mut archived_blocks: Vec<(&'static str, String)> = Vec::new();
    let obs_text = captured_obstruction.concat();
    if archive_obstruction && !is_starter_obstruction_placeholder(&obs_text) {
        archived_blocks.push((
            "Prior obstruction",
            demote_h2_outside_fences(obs_text.trim()),
        ));
    }
    let proof_text = captured_proof.concat();
    if archive_proof && !is_starter_proof_placeholder(&proof_text) {
        archived_blocks.push((
            "Prior proof draft",
            demote_h2_outside_fences(proof_text.trim()),
        ));
    }

    let mut out = lines_out.concat();
    if !archived_blocks.is_empty() {
        let mut snippet = String::new();
        for (heading, content) in archived_blocks {
            snippet.push_str(&format!("### {heading}\n\n{content}\n\n"));
        }
        // Place archived notes inside `## Notes` (before any subsequent non-Notes `## ` section).
        let mut f = FenceState::default();
        let mut in_notes = false;
        let mut insert_byte: Option<usize> = None;
        let mut saw_notes = false;
        let mut offset = 0usize;
        for raw_line in out.split_inclusive('\n') {
            let line_no_nl = raw_line.strip_suffix('\n').unwrap_or(raw_line);
            let fenced = f.step(line_no_nl);
            if !fenced {
                if !saw_notes && match_h2_keyword(line_no_nl, &["notes"]).is_some() {
                    saw_notes = true;
                    in_notes = true;
                } else if in_notes && is_h2_heading(line_no_nl) {
                    insert_byte = Some(offset);
                    break;
                }
            }
            offset += raw_line.len();
        }
        if let Some(pos) = insert_byte {
            let prefix_needs_blank = !out[..pos].ends_with("\n\n");
            let ins = if prefix_needs_blank {
                format!("\n{snippet}")
            } else {
                snippet
            };
            out.insert_str(pos, &ins);
        } else {
            if !out.ends_with('\n') {
                out.push('\n');
            }
            if !saw_notes {
                out.push_str("\n## Notes\n\n");
            } else if !out.ends_with("\n\n") {
                out.push('\n');
            }
            out.push_str(snippet.trim_end_matches('\n'));
            out.push('\n');
        }
    }

    out
}

#[derive(Debug, Clone)]
pub struct SetCardKindOutcome {
    pub old_kind: CardKind,
    pub new_kind: CardKind,
    pub changed: bool,
}

/// Safely convert a card between `claim`, `definition`, and `example`.
/// Fails closed if the card's statement is locked (or `.evidence/` is corrupt), guards against
/// unintentional proof loss when converting off `claim` unless `force = true`, and rewrites ONLY
/// the first non-fenced primary section heading (preserving trailing suffixes, proof, and notes).
pub fn set_card_kind(
    root: &Path,
    thread: &str,
    card_id: &str,
    new_kind: CardKind,
    force: bool,
) -> Result<SetCardKindOutcome> {
    if !is_valid_slug(thread) || !is_valid_slug(card_id) {
        bail!("invalid thread or card slug");
    }
    let path = root
        .join("threads")
        .join(thread)
        .join("cards")
        .join(format!("{card_id}.md"));
    if !path.is_file() {
        bail!("unknown card `{thread}/{card_id}`");
    }

    if let Some(ev) = read_evidence_strict(root, thread, card_id)?
        && ev.locked_statement_hash.is_some()
    {
        bail!(
            "card `{thread}/{card_id}` has a locked statement; unlock it with `autocrank lock-statement --unlock {thread} {card_id}` before changing its kind"
        );
    }

    let raw = fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
    let doc = parse_claim_file(&raw)?;
    let old_kind = doc.frontmatter.kind;
    if old_kind == new_kind {
        return Ok(SetCardKindOutcome {
            old_kind,
            new_kind,
            changed: false,
        });
    }

    let strip_starter_proof = if old_kind == CardKind::Claim && new_kind != CardKind::Claim {
        if has_substantive_proof(&doc) {
            if !force {
                let mut reasons = Vec::new();
                if !is_starter_proof_placeholder(&doc.proof_section) {
                    reasons.push("inline `## Proof`");
                }
                if doc
                    .frontmatter
                    .proof_file
                    .as_deref()
                    .is_some_and(|s| !s.trim().is_empty())
                {
                    reasons.push("frontmatter `proof_file`");
                }
                bail!(
                    "refusing to convert claim `{thread}/{card_id}` to `{}` because it has existing proof content ({}); pass `--force` to convert while keeping the proof text intact",
                    new_kind.label(),
                    reasons.join(" and ")
                );
            }
            false
        } else {
            true
        }
    } else {
        false
    };

    let (mut fm, body) = split_frontmatter(&raw)?;
    fm.kind = new_kind;
    if new_kind != CardKind::Claim {
        fm.priority = crate::model::CardPriority::Normal;
    }
    let new_body = rewrite_body_for_kind_change(&body, old_kind, new_kind, strip_starter_proof);
    let updated = serialize_toml_frontmatter(&fm, &new_body)?;
    atomic_write_bytes(&path, updated.as_bytes())?;
    Ok(SetCardKindOutcome {
        old_kind,
        new_kind,
        changed: true,
    })
}
pub(crate) fn demote_h2_outside_fences(raw: &str) -> String {
    let mut fence = FenceState::default();
    let mut out = String::with_capacity(raw.len());
    for raw_line in raw.split_inclusive('\n') {
        let (line_no_nl, nl) = match raw_line.strip_suffix('\n') {
            Some(l) => (l, "\n"),
            None => (raw_line, ""),
        };
        if !fence.step(line_no_nl) {
            let lead_ws = line_no_nl.len() - line_no_nl.trim_start().len();
            if lead_ws <= 3 && line_no_nl[lead_ws..].starts_with("## ") {
                out.push_str(&line_no_nl[..lead_ws]);
                out.push_str("### ");
                out.push_str(&line_no_nl[lead_ws + 3..]);
                out.push_str(nl);
                continue;
            }
        }
        out.push_str(raw_line);
    }
    // Close any unclosed fenced code block so appended `## Proof` / `## Notes` headings stay parsed.
    if let Some((fch, flen)) = fence.active {
        if !out.is_empty() && !out.ends_with('\n') {
            out.push('\n');
        }
        for _ in 0..flen {
            out.push(fch as char);
        }
    }
    out
}
/// Update `lifecycle` on a card without disturbing its Markdown body or notes.
pub fn set_claim_lifecycle(
    root: &Path,
    thread: &str,
    claim_id: &str,
    lifecycle: Lifecycle,
) -> Result<()> {
    if !is_valid_slug(thread) || !is_valid_slug(claim_id) {
        bail!("invalid thread or card slug");
    }
    let path = root
        .join("threads")
        .join(thread)
        .join("cards")
        .join(format!("{claim_id}.md"));
    let raw = fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
    let (mut fm, body) = split_frontmatter(&raw)?;
    fm.lifecycle = lifecycle;
    let updated = serialize_toml_frontmatter(&fm, &body)?;
    atomic_write_bytes(&path, updated.as_bytes())?;
    Ok(())
}

/// Update unhashed `priority` (`high` | `normal` | `low`) on a card without altering its Merkle hash.
pub fn set_claim_priority(
    root: &Path,
    thread: &str,
    claim_id: &str,
    priority: crate::model::CardPriority,
) -> Result<()> {
    if !is_valid_slug(thread) || !is_valid_slug(claim_id) {
        bail!("invalid thread or card slug");
    }
    let path = root
        .join("threads")
        .join(thread)
        .join("cards")
        .join(format!("{claim_id}.md"));
    let raw = fs::read_to_string(&path).with_context(|| format!("read {}", path.display()))?;
    let (mut fm, body) = split_frontmatter(&raw)?;
    if fm.kind != CardKind::Claim && priority != crate::model::CardPriority::Normal {
        bail!(
            "frontier priority only applies to `claim` cards (`{thread}/{claim_id}` is `{}`)",
            fm.kind.label()
        );
    }
    fm.priority = priority;
    let updated = serialize_toml_frontmatter(&fm, &body)?;
    atomic_write_bytes(&path, updated.as_bytes())?;
    Ok(())
}

/// Resolve a claim reference by exact slug first, or unique case-insensitive substring on slug/title.
pub fn resolve_claim_ref<'a>(td: &'a ThreadData, query: &str) -> Result<&'a str> {
    let q = query.trim();
    if let Some((k, _)) = td.claims.get_key_value(q) {
        return Ok(k.as_str());
    }
    let ql = q.to_ascii_lowercase();
    let matches: Vec<(&str, &str)> = td
        .claims
        .iter()
        .filter(|(id, doc)| {
            id.to_ascii_lowercase().contains(&ql)
                || doc.frontmatter.title.to_ascii_lowercase().contains(&ql)
        })
        .map(|(id, doc)| (id.as_str(), doc.frontmatter.title.as_str()))
        .collect();
    match matches.len() {
        0 => bail!("no claim matching `{q}` in thread `{}`", td.slug),
        1 => Ok(matches[0].0),
        _ => {
            let list = matches
                .iter()
                .map(|(id, t)| format!("`{id}` ({t})"))
                .collect::<Vec<_>>()
                .join(", ");
            bail!(
                "ambiguous claim `{q}` in thread `{}`; matches: {list}",
                td.slug
            )
        }
    }
}

/// Validate a flat single-segment note filename inside `threads/<thread>/notes/` so provenance
/// references written into `## Notes` cannot inject paths, backticks, or Markdown headings.
pub(crate) fn sanitize_flat_note_name(raw: &str) -> Result<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.len() > 160
        || trimmed.contains('/')
        || trimmed.contains('\\')
        || trimmed.contains("..")
        || trimmed.contains('`')
        || trimmed.bytes().any(|b| b <= 0x1f || b == 0x7f)
    {
        bail!("invalid source note filename `{trimmed}`");
    }
    Ok(trimmed.to_string())
}
