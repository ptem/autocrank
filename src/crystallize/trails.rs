use super::validate::contains_forbidden_hashed_token;
use crate::merkle::sha256_bytes;
use crate::model::strip_plus_frontmatter_block;
use crate::workspace::{
    FenceState, atomic_write_bytes, demote_h2_outside_fences, is_valid_slug,
    sanitize_flat_note_name, serialize_toml_frontmatter, slugify, unique_slug_in,
    write_new_file_exclusive,
};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

// ---------- Trail metadata (optional 3-field `+++` frontmatter) ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TrailStatus {
    #[default]
    Active,
    Succeeded,
    Pruned,
}

impl TrailStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Succeeded => "succeeded",
            Self::Pruned => "pruned",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "active" => Some(Self::Active),
            "succeeded" => Some(Self::Succeeded),
            "pruned" => Some(Self::Pruned),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct TrailFrontmatterRaw {
    #[serde(default)]
    title: Option<String>,
    #[serde(default)]
    status: Option<TrailStatus>,
    #[serde(default)]
    hunch: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TrailMeta {
    pub title: String,
    pub status: TrailStatus,
    pub hunch: Option<String>,
    pub has_frontmatter: bool,
}

/// Parse optional 3-field `+++` frontmatter on a trail note, falling back cleanly to the first
/// `# ` heading or filename stem and `status = "active"` for headerless notes created in Vim.
pub fn parse_trail_meta(filename: &str, raw_text: &str) -> TrailMeta {
    let norm = raw_text
        .strip_prefix('\u{feff}')
        .unwrap_or(raw_text)
        .replace("\r\n", "\n");
    if let Ok(Some((fm_str, body, _))) = strip_plus_frontmatter_block(&norm)
        && let Ok(parsed) = toml::from_str::<TrailFrontmatterRaw>(fm_str)
    {
        let title = parsed
            .title
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| fallback_trail_title(filename, body));
        return TrailMeta {
            title,
            status: parsed.status.unwrap_or(TrailStatus::Active),
            hunch: parsed
                .hunch
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty()),
            has_frontmatter: true,
        };
    }
    TrailMeta {
        title: fallback_trail_title(filename, &norm),
        status: TrailStatus::Active,
        hunch: None,
        has_frontmatter: false,
    }
}

