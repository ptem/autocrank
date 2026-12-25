//! Pure domain logic for Research Lab trails, figure revision snapshots, and atomic
//! crystallization of exploratory notes into formal Merkle-verified cards and checks.
//!
//! Kept strictly as a DAG sink outside the core workspace/merkle/referee SCC: only `cli` and
//! `web` import `crystallize`.

mod fig_revs;
#[cfg(test)]
mod tests;
mod trails;
mod validate;

pub use fig_revs::{list_figure_revisions, revert_figure_to_revision, snapshot_figure_revision};
pub use trails::{
    SpawnTrailArgs, TrailMetaPatch, TrailStatus, insert_trail_backlink, parse_trail_meta,
    route_snippet_for_single_card, spawn_trail_from_note, update_trail_meta_in_raw,
};
use validate::{
    check_statement_lock_for_link, collect_workspace_audited_excerpt_cycles, effective_runners,
    format_new_file_diff, format_update_diff, populate_downstream_staleness,
    render_new_card_markdown, replace_or_insert_proof_section, resolve_script_source,
    validate_rendered_card_invariants, validate_source_script_for_graduation, verify_triage_ref,
};

use crate::git::ensure_git_info_exclude_entry;
use crate::merkle::{evaluate_workspace, find_cycle_nodes, sha256_bytes};
use crate::model::{
    CardKind, CardPriority, CheckKind, CheckSpec, ClaimFrontmatter, Lifecycle, ThreadStatus,
};
use crate::workspace::{
    CardLinkField, Workspace, atomic_write_bytes, is_valid_slug, parse_claim_file, safe_join,
    sanitize_flat_note_name, serialize_toml_frontmatter, slugify, write_new_file_exclusive,
};
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const CRYSTALLIZE_SCHEMA_VERSION: u32 = 1;
pub(super) const MAX_SEED_BYTES: usize = 64 * 1024;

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

pub(super) fn ensure_lab_dir_untracked(ws_root: &Path) -> Result<PathBuf> {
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
    let trail_path = crate::fsutil::safe_join_strict_child_anchored(&td.dir, "notes", &trail_name)?;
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
                if !is_valid_slug(slug) {
                    bail!("invalid card slug `{slug}`");
                }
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
                if !is_valid_slug(target_slug) {
                    bail!("invalid target card slug `{target_slug}`");
                }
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
        if !is_valid_slug(slug) {
            stale.push(format!("invalid card slug `{slug}` in plan preconditions"));
            continue;
        }
        let Ok(p) =
            crate::fsutil::safe_join_strict_child_anchored(td_dir, "cards", &format!("{slug}.md"))
        else {
            stale.push(format!("card `{slug}` path escapes cards/"));
            continue;
        };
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
    let trail_path = crate::fsutil::safe_join_strict_child_anchored(&td.dir, "notes", &trail_name)?;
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
    let pre_audited_cycles = collect_workspace_audited_excerpt_cycles(ws);
    let post_audited_cycles = collect_workspace_audited_excerpt_cycles(&ws_clone);
    for (th, slug, audited) in post_audited_cycles {
        if !pre_audited_cycles.contains(&(th.clone(), slug.clone(), audited.clone())) {
            let card_lbl = if th == plan.thread {
                slug
            } else {
                format!("{th}/{slug}")
            };
            let msg = format!(
                "indirect circular `audited_excerpt` cycle on `{card_lbl}` involving `{audited}`"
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
        if !is_valid_slug(&slug) {
            bail!("invalid card slug `{slug}` in crystallize plan");
        }
        let path = crate::fsutil::safe_join_strict_child_anchored(
            &td.dir,
            "cards",
            &format!("{slug}.md"),
        )?;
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

pub(super) struct RowSimCtx<'a> {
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
    if !is_valid_slug(slug) {
        blockers.push(format!("invalid card slug `{slug}`"));
        return empty_row_preview(index, "update_proof", slug, blockers);
    }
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
    if !is_valid_slug(slug) {
        blockers.push(format!("invalid card slug `{slug}`"));
        return empty_row_preview(index, "link_existing", slug, blockers);
    }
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
    if !is_valid_slug(target_slug) {
        blockers.push(format!("invalid target card slug `{target_slug}`"));
        return empty_row_preview(index, "attach_check", target_slug, blockers);
    }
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
    let dest_abs =
        match crate::fsutil::safe_join_strict_child_anchored(&td_dir, "checks", &safe_dest) {
            Ok(p) => p,
            Err(e) => {
                blockers.push(e.to_string());
                return empty_row_preview(index, "attach_check", target_slug, blockers);
            }
        };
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
