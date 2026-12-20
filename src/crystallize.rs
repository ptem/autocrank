//! Pure domain logic for Research Lab trails, figure revision snapshots, and atomic
//! crystallization of exploratory notes into formal Merkle-verified cards and checks.
//!
//! Kept strictly as a DAG sink outside the core workspace/merkle/referee SCC: only `cli` and
//! `web` import `crystallize`.

use crate::git::ensure_git_info_exclude_entry;
use crate::merkle::{
    CardKey, compute_card_statement_hash, evaluate_workspace, find_cycle_nodes, sha256_bytes,
};
use crate::model::{
    CardKind, CardPriority, CheckKind, CheckSpec, ClaimDoc, ClaimFrontmatter, Lifecycle,
    ThreadStatus, default_runners, strip_frontmatter_block,
};
use crate::referee::MAX_INLINED_CHECK_BYTES;
use crate::workspace::{
    CardLinkField, FenceState, Workspace, atomic_write_bytes, demote_h2_outside_fences,
    is_h2_heading, is_valid_slug, match_h2_keyword, parse_claim_file, read_evidence_strict,
    safe_join, sanitize_flat_note_name, serialize_toml_frontmatter, slugify,
    split_body_sections_for_kind, unique_slug_in, write_new_file_exclusive,
};
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