fn fallback_trail_title(filename: &str, body: &str) -> String {
    let mut fence = FenceState::default();
    for line in body.lines() {
        if fence.step(line) {
            continue;
        }
        if let Some(rest) = line.trim().strip_prefix("# ") {
            let trimmed = rest.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    Path::new(filename)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(filename)
        .to_string()
}

#[derive(Debug, Clone, Default)]
pub struct TrailMetaPatch {
    pub title: Option<String>,
    pub status: Option<TrailStatus>,
    /// `None` = leave unchanged; `Some(s)` with empty/whitespace removes `hunch`.
    pub hunch: Option<String>,
}

/// Update `title`, `status`, and/or `hunch` inside a trail's `+++` frontmatter while preserving
/// all unknown TOML keys, or prepend a clean `+++` header on headerless Vim-created trails.
/// Fails closed on unterminated or invalid TOML frontmatter.
pub fn update_trail_meta_in_raw(
    filename: &str,
    raw_text: &str,
    patch: TrailMetaPatch,
) -> Result<String> {
    let norm = raw_text
        .strip_prefix('\u{feff}')
        .unwrap_or(raw_text)
        .replace("\r\n", "\n");
    let (mut tbl, body) = match strip_plus_frontmatter_block(&norm) {
        Ok(Some((fm_str, b, _))) => {
            let parsed: toml::Table = toml::from_str(fm_str)
                .context("cannot update frontmatter: invalid TOML syntax in existing header")?;
            (parsed, b.trim_start_matches('\n'))
        }
        Ok(None) => (toml::Table::new(), norm.as_str()),
        Err(delim) => bail!("cannot update frontmatter: unterminated `{delim}` header"),
    };

    if let Some(t) = patch.title {
        let trimmed = t.trim();
        if trimmed.is_empty() {
            bail!("trail title cannot be empty");
        }
        tbl.insert(
            "title".to_string(),
            toml::Value::String(trimmed.to_string()),
        );
    } else if !tbl.contains_key("title") {
        tbl.insert(
            "title".to_string(),
            toml::Value::String(fallback_trail_title(filename, body)),
        );
    }

    if let Some(st) = patch.status {
        tbl.insert(
            "status".to_string(),
            toml::Value::String(st.as_str().to_string()),
        );
    } else if !tbl.contains_key("status") {
        tbl.insert(
            "status".to_string(),
            toml::Value::String(TrailStatus::Active.as_str().to_string()),
        );
    }

    if let Some(h) = patch.hunch {
        let trimmed = h.trim();
        if trimmed.is_empty() {
            tbl.remove("hunch");
        } else {
            tbl.insert(
                "hunch".to_string(),
                toml::Value::String(trimmed.to_string()),
            );
        }
    }

    let header = serialize_toml_frontmatter(&tbl, "")?;
    if body.is_empty() {
        Ok(header)
    } else {
        Ok(format!("{header}\n{body}"))
    }
}

/// Update `status` inside a trail's `+++` frontmatter, or prepend a clean 3-line `+++` header
/// when flipping status on a headerless Vim-created trail.
#[cfg(test)]
pub fn set_trail_status_in_raw(
    filename: &str,
    raw_text: &str,
    new_status: TrailStatus,
) -> Result<String> {
    update_trail_meta_in_raw(
        filename,
        raw_text,
        TrailMetaPatch {
            status: Some(new_status),
            ..TrailMetaPatch::default()
        },
    )
}

pub struct SpawnTrailArgs<'a> {
    pub thread: &'a str,
    pub source_note: &'a str,
    pub title: &'a str,
    pub slug_hint: Option<&'a str>,
    pub selected_text: &'a str,
    pub expected_sha256: Option<&'a str>,
    pub raw_source_override: Option<&'a str>,
}

/// Move a selected fragment out of `scratch.md` (or another source note) into a new
/// `notes/explore-<slug>.md` trail and leave a compact `↳ Spawned trail` link behind.
pub fn spawn_trail_from_note(root: &Path, args: SpawnTrailArgs<'_>) -> Result<(String, String)> {
    let SpawnTrailArgs {
        thread,
        source_note,
        title,
        slug_hint,
        selected_text,
        expected_sha256,
        raw_source_override,
    } = args;
    if !is_valid_slug(thread) {
        bail!("invalid thread slug `{thread}`");
    }
    let src_name = sanitize_flat_note_name(source_note)?;
    let clean_title = title.trim();
    if clean_title.is_empty() {
        bail!("trail title cannot be empty");
    }
    let notes_sub = format!("threads/{thread}/notes");
    let notes_dir = crate::fsutil::verify_anchored_dir_chain(root, &notes_sub)?;
    fs::create_dir_all(&notes_dir)?;
    let src_path = crate::fsutil::safe_join_strict_child_anchored(root, &notes_sub, &src_name)?;
    if !src_path.is_file() {
        bail!("source note `notes/{src_name}` not found");
    }
    let src_bytes = fs::read(&src_path)?;
    let disk_sha = sha256_bytes(&src_bytes);
    if raw_source_override.is_some()
        && expected_sha256
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .is_none()
    {
        bail!("expected_sha256 is required when flushing unsaved edits");
    }
    if let Some(want) = expected_sha256
        && !want.is_empty()
        && disk_sha != want
    {
        bail!("source note changed on disk; reload before spawning trail");
    }
    let src_raw = match raw_source_override {
        Some(buf) => buf.replace("\r\n", "\n"),
        None => String::from_utf8_lossy(&src_bytes).replace("\r\n", "\n"),
    };
    let raw_slug = slug_hint
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(slugify)
        .unwrap_or_else(|| slugify(clean_title));
    let prefixed = if raw_slug.starts_with("explore-") {
        raw_slug
    } else {
        format!("explore-{raw_slug}")
    };
    let unique = unique_slug_in(&notes_dir, &prefixed, ".md");
    let trail_file = format!("{unique}.md");
    let trail_path = crate::fsutil::safe_join_strict_child_anchored(root, &notes_sub, &trail_file)?;

    let snippet = selected_text.replace("\r\n", "\n");
    let trimmed_snip = snippet.trim();
    let trail_body = if trimmed_snip.is_empty() {
        String::new()
    } else {
        format!("{trimmed_snip}\n")
    };
    let mut fm = toml::map::Map::new();
    fm.insert(
        "title".to_string(),
        toml::Value::String(clean_title.to_string()),
    );
    fm.insert("status".to_string(), toml::Value::String("active".into()));
    let trail_content = format!("{}\n{trail_body}", serialize_toml_frontmatter(&fm, "")?);
    write_new_file_exclusive(&trail_path, trail_content.as_bytes())?;

    let tombstone = format!("↳ Spawned trail: [{trail_file}]({trail_file})");
    let updated_src = if !trimmed_snip.is_empty() && src_raw.contains(trimmed_snip) {
        src_raw.replacen(trimmed_snip, &tombstone, 1)
    } else if src_raw.ends_with('\n') || src_raw.is_empty() {
        format!("{src_raw}\n{tombstone}\n")
    } else {
        format!("{src_raw}\n\n{tombstone}\n")
    };
    atomic_write_bytes(&src_path, updated_src.as_bytes())?;
    Ok((trail_file, updated_src))
}

// ---------- Snippet auto-routing for 1-card `+ Card` ----------

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RoutedSnippet {
    pub statement: String,
    pub notes_lines: Vec<String>,
    pub routed_tokens: Vec<String>,
}

fn strip_forbidden_markdown_links(
    line: &str,
    routed_tokens: &mut Vec<String>,
    notes_lines: &mut Vec<String>,
) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(lb) = rest.find('[') {
        out.push_str(&rest[..lb]);
        let after_lb = &rest[lb + 1..];
        if let Some(rb) = after_lb.find("](")
            && !after_lb[..rb].contains(['[', ']'])
        {
            let after_lp = &after_lb[rb + 2..];
            if let Some(rp) = after_lp.find(')') {
                let target = after_lp[..rp].trim();
                if target.contains("DEAD:") || target.contains("notes/") {
                    routed_tokens.push(target.to_string());
                    if target.contains("DEAD:") {
                        notes_lines.push(format!("Related dead end: `{target}`"));
                    } else {
                        notes_lines.push(format!("Origin note reference: `{target}`"));
                    }
                    rest = &after_lp[rp + 1..];
                    continue;
                }
            }
        }
        out.push('[');
        rest = after_lb;
    }
    out.push_str(rest);
    out
}