pub const CRYSTALLIZE_SCHEMA_VERSION: u32 = 1;
const MAX_FIG_REVS_PER_FILE: usize = 20;
const MAX_FIG_REVS_TOTAL_BYTES: u64 = 50 * 1024 * 1024;
const MAX_SEED_BYTES: usize = 64 * 1024;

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
    if let Ok(Some((fm_str, body, _))) = strip_frontmatter_block(&norm)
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
    let (mut tbl, body) = match strip_frontmatter_block(&norm) {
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
    let notes_dir = root.join("threads").join(thread).join("notes");
    fs::create_dir_all(&notes_dir)?;
    let src_path = safe_join(&notes_dir, &src_name)?;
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
    let trail_path = notes_dir.join(&trail_file);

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

/// Pull raw `DEAD:` and `notes/` tokens out of a highlighted trail snippet strictly into unhashed
/// `## Notes` lines (never into `deps`, since `DeadEnd` cards attach outward via `targets`).
pub fn route_snippet_for_single_card(raw_snippet: &str) -> RoutedSnippet {
    let norm = raw_snippet.replace("\r\n", "\n");
    let mut statement_lines = Vec::new();
    let mut notes_lines = Vec::new();
    let mut routed_tokens = Vec::new();

    for line in norm.lines() {
        let mut cleaned_words = Vec::new();
        for tok in line.split_whitespace() {
            let trimmed = tok.trim_matches(|c: char| {
                matches!(
                    c,
                    '(' | ')' | '[' | ']' | ',' | ';' | '.' | '`' | '"' | '\''
                )
            });
            if trimmed.contains("DEAD:") {
                routed_tokens.push(trimmed.to_string());
                notes_lines.push(format!("Related dead end: `{trimmed}`"));
            } else if trimmed.contains("notes/") {
                routed_tokens.push(trimmed.to_string());
                notes_lines.push(format!("Origin note reference: `{trimmed}`"));
            } else {
                cleaned_words.push(tok);
            }
        }
        let joined = cleaned_words.join(" ");
        if contains_forbidden_hashed_token(&joined) {
            routed_tokens.push(line.trim().to_string());
            notes_lines.push(format!("Routed note reference: {}", line.trim()));
        } else if !joined.trim().is_empty() || line.trim().is_empty() {
            statement_lines.push(joined);
        }
    }

    RoutedSnippet {
        statement: demote_h2_outside_fences(statement_lines.join("\n").trim()),
        notes_lines,
        routed_tokens,
    }
}

// ---------- Plan & Receipt Schema ----------

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PlanPreconditions {
    #[serde(default)]
    pub source_scripts: BTreeMap<String, String>,
    #[serde(default)]
    pub existing_cards: BTreeMap<String, String>,
    #[serde(default)]
    pub absent_paths: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum CrystallizeRow {
    CreateNew {
        slug: String,
        title: String,
        #[serde(default)]
        kind: CardKind,
        statement: String,
        #[serde(default)]
        proof: String,
        #[serde(default)]
        notes: String,
        #[serde(default)]
        deps: Vec<String>,
        #[serde(default)]
        targets: Vec<String>,
        #[serde(default)]
        sources: Vec<String>,
        #[serde(default)]
        conventions: Vec<String>,
        #[serde(default)]
        line_end: Option<usize>,
    },
    UpdateProof {
        slug: String,
        proof: String,
    },
    LinkExisting {
        slug: String,
        field: String,
        target: String,
    },
    AttachCheck {
        target_slug: String,
        source_script: String,
        dest_name: String,
        check_id: String,
        #[serde(default = "default_sanity_check_kind")]
        kind: CheckKind,
        #[serde(default)]
        description: String,
    },
}

fn default_sanity_check_kind() -> CheckKind {
    CheckKind::Sanity
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrystallizeDraft {
    pub thread: String,
    pub trail_file: String,
    #[serde(default)]
    pub triage_ref: Option<String>,
    pub rows: Vec<CrystallizeRow>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrystallizePlan {
    pub schema: u32,
    pub thread: String,
    pub trail_file: String,
    pub trail_sha256: String,
    #[serde(default)]
    pub preconditions: PlanPreconditions,
    #[serde(default)]
    pub triage_ref: Option<String>,
    pub rows: Vec<CrystallizeRow>,
}

#[derive(Debug, Clone, Default)]
pub struct CrystallizeOpts {
    /// Strictly true ONLY from explicit human confirmation in the web modal (never a CLI bypass).
    pub allow_human_suspect_override: bool,
    /// Optional unsaved trail editor buffer applied atomically ONLY after preconditions pass.
    pub trail_buffer_override: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrystallizeRowPreview {
    pub index: usize,
    pub action: String,
    pub target: String,
    pub blockers: Vec<String>,
    pub warnings: Vec<String>,
    pub stale_downstream: Vec<String>,
    pub diff_preview: String,
    pub needs_triage_confirm: bool,
    pub is_sanity_probe: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrystallizePreview {
    pub thread: String,
    pub trail_file: String,
    pub stale_preconditions: Vec<String>,
    pub blockers: Vec<String>,
    pub triage_ref_valid: bool,
    pub rows: Vec<CrystallizeRowPreview>,
}

impl CrystallizePreview {
    pub fn has_blockers(&self) -> bool {
        !self.stale_preconditions.is_empty()
            || !self.blockers.is_empty()
            || self.rows.iter().any(|r| !r.blockers.is_empty())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CrystallizeReceipt {
    pub thread: String,
    pub trail_file: String,
    pub updated_trail_raw: String,
    pub updated_trail_sha256: String,
    pub created_cards: Vec<String>,
    pub updated_cards: Vec<String>,
    pub attached_checks: Vec<AttachedCheckReceipt>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AttachedCheckReceipt {
    pub card: String,
    pub check_id: String,
    pub dest_path: String,
    pub kind: CheckKind,
    pub independent_snapshot: bool,
    pub needs_adversarial_falsification: bool,
}

// ---------- Staged plan storage under `.autocrank/lab/crystallize/` ----------

fn ensure_lab_dir_untracked(ws_root: &Path) -> Result<PathBuf> {
    let rel = ".autocrank/lab";
    let tracked = std::process::Command::new("git")
        .args(["ls-files", "--error-unmatch", rel])
        .current_dir(ws_root)
        .output()
        .is_ok_and(|o| o.status.success());
    if tracked {
        bail!("refusing to write runtime state: `{rel}` is tracked by git; untrack it first");
    }
    ensure_git_info_exclude_entry(ws_root, ".autocrank/");
    let dir = ws_root.join(rel);
    fs::create_dir_all(&dir)?;
    Ok(dir)
}

pub fn staged_plan_path(ws_root: &Path, thread: &str, trail_file: &str) -> Result<PathBuf> {
    if !is_valid_slug(thread) {
        bail!("invalid thread slug `{thread}`");
    }
    let safe_trail = sanitize_flat_note_name(trail_file)?;
    let stem = slugify(
        Path::new(&safe_trail)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(&safe_trail),
    );
    Ok(ws_root
        .join(".autocrank/lab/crystallize")
        .join(format!("{thread}--{stem}.json")))
}

pub fn save_staged_plan(ws_root: &Path, plan: &CrystallizePlan) -> Result<PathBuf> {
    let lab_dir = ensure_lab_dir_untracked(ws_root)?;
    fs::create_dir_all(lab_dir.join("crystallize"))?;
    let path = staged_plan_path(ws_root, &plan.thread, &plan.trail_file)?;
    let json = serde_json::to_vec_pretty(plan)?;
    atomic_write_bytes(&path, &json)?;
    Ok(path)
}

pub fn load_staged_plan(
    ws_root: &Path,
    thread: &str,
    trail_file: &str,
) -> Result<Option<CrystallizePlan>> {
    let path = staged_plan_path(ws_root, thread, trail_file)?;
    if !path.is_file() {
        return Ok(None);
    }
    let raw = fs::read_to_string(&path)
        .with_context(|| format!("failed to read staged plan {}", path.display()))?;
    let plan: CrystallizePlan = serde_json::from_str(&raw)
        .with_context(|| format!("invalid staged plan JSON {}", path.display()))?;
    if plan.schema != CRYSTALLIZE_SCHEMA_VERSION {
        bail!("unsupported CrystallizePlan schema version {}", plan.schema);
    }
    Ok(Some(plan))
}

pub fn dismiss_staged_plan(ws_root: &Path, thread: &str, trail_file: &str) -> Result<bool> {
    let path = staged_plan_path(ws_root, thread, trail_file)?;
    if path.is_file() {
        fs::remove_file(&path)?;
        return Ok(true);
    }
    Ok(false)
}

/// Build a `CrystallizePlan` from a draft by automatically computing SHA-256 preconditions for
/// the trail, referenced `notes/scripts/*` files, existing cards, and new absent paths.
pub fn stage_plan_from_draft(ws: &Workspace, draft: CrystallizeDraft) -> Result<CrystallizePlan> {
    let td = ws
        .threads
        .get(&draft.thread)
        .ok_or_else(|| anyhow!("unknown thread `{}`", draft.thread))?;
    let trail_name = sanitize_flat_note_name(&draft.trail_file)?;
    let trail_path = safe_join(&td.dir.join("notes"), &trail_name)?;
    if !trail_path.is_file() {
        bail!("trail note `notes/{trail_name}` not found");
    }
    let trail_sha256 = sha256_bytes(&fs::read(&trail_path)?);
    let mut pre = PlanPreconditions::default();

    for row in &draft.rows {
        match row {
            CrystallizeRow::CreateNew { slug, .. } => {
                if !is_valid_slug(slug) {
                    bail!("invalid card slug `{slug}`");
                }
                pre.absent_paths.push(format!("cards/{slug}.md"));
            }
            CrystallizeRow::UpdateProof { slug, .. }
            | CrystallizeRow::LinkExisting { slug, .. } => {
                let card_path = td.dir.join("cards").join(format!("{slug}.md"));
                if card_path.is_file() {
                    pre.existing_cards
                        .insert(slug.clone(), sha256_bytes(&fs::read(&card_path)?));
                }
            }
            CrystallizeRow::AttachCheck {
                target_slug,
                source_script,
                dest_name,
                ..
            } => {
                let card_path = td.dir.join("cards").join(format!("{target_slug}.md"));
                if card_path.is_file() {
                    pre.existing_cards
                        .insert(target_slug.clone(), sha256_bytes(&fs::read(&card_path)?));
                }
                let script_path = resolve_script_source(&td.dir, source_script)?;
                pre.source_scripts.insert(
                    source_script.clone(),
                    sha256_bytes(&fs::read(&script_path)?),
                );
                let safe_dest = sanitize_flat_note_name(dest_name)?;
                pre.absent_paths.push(format!("checks/{safe_dest}"));
            }
        }
    }
    pre.absent_paths.sort();
    pre.absent_paths.dedup();

    Ok(CrystallizePlan {
        schema: CRYSTALLIZE_SCHEMA_VERSION,
        thread: draft.thread,
        trail_file: trail_name,
        trail_sha256,
        preconditions: pre,
        triage_ref: draft.triage_ref,
        rows: draft.rows,
    })
}

// ---------- Validation, Simulation & Atomic Apply ----------

struct SimulatedWrites {
    preview: CrystallizePreview,
    file_writes: Vec<(PathBuf, Vec<u8>, bool)>, // (path, bytes, is_new)
    created_cards: Vec<String>,
    updated_cards: Vec<String>,
    attached_checks: Vec<AttachedCheckReceipt>,
    updated_trail_raw: String,
    updated_trail_sha256: String,
}

pub fn preview_plan(
    ws: &Workspace,
    plan: &CrystallizePlan,
    opts: CrystallizeOpts,
) -> Result<CrystallizePreview> {
    Ok(simulate_plan(ws, plan, opts)?.preview)
}

pub fn apply_plan(
    ws: &Workspace,
    plan: &CrystallizePlan,
    opts: CrystallizeOpts,
) -> Result<CrystallizeReceipt> {
    let sim = simulate_plan(ws, plan, opts)?;
    if sim.preview.has_blockers() {
        let mut msgs = Vec::new();
        msgs.extend(sim.preview.stale_preconditions.clone());
        msgs.extend(sim.preview.blockers.clone());
        for r in &sim.preview.rows {
            for b in &r.blockers {
                msgs.push(format!("[{}] {b}", r.target));
            }
        }
        bail!("crystallize blocked: {}", msgs.join("; "));
    }

    commit_writes_atomically(&sim.file_writes)?;
    Ok(CrystallizeReceipt {
        thread: plan.thread.clone(),
        trail_file: plan.trail_file.clone(),
        updated_trail_raw: sim.updated_trail_raw,
        updated_trail_sha256: sim.updated_trail_sha256,
        created_cards: sim.created_cards,
        updated_cards: sim.updated_cards,
        attached_checks: sim.attached_checks,
    })
}

fn commit_writes_atomically(writes: &[(PathBuf, Vec<u8>, bool)]) -> Result<()> {
    let mut created: Vec<PathBuf> = Vec::new();
    let mut backups: Vec<(PathBuf, Vec<u8>)> = Vec::new();

    for (path, bytes, is_new) in writes {
        if let Some(parent) = path.parent()
            && let Err(e) = fs::create_dir_all(parent)
        {
            rollback_writes(&created, &backups);
            return Err(e.into());
        }
        if *is_new {
            if let Err(e) = write_new_file_exclusive(path, bytes) {
                rollback_writes(&created, &backups);
                return Err(e);
            }
            created.push(path.clone());
        } else {
            let old = match fs::read(path) {
                Ok(b) => b,
                Err(e) => {
                    rollback_writes(&created, &backups);
                    return Err(e.into());
                }
            };
            backups.push((path.clone(), old));
            if let Err(e) = atomic_write_bytes(path, bytes) {
                rollback_writes(&created, &backups);
                return Err(e);
            }
        }
    }
    Ok(())
}

fn rollback_writes(created: &[PathBuf], backups: &[(PathBuf, Vec<u8>)]) {
    for p in created.iter().rev() {
        let _ = fs::remove_file(p);
    }
    for (p, old) in backups.iter().rev() {
        let _ = atomic_write_bytes(p, old);
    }
}

fn check_preconditions(
    td_dir: &Path,
    plan: &CrystallizePlan,
    trail_path: &Path,
) -> (Vec<String>, String) {
    let mut stale = Vec::new();
    let trail_raw = match fs::read(trail_path) {
        Ok(bytes) => {
            if sha256_bytes(&bytes) != plan.trail_sha256 {
                stale.push(format!(
                    "trail `notes/{}` changed on disk since staging",
                    plan.trail_file
                ));
            }
            String::from_utf8_lossy(&bytes).replace("\r\n", "\n")
        }
        Err(_) => {
            stale.push(format!("trail `notes/{}` missing on disk", plan.trail_file));
            String::new()
        }
    };

    for (slug, want_sha) in &plan.preconditions.existing_cards {
        let p = td_dir.join("cards").join(format!("{slug}.md"));
        match fs::read(&p) {
            Ok(b) if sha256_bytes(&b) == *want_sha => {}
            _ => stale.push(format!("card `{slug}` changed on disk since staging")),
        }
    }
    for (rel, want_sha) in &plan.preconditions.source_scripts {
        match resolve_script_source(td_dir, rel).and_then(|p| Ok(fs::read(p)?)) {
            Ok(b) if sha256_bytes(&b) == *want_sha => {}
            _ => stale.push(format!("script `{rel}` changed on disk since staging")),
        }
    }
    for rel in &plan.preconditions.absent_paths {
        if let Ok(p) = safe_join(td_dir, rel)
            && p.exists()
        {
            stale.push(format!("target path `{rel}` already exists on disk"));
        }
    }
    (stale, trail_raw)
}

fn simulate_plan(
    ws: &Workspace,
    plan: &CrystallizePlan,
    opts: CrystallizeOpts,
) -> Result<SimulatedWrites> {
    if plan.schema != CRYSTALLIZE_SCHEMA_VERSION {
        bail!("unsupported CrystallizePlan schema {}", plan.schema);
    }
    let td = ws
        .threads
        .get(&plan.thread)
        .ok_or_else(|| anyhow!("unknown thread `{}`", plan.thread))?;
    let trail_name = sanitize_flat_note_name(&plan.trail_file)?;
    let trail_path = safe_join(&td.dir.join("notes"), &trail_name)?;
    let (stale_preconditions, disk_trail_raw) = check_preconditions(&td.dir, plan, &trail_path);
    let mut trail_raw = opts
        .trail_buffer_override
        .as_deref()
        .map(|b| b.replace("\r\n", "\n"))
        .unwrap_or(disk_trail_raw);

    let mut global_blockers = Vec::new();
    if td.config.status == ThreadStatus::Settled {
        global_blockers.push(format!(
            "thread `{}` is settled; reopen it before crystallizing",
            plan.thread
        ));
    }

    let triage_ref_valid = verify_triage_ref(&td.dir, plan.triage_ref.as_deref());
    let mut ws_clone = ws.clone();
    let eval_before = evaluate_workspace(ws);
    let mut card_buffers: BTreeMap<String, (String, bool)> = BTreeMap::new();
    let mut check_copies: Vec<(PathBuf, Vec<u8>)> = Vec::new();
    let mut row_previews = Vec::new();
    let mut created_cards = Vec::new();
    let mut updated_cards = Vec::new();
    let mut attached_checks = Vec::new();
    let mut backlinks: Vec<(String, Option<usize>)> = Vec::new();

    for (idx, row) in plan.rows.iter().enumerate() {
        let mut ctx = RowSimCtx {
            ws_orig: ws,
            ws_clone: &mut ws_clone,
            thread: &plan.thread,
            trail_name: &trail_name,
            triage_ref_valid,
            opts: opts.clone(),
            card_buffers: &mut card_buffers,
            check_copies: &mut check_copies,
            created_cards: &mut created_cards,
            updated_cards: &mut updated_cards,
            attached_checks: &mut attached_checks,
            backlinks: &mut backlinks,
        };
        row_previews.push(simulate_row(idx, row, &mut ctx));
    }

    // Whole-graph checks after applying all rows to `ws_clone`.
    let cycles = find_cycle_nodes(&ws_clone);
    for ck in &cycles {
        if ck.thread == plan.thread {
            global_blockers.push(format!(
                "dependency cycle involving `{}/{}`",
                ck.thread, ck.card
            ));
        }
    }
    let pre_audited_cycles = collect_thread_audited_excerpt_cycles(ws, &plan.thread);
    let post_audited_cycles = collect_thread_audited_excerpt_cycles(&ws_clone, &plan.thread);
    for (slug, audited) in post_audited_cycles {
        if !pre_audited_cycles.contains(&(slug.clone(), audited.clone())) {
            let msg = format!(
                "indirect circular `audited_excerpt` cycle on `{slug}` involving `{audited}`"
            );
            if !global_blockers.contains(&msg) {
                global_blockers.push(msg);
            }
        }
    }
    let eval_after = evaluate_workspace(&ws_clone);
    populate_downstream_staleness(
        ws,
        &eval_before,
        &eval_after,
        &plan.thread,
        &mut row_previews,
    );

    // Stamp canonical `↳ On Board: [[slug]]` backlinks bottom-to-top so earlier insertions never
    // shift line_end offsets of later rows.
    let mut indexed_backlinks: Vec<(usize, String, Option<usize>)> = backlinks
        .into_iter()
        .enumerate()
        .map(|(i, (s, l))| (i, s, l))
        .collect();
    indexed_backlinks.sort_by(|a, b| match (a.2, b.2) {
        (Some(la), Some(lb)) => lb.cmp(&la).then(a.0.cmp(&b.0)),
        (Some(_), None) => std::cmp::Ordering::Less,
        (None, Some(_)) => std::cmp::Ordering::Greater,
        (None, None) => a.0.cmp(&b.0),
    });
    for (_, slug, line_end) in indexed_backlinks {
        trail_raw = insert_trail_backlink(&trail_raw, &slug, line_end);
    }
    let updated_trail_sha256 = sha256_bytes(trail_raw.as_bytes());

    let mut file_writes: Vec<(PathBuf, Vec<u8>, bool)> = Vec::new();
    for (p, bytes) in check_copies {
        file_writes.push((p, bytes, true));
    }
    for (slug, (raw, is_new)) in card_buffers {
        let path = td.dir.join("cards").join(format!("{slug}.md"));
        file_writes.push((path, raw.into_bytes(), is_new));
    }
    if trail_path.is_file() {
        file_writes.push((trail_path, trail_raw.as_bytes().to_vec(), false));
    }

    Ok(SimulatedWrites {
        preview: CrystallizePreview {
            thread: plan.thread.clone(),
            trail_file: trail_name,
            stale_preconditions,
            blockers: global_blockers,
            triage_ref_valid,
            rows: row_previews,
        },
        file_writes,
        created_cards,
        updated_cards,
        attached_checks,
        updated_trail_raw: trail_raw,
        updated_trail_sha256,
    })
}

struct RowSimCtx<'a> {
    ws_orig: &'a Workspace,
    ws_clone: &'a mut Workspace,
    thread: &'a str,
    trail_name: &'a str,
    triage_ref_valid: bool,
    opts: CrystallizeOpts,
    card_buffers: &'a mut BTreeMap<String, (String, bool)>,
    check_copies: &'a mut Vec<(PathBuf, Vec<u8>)>,
    created_cards: &'a mut Vec<String>,
    updated_cards: &'a mut Vec<String>,
    attached_checks: &'a mut Vec<AttachedCheckReceipt>,
    backlinks: &'a mut Vec<(String, Option<usize>)>,
}

fn simulate_row(
    index: usize,
    row: &CrystallizeRow,
    ctx: &mut RowSimCtx<'_>,
) -> CrystallizeRowPreview {
    match row {
        CrystallizeRow::CreateNew {
            slug,
            title,
            kind,
            statement,
            proof,
            notes,
            deps,
            targets,
            sources,
            conventions,
            line_end,
        } => simulate_create_new(
            index,
            CreateNewArgs {
                slug,
                title,
                kind: *kind,
                statement,
                proof,
                notes,
                deps,
                targets,
                sources,
                conventions,
                line_end: *line_end,
            },
            ctx,
        ),
        CrystallizeRow::UpdateProof { slug, proof } => {
            simulate_update_proof(index, slug, proof, ctx)
        }
        CrystallizeRow::LinkExisting {
            slug,
            field,
            target,
        } => simulate_link_existing(index, slug, field, target, ctx),
        CrystallizeRow::AttachCheck {
            target_slug,
            source_script,
            dest_name,
            check_id,
            kind,
            description,
        } => simulate_attach_check(
            index,
            AttachCheckArgs {
                target_slug,
                source_script,
                dest_name,
                check_id,
                kind: *kind,
                description,
            },
            ctx,
        ),
    }
}

struct CreateNewArgs<'a> {
    slug: &'a str,
    title: &'a str,
    kind: CardKind,
    statement: &'a str,
    proof: &'a str,
    notes: &'a str,
    deps: &'a [String],
    targets: &'a [String],
    sources: &'a [String],
    conventions: &'a [String],
    line_end: Option<usize>,
}

fn simulate_create_new(
    index: usize,
    args: CreateNewArgs<'_>,
    ctx: &mut RowSimCtx<'_>,
) -> CrystallizeRowPreview {
    let mut blockers = Vec::new();
    let warnings = Vec::new();
    if !is_valid_slug(args.slug) {
        blockers.push(format!("invalid slug `{}`", args.slug));
    }
    if args.title.trim().is_empty() {
        blockers.push("card title cannot be empty".to_string());
    }
    if args.statement.len() > MAX_SEED_BYTES {
        blockers.push("statement exceeds 64 KB limit".to_string());
    }
    if ctx.ws_clone.card(ctx.thread, args.slug).is_some() {
        blockers.push(format!(
            "card `{}/{}` already exists",
            ctx.thread, args.slug
        ));
    }

    let fm = ClaimFrontmatter {
        title: args.title.trim().to_string(),
        kind: args.kind,
        lifecycle: Lifecycle::Active,
        priority: CardPriority::Normal,
        superseded_by: None,
        deps: args.deps.to_vec(),
        targets: if args.kind == CardKind::DeadEnd {
            args.targets.to_vec()
        } else {
            Vec::new()
        },
        revisit_when: None,
        conventions: args.conventions.to_vec(),
        sources: args.sources.to_vec(),
        audited_excerpt: None,
        proof_file: None,
        pdf_file: None,
        lean_file: None,
        lean_decls: Vec::new(),
        checks: Vec::new(),
    };

    let raw =
        match render_new_card_markdown(&fm, args.statement, args.proof, args.notes, ctx.trail_name)
        {
            Ok(s) => s,
            Err(e) => {
                blockers.push(e.to_string());
                String::new()
            }
        };

    if !raw.is_empty() {
        validate_rendered_card_invariants(
            ctx.ws_clone,
            ctx.thread,
            args.slug,
            &raw,
            &ctx.opts,
            &mut blockers,
        );
        if blockers.is_empty()
            && let Ok(doc) = parse_claim_file(&raw)
        {
            if let Some(td) = ctx.ws_clone.threads.get_mut(ctx.thread) {
                td.claims.insert(args.slug.to_string(), doc);
            }
            ctx.card_buffers
                .insert(args.slug.to_string(), (raw.clone(), true));
            ctx.created_cards.push(args.slug.to_string());
            ctx.backlinks.push((args.slug.to_string(), args.line_end));
        }
    }

    CrystallizeRowPreview {
        index,
        action: "create_new".to_string(),
        target: args.slug.to_string(),
        blockers,
        warnings,
        stale_downstream: Vec::new(),
        diff_preview: format_new_file_diff(&format!("cards/{}.md", args.slug), &raw),
        needs_triage_confirm: args.kind == CardKind::Claim && !ctx.triage_ref_valid,
        is_sanity_probe: false,
    }
}

fn simulate_update_proof(
    index: usize,
    slug: &str,
    proof: &str,
    ctx: &mut RowSimCtx<'_>,
) -> CrystallizeRowPreview {
    let mut blockers = Vec::new();
    let Some(existing) = ctx.ws_clone.card(ctx.thread, slug).cloned() else {
        blockers.push(format!("card `{}/{slug}` does not exist", ctx.thread));
        return empty_row_preview(index, "update_proof", slug, blockers);
    };
    if existing.frontmatter.proof_file.is_some() {
        blockers.push(format!(
            "card `{slug}` uses external `proof_file`; edit the `.tex` file directly to avoid split-brain proofs"
        ));
    }
    if matches!(
        existing.frontmatter.kind,
        CardKind::Definition | CardKind::Example
    ) {
        blockers.push(format!(
            "cannot run `update_proof` on {} card `{slug}` (no proof section)",
            existing.frontmatter.kind.label()
        ));
    }
    let heading = if existing.frontmatter.kind == CardKind::DeadEnd {
        "Obstruction"
    } else {
        "Proof"
    };
    let updated_body = replace_or_insert_proof_section(&existing.body, heading, proof);
    let raw = match serialize_toml_frontmatter(&existing.frontmatter, &updated_body) {
        Ok(s) => s,
        Err(e) => {
            blockers.push(e.to_string());
            return empty_row_preview(index, "update_proof", slug, blockers);
        }
    };
    validate_rendered_card_invariants(
        ctx.ws_clone,
        ctx.thread,
        slug,
        &raw,
        &ctx.opts,
        &mut blockers,
    );
    if blockers.is_empty()
        && let Ok(doc) = parse_claim_file(&raw)
    {
        if let Some(td) = ctx.ws_clone.threads.get_mut(ctx.thread) {
            td.claims.insert(slug.to_string(), doc);
        }
        let is_new = ctx.card_buffers.get(slug).is_some_and(|(_, n)| *n);
        ctx.card_buffers
            .insert(slug.to_string(), (raw.clone(), is_new));
        if !ctx.updated_cards.iter().any(|s| s == slug)
            && !ctx.created_cards.iter().any(|s| s == slug)
        {
            ctx.updated_cards.push(slug.to_string());
        }
    }
    CrystallizeRowPreview {
        index,
        action: "update_proof".to_string(),
        target: slug.to_string(),
        blockers,
        warnings: Vec::new(),
        stale_downstream: Vec::new(),
        diff_preview: format_update_diff(&format!("cards/{slug}.md"), &existing.raw_text, &raw),
        needs_triage_confirm: false,
        is_sanity_probe: false,
    }
}

fn simulate_link_existing(
    index: usize,
    slug: &str,
    field_raw: &str,
    target: &str,
    ctx: &mut RowSimCtx<'_>,
) -> CrystallizeRowPreview {
    let mut blockers = Vec::new();
    let field = match CardLinkField::parse(field_raw) {
        Ok(f) => f,
        Err(e) => {
            blockers.push(e.to_string());
            return empty_row_preview(index, "link_existing", slug, blockers);
        }
    };
    let Some(existing) = ctx.ws_clone.card(ctx.thread, slug).cloned() else {
        blockers.push(format!("card `{}/{slug}` does not exist", ctx.thread));
        return empty_row_preview(index, "link_existing", slug, blockers);
    };
    check_statement_lock_for_link(ctx, slug, &existing, field, target, &mut blockers);

    let mut fm = existing.frontmatter.clone();
    let trimmed = target.trim().to_string();
    match field {
        CardLinkField::Deps => push_unique(&mut fm.deps, trimmed),
        CardLinkField::Targets => {
            if fm.kind != CardKind::DeadEnd {
                blockers.push("`targets` is only valid on `dead_end` cards".to_string());
            } else {
                push_unique(&mut fm.targets, trimmed);
            }
        }
        CardLinkField::Sources => push_unique(&mut fm.sources, trimmed),
        CardLinkField::Conventions => push_unique(&mut fm.conventions, trimmed),
        CardLinkField::LeanFile | CardLinkField::LeanDecls => {
            blockers.push("Lean links are edited via `autocrank link` or card view".to_string());
        }
    }

    let raw = match serialize_toml_frontmatter(&fm, &existing.body) {
        Ok(s) => s,
        Err(e) => {
            blockers.push(e.to_string());
            return empty_row_preview(index, "link_existing", slug, blockers);
        }
    };
    validate_rendered_card_invariants(
        ctx.ws_clone,
        ctx.thread,
        slug,
        &raw,
        &ctx.opts,
        &mut blockers,
    );
    if blockers.is_empty()
        && let Ok(doc) = parse_claim_file(&raw)
    {
        if let Some(td) = ctx.ws_clone.threads.get_mut(ctx.thread) {
            td.claims.insert(slug.to_string(), doc);
        }
        let is_new = ctx.card_buffers.get(slug).is_some_and(|(_, n)| *n);
        ctx.card_buffers
            .insert(slug.to_string(), (raw.clone(), is_new));
        if !ctx.updated_cards.iter().any(|s| s == slug)
            && !ctx.created_cards.iter().any(|s| s == slug)
        {
            ctx.updated_cards.push(slug.to_string());
        }
    }

    CrystallizeRowPreview {
        index,
        action: "link_existing".to_string(),
        target: slug.to_string(),
        blockers,
        warnings: Vec::new(),
        stale_downstream: Vec::new(),
        diff_preview: format_update_diff(&format!("cards/{slug}.md"), &existing.raw_text, &raw),
        needs_triage_confirm: false,
        is_sanity_probe: false,
    }
}

struct AttachCheckArgs<'a> {
    target_slug: &'a str,
    source_script: &'a str,
    dest_name: &'a str,
    check_id: &'a str,
    kind: CheckKind,
    description: &'a str,
}

fn simulate_attach_check(
    index: usize,
    args: AttachCheckArgs<'_>,
    ctx: &mut RowSimCtx<'_>,
) -> CrystallizeRowPreview {
    let target_slug = args.target_slug;
    let source_script = args.source_script;
    let dest_name = args.dest_name;
    let check_id = args.check_id;
    let kind = args.kind;
    let description = args.description;
    let mut blockers = Vec::new();
    let mut warnings = Vec::new();
    let Some(existing) = ctx.ws_clone.card(ctx.thread, target_slug).cloned() else {
        blockers.push(format!(
            "target card `{}/{target_slug}` does not exist",
            ctx.thread
        ));
        return empty_row_preview(index, "attach_check", target_slug, blockers);
    };
    let Some(td_dir) = ctx.ws_orig.threads.get(ctx.thread).map(|t| t.dir.clone()) else {
        blockers.push(format!("unknown thread `{}`", ctx.thread));
        return empty_row_preview(index, "attach_check", target_slug, blockers);
    };

    let safe_dest = match sanitize_flat_note_name(dest_name) {
        Ok(d) => d,
        Err(e) => {
            blockers.push(e.to_string());
            return empty_row_preview(index, "attach_check", target_slug, blockers);
        }
    };
    let dest_rel = format!("checks/{safe_dest}");
    let dest_abs = td_dir.join(&dest_rel);
    if dest_abs.exists() || ctx.check_copies.iter().any(|(p, _)| p == &dest_abs) {
        blockers.push(format!("destination check `{dest_rel}` already exists"));
    }
    if check_id.trim().is_empty()
        || existing
            .frontmatter
            .checks
            .iter()
            .any(|c| c.id == check_id.trim())
    {
        blockers.push(format!(
            "check id `{check_id}` is empty or already bound on `{target_slug}`"
        ));
    }

    let ext = Path::new(&safe_dest)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_default();
    let runners = effective_runners(ctx.ws_orig);
    if !runners.contains_key(&ext) {
        blockers.push(format!(
            "unsupported check script extension `.{ext}` (not configured in project runners)"
        ));
    }

    let script_bytes = match validate_source_script_for_graduation(&td_dir, source_script) {
        Ok(b) => b,
        Err(e) => {
            blockers.push(e.to_string());
            Vec::new()
        }
    };

    if kind == CheckKind::Sanity {
        warnings.push("Graduated as `sanity` probe (independent snapshot copy); still needs an adversarial `falsification` check.".to_string());
    }

    let mut fm = existing.frontmatter.clone();
    fm.checks.push(CheckSpec {
        id: check_id.trim().to_string(),
        kind,
        path: dest_rel.clone(),
        runner: None,
        target: None,
        module: None,
        fresh_checker: false,
        description: if description.trim().is_empty() {
            format!("Independent snapshot copied from {source_script}")
        } else {
            description.trim().to_string()
        },
    });
    let raw = match serialize_toml_frontmatter(&fm, &existing.body) {
        Ok(s) => s,
        Err(e) => {
            blockers.push(e.to_string());
            return empty_row_preview(index, "attach_check", target_slug, blockers);
        }
    };

    if blockers.is_empty()
        && let Ok(doc) = parse_claim_file(&raw)
    {
        if let Some(td) = ctx.ws_clone.threads.get_mut(ctx.thread) {
            td.claims.insert(target_slug.to_string(), doc);
        }
        ctx.check_copies.push((dest_abs, script_bytes.clone()));
        let is_new = ctx.card_buffers.get(target_slug).is_some_and(|(_, n)| *n);
        ctx.card_buffers
            .insert(target_slug.to_string(), (raw.clone(), is_new));
        ctx.attached_checks.push(AttachedCheckReceipt {
            card: target_slug.to_string(),
            check_id: check_id.trim().to_string(),
            dest_path: dest_rel.clone(),
            kind,
            independent_snapshot: true,
            needs_adversarial_falsification: kind == CheckKind::Sanity,
        });
    }

    let script_preview = String::from_utf8_lossy(&script_bytes);
    CrystallizeRowPreview {
        index,
        action: "attach_check".to_string(),
        target: format!("{target_slug} <- {dest_rel}"),
        blockers,
        warnings,
        stale_downstream: Vec::new(),
        diff_preview: format!(
            "{}\n\n{}",
            format_new_file_diff(&dest_rel, &script_preview),
            format_update_diff(&format!("cards/{target_slug}.md"), &existing.raw_text, &raw)
        ),
        needs_triage_confirm: false,
        is_sanity_probe: kind == CheckKind::Sanity,
    }
}

// ---------- Invariant & helper implementations ----------

fn empty_row_preview(
    index: usize,
    action: &str,
    target: &str,
    blockers: Vec<String>,
) -> CrystallizeRowPreview {
    CrystallizeRowPreview {
        index,
        action: action.to_string(),
        target: target.to_string(),
        blockers,
        warnings: Vec::new(),
        stale_downstream: Vec::new(),
        diff_preview: String::new(),
        needs_triage_confirm: false,
        is_sanity_probe: false,
    }
}

fn push_unique(vec: &mut Vec<String>, item: String) {
    if !item.is_empty() && !vec.iter().any(|x| x == &item) {
        vec.push(item);
    }
}

fn effective_runners(ws: &Workspace) -> BTreeMap<String, Vec<String>> {
    let mut map = default_runners();
    for (k, v) in &ws.config.runners {
        map.insert(k.to_ascii_lowercase(), v.clone());
    }
    map
}

fn verify_triage_ref(td_dir: &Path, triage_ref: Option<&str>) -> bool {
    let Some(raw) = triage_ref.map(str::trim).filter(|s| !s.is_empty()) else {
        return false;
    };
    let clean = raw.strip_prefix("notes/").unwrap_or(raw);
    let Ok(safe) = sanitize_flat_note_name(clean) else {
        return false;
    };
    safe_join(&td_dir.join("notes"), &safe)
        .map(|p| p.is_file())
        .unwrap_or(false)
}

fn resolve_script_source(td_dir: &Path, source_script: &str) -> Result<PathBuf> {
    let trimmed = source_script.trim();
    let rel = trimmed.strip_prefix("notes/scripts/").unwrap_or(trimmed);
    if rel.is_empty() || rel.contains("..") || rel.starts_with('/') || rel.contains('\\') {
        bail!("source script `{source_script}` must reside under `notes/scripts/`");
    }
    let scripts_dir = td_dir.join("notes/scripts");
    let raw_candidate = scripts_dir.join(rel);
    let raw_meta = fs::symlink_metadata(&raw_candidate)
        .with_context(|| format!("source script `{source_script}` not found"))?;
    if raw_meta.file_type().is_symlink() || !raw_meta.is_file() {
        bail!("source script `{source_script}` must be a regular non-symlink file");
    }
    let path = safe_join(&scripts_dir, rel)?;
    Ok(path)
}

fn validate_source_script_for_graduation(td_dir: &Path, source_script: &str) -> Result<Vec<u8>> {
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

fn check_statement_lock_for_link(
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
    let Some(locked_hash) = ev.and_then(|e| e.locked_statement_hash) else {
        return;
    };
    let cur_hash =
        compute_card_statement_hash(existing.frontmatter.kind, &existing.statement_section);
    if cur_hash != locked_hash {
        blockers.push(format!("card `{slug}` already violates its statement lock"));
        return;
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

fn validate_rendered_card_invariants(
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
    // Validate `deps` targets exist and never include a `DeadEnd` card.
    for dep in &doc.frontmatter.deps {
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
    // Validate `sources` excerpts: check `suspect` and indirect `audited_excerpt` cycles.
    validate_card_sources(ws, thread, slug, &doc, opts, blockers);
}

fn validate_card_sources(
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
    if let Some(ref audited) = doc.frontmatter.audited_excerpt
        && let (asid, Some(aeslug)) = crate::library::parse_source_ref(audited)
    {
        collect_upstream_excerpt_seeds(ws, thread, slug, &doc.frontmatter.deps, &mut seeds);
        let visited = ws.library.walk_excerpt_bfs(seeds, None);
        if visited
            .iter()
            .any(|v| v.source_id == asid && v.excerpt_slug == aeslug)
        {
            blockers.push(format!(
                "indirect circular `audited_excerpt` cycle involving `{audited}`"
            ));
        }
    }
}

fn collect_thread_audited_excerpt_cycles(
    ws: &Workspace,
    thread: &str,
) -> BTreeSet<(String, String)> {
    let mut out = BTreeSet::new();
    let Some(td) = ws.threads.get(thread) else {
        return out;
    };
    for (slug, doc) in &td.claims {
        let Some(ref audited) = doc.frontmatter.audited_excerpt else {
            continue;
        };
        let (asid, Some(aeslug)) = crate::library::parse_source_ref(audited) else {
            continue;
        };
        let mut seeds = Vec::new();
        for raw_src in &doc.frontmatter.sources {
            if let (sid, Some(eslug)) = crate::library::parse_source_ref(raw_src) {
                seeds.push((sid.to_string(), eslug.to_string()));
            }
        }
        collect_upstream_excerpt_seeds(ws, thread, slug, &doc.frontmatter.deps, &mut seeds);
        let visited = ws.library.walk_excerpt_bfs(seeds, None);
        if visited
            .iter()
            .any(|v| v.source_id == asid && v.excerpt_slug == aeslug)
        {
            out.insert((slug.clone(), audited.clone()));
        }
    }
    out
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
        for raw_src in &cd.frontmatter.sources {
            if let (sid, Some(eslug)) = crate::library::parse_source_ref(raw_src) {
                seeds.push((sid.to_string(), eslug.to_string()));
            }
        }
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

fn contains_forbidden_hashed_token(text: &str) -> bool {
    text.contains("DEAD:") || text.contains("notes/")
}

fn render_new_card_markdown(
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

fn replace_or_insert_proof_section(body: &str, heading: &str, new_proof: &str) -> String {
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
                lines_out.push(format!("## {heading}\n\n{clean}\n\n"));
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

fn populate_downstream_staleness(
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

fn format_new_file_diff(rel_path: &str, content: &str) -> String {
    let mut out = format!("--- /dev/null\n+++ {rel_path}\n");
    for line in content.lines() {
        out.push('+');
        out.push_str(line);
        out.push('\n');
    }
    out
}

fn format_update_diff(rel_path: &str, old: &str, new: &str) -> String {
    let mut out = format!("--- a/{rel_path}\n+++ b/{rel_path}\n");
    let old_lines: Vec<&str> = old.lines().collect();
    let new_lines: Vec<&str> = new.lines().collect();
    let max_len = old_lines.len().max(new_lines.len());
    for i in 0..max_len {
        let o = old_lines.get(i).copied();
        let n = new_lines.get(i).copied();
        if o != n {
            if let Some(ol) = o {
                out.push('-');
                out.push_str(ol);
                out.push('\n');
            }
            if let Some(nl) = n {
                out.push('+');
                out.push_str(nl);
                out.push('\n');
            }
        }
    }
    out
}

// ---------- Figure revision cache (`.autocrank/lab/fig-revs/`) ----------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FigRevEntry {
    pub sha256: String,
    pub ext: String,
    pub rel_path: String,
    pub saved_unix_ms: i64,
    pub size_bytes: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct FigRevIndex {
    #[serde(default)]
    entries: Vec<FigRevEntry>,
}

fn read_fig_rev_index(idx_path: &Path) -> FigRevIndex {
    let Ok(raw) = fs::read_to_string(idx_path) else {
        return FigRevIndex::default();
    };
    match serde_json::from_str::<FigRevIndex>(&raw) {
        Ok(parsed) => parsed,
        Err(err) => {
            eprintln!(
                "warning: ignoring malformed figure revision index {}: {err}",
                idx_path.display()
            );
            FigRevIndex::default()
        }
    }
}

/// Snapshot the current bytes of a figure under `.autocrank/lab/fig-revs/<sha256>.<ext>` with
/// bounded per-file and total-bytes LRU pruning so overwriting a working plot is reversible.
pub fn snapshot_figure_revision(
    ws_root: &Path,
    thread: &str,
    fig_rel: &str,
    bytes: &[u8],
) -> Result<String> {
    let lab_dir = ensure_lab_dir_untracked(ws_root)?;
    let rev_dir = lab_dir.join("fig-revs");
    fs::create_dir_all(&rev_dir)?;
    let sha = sha256_bytes(bytes);
    let ext = Path::new(fig_rel)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_ascii_lowercase)
        .unwrap_or_else(|| "bin".to_string());
    let blob_path = rev_dir.join(format!("{sha}.{ext}"));
    if !blob_path.exists() {
        atomic_write_bytes(&blob_path, bytes)?;
    }

    let key = format!("{thread}/{fig_rel}");
    let idx_path = rev_dir.join("index.json");
    let mut idx = read_fig_rev_index(&idx_path);

    let already_top = idx
        .entries
        .iter()
        .rfind(|e| e.rel_path == key)
        .is_some_and(|e| e.sha256 == sha);
    if !already_top {
        idx.entries.push(FigRevEntry {
            sha256: sha.clone(),
            ext: ext.clone(),
            rel_path: key.clone(),
            saved_unix_ms: chrono::Utc::now().timestamp_millis(),
            size_bytes: bytes.len() as u64,
        });
        prune_fig_revs(&rev_dir, &mut idx);
        atomic_write_bytes(&idx_path, &serde_json::to_vec_pretty(&idx)?)?;
    }
    Ok(sha)
}

pub fn list_figure_revisions(ws_root: &Path, thread: &str, fig_rel: &str) -> Vec<FigRevEntry> {
    let idx_path = ws_root.join(".autocrank/lab/fig-revs/index.json");
    let idx = read_fig_rev_index(&idx_path);
    let key = format!("{thread}/{fig_rel}");
    idx.entries
        .into_iter()
        .filter(|e| e.rel_path == key)
        .rev()
        .collect()
}

pub fn revert_figure_to_revision(
    ws_root: &Path,
    thread: &str,
    fig_rel: &str,
    target_sha: Option<&str>,
) -> Result<String> {
    if !is_valid_slug(thread) {
        bail!("invalid thread slug `{thread}`");
    }
    let fig_dir = ws_root.join("threads").join(thread).join("notes/figures");
    let fig_path = safe_join(&fig_dir, fig_rel)?;
    let cur_bytes = fs::read(&fig_path).ok();
    let cur_sha = cur_bytes.as_deref().map(sha256_bytes);
    if let Some(ref b) = cur_bytes {
        let _ = snapshot_figure_revision(ws_root, thread, fig_rel, b);
    }
    let revs = list_figure_revisions(ws_root, thread, fig_rel);
    let chosen = match target_sha.filter(|s| !s.is_empty()) {
        Some(want) => revs.into_iter().find(|e| e.sha256 == want),
        None => revs
            .into_iter()
            .find(|e| cur_sha.as_deref() != Some(e.sha256.as_str())),
    }
    .ok_or_else(|| anyhow!("no prior revision available for `{fig_rel}`"))?;

    let blob_path = ws_root
        .join(".autocrank/lab/fig-revs")
        .join(format!("{}.{}", chosen.sha256, chosen.ext));
    let bytes = fs::read(&blob_path)
        .with_context(|| format!("missing cached figure blob {}", chosen.sha256))?;
    atomic_write_bytes(&fig_path, &bytes)?;
    Ok(chosen.sha256)
}

fn prune_fig_revs(rev_dir: &Path, idx: &mut FigRevIndex) {
    let mut per_key: BTreeMap<String, usize> = BTreeMap::new();
    let mut kept = Vec::new();
    let mut total_bytes = 0u64;
    for entry in idx.entries.iter().rev() {
        let cnt = per_key.entry(entry.rel_path.clone()).or_insert(0);
        if *cnt >= MAX_FIG_REVS_PER_FILE {
            continue;
        }
        if total_bytes + entry.size_bytes > MAX_FIG_REVS_TOTAL_BYTES && !kept.is_empty() {
            continue;
        }
        *cnt += 1;
        total_bytes += entry.size_bytes;
        kept.push(entry.clone());
    }
    kept.reverse();
    let live_blobs: BTreeSet<String> = kept
        .iter()
        .map(|e| format!("{}.{}", e.sha256, e.ext))
        .collect();
    if let Ok(rd) = fs::read_dir(rev_dir) {
        for ent in rd.flatten() {
            let name = ent.file_name().to_string_lossy().to_string();
            if name != "index.json" && !live_blobs.contains(&name) {
                let _ = fs::remove_file(ent.path());
            }
        }
    }
    idx.entries = kept;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::VerificationMode;
    use crate::workspace::{create_card, init_workspace, lock_card_statement};
    use tempfile::tempdir;

    #[test]
    fn parse_and_update_headerless_vim_trail() {
        let raw = "# Cheeger constant\n\n- [?] Check sqrt(2) factor.\n";
        let meta = parse_trail_meta("explore-cheeger.md", raw);
        assert!(!meta.has_frontmatter);
        assert_eq!(meta.title, "Cheeger constant");
        assert_eq!(meta.status, TrailStatus::Active);

        let updated =
            set_trail_status_in_raw("explore-cheeger.md", raw, TrailStatus::Pruned).unwrap();
        let meta2 = parse_trail_meta("explore-cheeger.md", &updated);
        assert!(meta2.has_frontmatter);
        assert_eq!(meta2.status, TrailStatus::Pruned);
        assert!(updated.contains("# Cheeger constant"));
    }

    #[test]
    fn single_card_routing_sends_dead_and_notes_strictly_to_notes() {
        let snip =
            "Using DEAD:dead-odd-cycle-raw and notes/scripts/sweep.py we get $\\lambda < -0.95$.";
        let routed = route_snippet_for_single_card(snip);
        assert!(!routed.statement.contains("DEAD:"));
        assert!(!routed.statement.contains("notes/"));
        assert_eq!(routed.routed_tokens.len(), 2);
        assert!(
            routed
                .notes_lines
                .iter()
                .any(|l| l.contains("DEAD:dead-odd-cycle-raw"))
        );
        assert!(
            routed
                .notes_lines
                .iter()
                .any(|l| l.contains("notes/scripts/sweep.py"))
        );
    }

    #[test]
    fn crystallize_rejects_dead_in_deps_notes_import_and_proof_file_split_brain() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "demo", "t1", VerificationMode::Hybrid).unwrap();
        create_card(
            dir.path(),
            "t1",
            "dead-one",
            "Dead route",
            CardKind::DeadEnd,
        )
        .unwrap();
        create_card(
            dir.path(),
            "t1",
            "claim-pf",
            "Claim with proof file",
            CardKind::Claim,
        )
        .unwrap();

        // Give `claim-pf` an external proof_file.
        let pf_card = dir.path().join("threads/t1/cards/claim-pf.md");
        let pf_raw = fs::read_to_string(&pf_card).unwrap();
        let updated_pf = pf_raw.replacen("+++\n", "+++\nproof_file = \"notes/p.tex\"\n", 1);
        fs::write(&pf_card, updated_pf).unwrap();

        // Create trail and bad script importing from `notes/`.
        let notes_dir = dir.path().join("threads/t1/notes");
        fs::create_dir_all(notes_dir.join("scripts")).unwrap();
        fs::write(notes_dir.join("explore-parity.md"), "# Parity\n\nBody.\n").unwrap();
        fs::write(
            notes_dir.join("scripts/bad.py"),
            "from notes.scripts import helper\nassert True\n",
        )
        .unwrap();

        let ws = Workspace::load(dir.path()).unwrap();
        let draft = CrystallizeDraft {
            thread: "t1".into(),
            trail_file: "explore-parity.md".into(),
            triage_ref: None,
            rows: vec![
                CrystallizeRow::CreateNew {
                    slug: "lem-bad".into(),
                    title: "Bad lemma".into(),
                    kind: CardKind::Claim,
                    statement: "True statement.".into(),
                    proof: String::new(),
                    notes: String::new(),
                    deps: vec!["dead-one".into()],
                    targets: vec![],
                    sources: vec![],
                    conventions: vec![],
                    line_end: Some(3),
                },
                CrystallizeRow::UpdateProof {
                    slug: "claim-pf".into(),
                    proof: "Inline proof.".into(),
                },
                CrystallizeRow::AttachCheck {
                    target_slug: "claim-pf".into(),
                    source_script: "notes/scripts/bad.py".into(),
                    dest_name: "bad.py".into(),
                    check_id: "c-bad".into(),
                    kind: CheckKind::Sanity,
                    description: String::new(),
                },
            ],
        };
        let plan = stage_plan_from_draft(&ws, draft).unwrap();
        let prev = preview_plan(&ws, &plan, CrystallizeOpts::default()).unwrap();
        assert!(prev.has_blockers());
        assert!(prev.rows[0].blockers.iter().any(|b| b.contains("DeadEnd")));
        assert!(
            prev.rows[1]
                .blockers
                .iter()
                .any(|b| b.contains("proof_file"))
        );
        assert!(prev.rows[2].blockers.iter().any(|b| b.contains("notes/")));
    }

    #[test]
    fn crystallize_happy_path_and_locked_guard() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "demo", "t1", VerificationMode::Hybrid).unwrap();
        create_card(dir.path(), "t1", "def-a", "Def A", CardKind::Definition).unwrap();
        create_card(dir.path(), "t1", "claim-locked", "Locked", CardKind::Claim).unwrap();
        let ws_lock = Workspace::load(dir.path()).unwrap();
        lock_card_statement(&ws_lock, "t1", "claim-locked", false).unwrap();

        let notes_dir = dir.path().join("threads/t1/notes");
        fs::create_dir_all(notes_dir.join("scripts")).unwrap();
        fs::write(notes_dir.join("explore-x.md"), "# Trail X\n\nLine 3.\n").unwrap();
        fs::write(notes_dir.join("scripts/probe.py"), "assert 1 + 1 == 2\n").unwrap();

        let ws = Workspace::load(dir.path()).unwrap();
        // Verify statement-locked Definition-dep rewiring is blocked.
        let lock_plan = stage_plan_from_draft(
            &ws,
            CrystallizeDraft {
                thread: "t1".into(),
                trail_file: "explore-x.md".into(),
                triage_ref: None,
                rows: vec![CrystallizeRow::LinkExisting {
                    slug: "claim-locked".into(),
                    field: "deps".into(),
                    target: "def-a".into(),
                }],
            },
        )
        .unwrap();
        let lock_prev = preview_plan(&ws, &lock_plan, CrystallizeOpts::default()).unwrap();
        assert!(lock_prev.has_blockers());
        assert!(
            lock_prev.rows[0]
                .blockers
                .iter()
                .any(|b| b.contains("statement-LOCKED")),
            "expected statement-LOCKED blocker, got {:?}",
            lock_prev.rows[0].blockers
        );

        // Unlocked fresh claim can be linked without starter-proof "notes/" collision.
        create_card(dir.path(), "t1", "claim-fresh", "Fresh", CardKind::Claim).unwrap();
        let ws_fresh = Workspace::load(dir.path()).unwrap();
        let link_plan = stage_plan_from_draft(
            &ws_fresh,
            CrystallizeDraft {
                thread: "t1".into(),
                trail_file: "explore-x.md".into(),
                triage_ref: None,
                rows: vec![CrystallizeRow::LinkExisting {
                    slug: "claim-fresh".into(),
                    field: "deps".into(),
                    target: "def-a".into(),
                }],
            },
        )
        .unwrap();
        let link_prev = preview_plan(&ws_fresh, &link_plan, CrystallizeOpts::default()).unwrap();
        assert!(
            !link_prev.has_blockers(),
            "fresh claim LinkExisting should not trip forbidden token: {:?}",
            link_prev.rows[0].blockers
        );

        // Happy path: create claim + copy standalone script as sanity probe.
        let plan = stage_plan_from_draft(
            &ws,
            CrystallizeDraft {
                thread: "t1".into(),
                trail_file: "explore-x.md".into(),
                triage_ref: None,
                rows: vec![
                    CrystallizeRow::CreateNew {
                        slug: "lem-good".into(),
                        title: "Good lemma".into(),
                        kind: CardKind::Claim,
                        statement: "For all $n \\ge 1$, $n^2 \\ge n$.".into(),
                        proof: "Direct.".into(),
                        notes: String::new(),
                        deps: vec!["def-a".into()],
                        targets: vec![],
                        sources: vec![],
                        conventions: vec![],
                        line_end: Some(3),
                    },
                    CrystallizeRow::AttachCheck {
                        target_slug: "lem-good".into(),
                        source_script: "notes/scripts/probe.py".into(),
                        dest_name: "probe_good.py".into(),
                        check_id: "sanity-probe".into(),
                        kind: CheckKind::Sanity,
                        description: String::new(),
                    },
                ],
            },
        )
        .unwrap();

        let receipt = apply_plan(&ws, &plan, CrystallizeOpts::default()).unwrap();
        assert_eq!(receipt.created_cards, vec!["lem-good"]);
        assert_eq!(receipt.attached_checks.len(), 1);
        assert!(receipt.attached_checks[0].needs_adversarial_falsification);
        assert!(dir.path().join("threads/t1/cards/lem-good.md").is_file());
        assert!(dir.path().join("threads/t1/checks/probe_good.py").is_file());
        // Original trail script preserved (copy, never move).
        assert!(
            dir.path()
                .join("threads/t1/notes/scripts/probe.py")
                .is_file()
        );
        let trail_after = fs::read_to_string(notes_dir.join("explore-x.md")).unwrap();
        assert!(trail_after.contains("↳ On Board: [[lem-good]]"));
    }

    #[test]
    fn route_snippet_strips_markdown_note_links_and_blocks_indirect_audited_excerpt_cycle() {
        let routed = route_snippet_for_single_card(
            "Bound holds for all $n$. See [trail](notes/explore-foo.md) and threads/t1/notes/scratch.md and (DEAD:dead-bad).",
        );
        assert!(
            !contains_forbidden_hashed_token(&routed.statement),
            "statement still had forbidden token: {}",
            routed.statement
        );
        assert!(routed.notes_lines.len() >= 2);

        // Indirect audited_excerpt cycle via upstream helper with whitespace around `#`.
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "crys-cyc", "t1", VerificationMode::Informal).unwrap();
        let (sid, _) = crate::library::add_reference_source(
            dir.path(),
            &crate::library::ManualSourceOpts {
                id: Some("paper"),
                kind: crate::model::SourceKind::Paper,
                citation: "Ref Paper",
                doi: None,
                url: None,
                identifier: None,
                ref_note: None,
                bibtex: None,
                unrefereed: false,
                transcript: None,
            },
        )
        .unwrap();
        let (ex_slug, _) = crate::library::create_excerpt_with_body(
            dir.path(),
            &sid,
            "Theorem 1",
            Some("p. 1"),
            Some(1),
            crate::model::ExcerptStatus::Verified,
            Some("Body."),
        )
        .unwrap();
        create_card(dir.path(), "t1", "helper", "Helper", CardKind::Claim).unwrap();
        fs::write(
            dir.path().join("threads/t1/cards/auditor.md"),
            format!(
                "+++\ntitle = \"Auditor\"\nkind = \"claim\"\ndeps = [\"helper\"]\naudited_excerpt = \"{sid}#{ex_slug}\"\n+++\n\n## Statement\n\nS.\n\n## Proof\n\nP.\n"
            ),
        )
        .unwrap();
        let ws = Workspace::load(dir.path()).unwrap();
        let plan = stage_plan_from_draft(
            &ws,
            CrystallizeDraft {
                thread: "t1".into(),
                trail_file: "scratch.md".into(),
                triage_ref: None,
                rows: vec![CrystallizeRow::LinkExisting {
                    slug: "helper".into(),
                    field: "sources".into(),
                    target: format!("{sid} # {ex_slug}"),
                }],
            },
        )
        .unwrap();
        let prev = preview_plan(&ws, &plan, CrystallizeOpts::default()).unwrap();
        assert!(
            prev.has_blockers(),
            "indirect audited_excerpt cycle via upstream helper with whitespace must be blocked"
        );
    }

    #[test]
    fn update_trail_meta_preserves_unknown_keys_and_fails_closed() {
        let raw = "+++\ntitle = \"Old\"\nstatus = \"active\"\ntags = [\"girth\", \"sl2\"]\ntriage_ref = \"notes/triage-x.md\"\n+++\n\nBody text.\n";
        let updated = update_trail_meta_in_raw(
            "explore-x.md",
            raw,
            TrailMetaPatch {
                title: Some("New Title".into()),
                status: Some(TrailStatus::Succeeded),
                hunch: Some("Check p = 13".into()),
            },
        )
        .unwrap();
        assert!(updated.contains("title = \"New Title\""));
        assert!(updated.contains("status = \"succeeded\""));
        assert!(updated.contains("hunch = \"Check p = 13\""));
        assert!(updated.contains("triage_ref = \"notes/triage-x.md\""));
        assert!(updated.contains("girth"));
        assert!(updated.ends_with("Body text.\n"));

        // Whitespace hunch removes the key without losing unknown keys.
        let cleared = update_trail_meta_in_raw(
            "explore-x.md",
            &updated,
            TrailMetaPatch {
                hunch: Some("   ".into()),
                ..TrailMetaPatch::default()
            },
        )
        .unwrap();
        assert!(!cleared.contains("hunch ="));
        assert!(cleared.contains("triage_ref = \"notes/triage-x.md\""));

        // Fail closed on unterminated or invalid TOML.
        assert!(
            update_trail_meta_in_raw(
                "explore-x.md",
                "+++\ntitle = \"Broken\nBody\n",
                TrailMetaPatch {
                    status: Some(TrailStatus::Pruned),
                    ..TrailMetaPatch::default()
                },
            )
            .is_err()
        );
        assert!(
            update_trail_meta_in_raw(
                "explore-x.md",
                "+++\ntitle = [unclosed\n+++\nBody\n",
                TrailMetaPatch {
                    status: Some(TrailStatus::Pruned),
                    ..TrailMetaPatch::default()
                },
            )
            .is_err()
        );
        // Reject empty title patch.
        assert!(
            update_trail_meta_in_raw(
                "explore-x.md",
                raw,
                TrailMetaPatch {
                    title: Some("  ".into()),
                    ..TrailMetaPatch::default()
                },
            )
            .is_err()
        );
    }
}