/// Pull raw `DEAD:` and `notes/` tokens out of a highlighted trail snippet strictly into unhashed
/// `## Notes` lines (never into `deps`, since `DeadEnd` cards attach outward via `targets`).
/// Lines free of forbidden tokens are preserved verbatim (keeping indentation, lists, and code).
pub fn route_snippet_for_single_card(raw_snippet: &str) -> RoutedSnippet {
    let norm = raw_snippet.replace("\r\n", "\n");
    let mut statement_lines = Vec::new();
    let mut notes_lines = Vec::new();
    let mut routed_tokens = Vec::new();

    for line in norm.lines() {
        if !contains_forbidden_hashed_token(line) {
            statement_lines.push(line.to_string());
            continue;
        }
        let indent_len = line.len() - line.trim_start_matches([' ', '\t']).len();
        let indent = &line[..indent_len];
        let body = strip_forbidden_markdown_links(
            &line[indent_len..],
            &mut routed_tokens,
            &mut notes_lines,
        );
        let mut cleaned_words: Vec<String> = Vec::new();
        for tok in body.split_whitespace() {
            let trimmed = tok.trim_matches(|c: char| {
                matches!(
                    c,
                    '(' | ')' | '[' | ']' | ',' | ';' | '.' | '`' | '"' | '\''
                )
            });
            if trimmed.contains("DEAD:") || trimmed.contains("notes/") {
                routed_tokens.push(trimmed.to_string());
                if trimmed.contains("DEAD:") {
                    notes_lines.push(format!("Related dead end: `{trimmed}`"));
                } else {
                    notes_lines.push(format!("Origin note reference: `{trimmed}`"));
                }
                // Preserve trailing sentence punctuation if a preceding word exists.
                if let Some(last_ch) = tok.chars().last()
                    && matches!(last_ch, '.' | ';' | ':' | ',')
                    && let Some(prev) = cleaned_words.last_mut()
                    && !prev.ends_with(last_ch)
                {
                    prev.push(last_ch);
                }
            } else {
                cleaned_words.push(tok.to_string());
            }
        }
        let joined = cleaned_words.join(" ");
        let joined_clean = joined.trim();
        if contains_forbidden_hashed_token(joined_clean) {
            routed_tokens.push(line.trim().to_string());
            notes_lines.push(format!("Routed note reference: {}", line.trim()));
        } else if !joined_clean.is_empty() {
            statement_lines.push(format!("{indent}{joined_clean}"));
        }
    }

    RoutedSnippet {
        statement: demote_h2_outside_fences(statement_lines.join("\n").trim_matches('\n')),
        notes_lines,
        routed_tokens,
    }
}

/// Stamp `↳ On Board: [[slug]]` directly beneath `line_end` (1-based line number) if supplied and
/// in range, otherwise append cleanly to EOF. Idempotent if the exact marker already exists.
pub fn insert_trail_backlink(raw_trail: &str, slug: &str, line_end: Option<usize>) -> String {
    let marker = format!("↳ On Board: [[{slug}]]");
    if raw_trail.contains(&marker) {
        return raw_trail.to_string();
    }
    let norm = raw_trail.replace("\r\n", "\n");
    if let Some(target_line) = line_end
        && target_line >= 1
    {
        let mut lines: Vec<&str> = norm.lines().collect();
        if target_line <= lines.len() {
            lines.insert(target_line, "");
            lines.insert(target_line + 1, &marker);
            let mut joined = lines.join("\n");
            joined.push('\n');
            return joined;
        }
    }
    if norm.ends_with('\n') || norm.is_empty() {
        format!("{norm}\n{marker}\n")
    } else {
        format!("{norm}\n\n{marker}\n")
    }
}
