use crate::conventions::resolve_thread_ambient_scope;
use crate::fsutil::is_valid_slug;
use crate::identifiers::{is_valid_spool_mount, parse_spool_ref};
use crate::merkle::evaluate_workspace;
use crate::model::{
    CardKind, EpistemicState, Lifecycle, SpoolMount, SpoolPinEntry, SpoolPinsFile,
    SpoolSuspectRecord, SpoolTaintEntry, SpoolTrust, TaintCategory, ThreadStatus,
};
use crate::spool::{
    BuiltSpoolSummary, ScopedSpoolTimeout, SpoolBody, SpoolBuildSpec, SpoolDep, SpoolItem,
    SpoolReader, SpoolScope, SpoolSymbol, build_spool_file, commit_staged_spool,
    find_hydrated_spool_blob, find_local_spool_by_sha256, hash_file_sha256, open_mounted_spool,
    remove_spool_pins, save_spool_pins, save_spools_config, stage_spool_file, stage_spool_url,
};
use crate::workspace::{
    CardLinkField, ConventionEntryInput, Workspace, create_card_with_seed, update_claim_link,
    upsert_convention_entry,
};
use anyhow::{Context, Result, anyhow, bail};
use chrono::Utc;
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct SpoolAddOutcome {
    pub mount: String,
    pub pack_name: String,
    pub kind: String,
    pub version: String,
    pub file_sha256: String,
    pub content_hash: String,
    pub item_count: usize,
    pub scan_flags: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct SpoolFetchReport {
    pub already_hydrated: Vec<String>,
    pub hydrated_local: Vec<String>,
    pub hydrated_remote: Vec<String>,
    pub missing: Vec<(String, String)>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct SpoolUpdateItemChange {
    pub id: String,
    pub status: &'static str,
    pub detail: String,
    pub citing_cards: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct SpoolUpdateReport {
    pub mount: String,
    pub old_version: String,
    pub new_version: String,
    pub old_sha256: String,
    pub new_sha256: String,
    pub unchanged: usize,
    pub changes: Vec<SpoolUpdateItemChange>,
    pub convention_flips: Vec<String>,
    pub affected_stale_cards: Vec<String>,
    pub affected_locked_cards: Vec<String>,
    pub scan_flags: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct SpoolPackOptions {
    pub threads: Vec<String>,
    pub out_path: PathBuf,
    pub pack_name: Option<String>,
    pub version: Option<String>,
    pub cite_key: Option<String>,
    pub citation: Option<String>,
    pub built_at: Option<String>,
    /// Include unhashed `## Notes` inside packed item bodies (stripped by default).
    pub include_notes: bool,
}

#[derive(Debug, Clone)]
pub struct SpoolPackOutcome {
    pub out_path: PathBuf,
    pub pack_name: String,
    pub summary: BuiltSpoolSummary,
    pub handoff_cmd: String,
}

fn pin_from_item(reader: &SpoolReader, item: &SpoolItem) -> SpoolPinEntry {
    SpoolPinEntry {
        kind: item.kind.clone(),
        interface_hash: item.interface_hash.clone(),
        state: item.state.clone(),
        taints: item.taints.clone(),
        locator: reader.manifest().format_locator(item),
        title: item.title.clone(),
        waived_gap: item.waived_gap,
    }
}

#[derive(Debug, Clone)]
pub struct PreparedSpoolAdd {
    pub file_sha256: String,
    pub source_urls: Vec<String>,
    pub mf: crate::spool::SpoolManifest,
    pub scan_flags: Vec<String>,
    pub item_count: usize,
}

const SPOOL_VALIDATE_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(120);

fn validate_spool_blob(path: &Path) -> Result<(crate::spool::SpoolManifest, Vec<String>, usize)> {
    let reader = SpoolReader::open(path)?;
    let _guard = ScopedSpoolTimeout::arm(reader.interrupt_handle(), SPOOL_VALIDATE_TIMEOUT);
    let mf = reader.manifest().clone();
    let computed_ch = reader.compute_logical_content_hash()?;
    if computed_ch != mf.content_hash {
        bail!(
            "spool `{}` failed logical content_hash verification (manifest `{}`, computed `{computed_ch}`)",
            mf.name,
            mf.content_hash
        );
    }
    let scan_flags = reader.scan_for_flags()?;
    let item_count = reader.item_count()?;
    Ok((mf, scan_flags, item_count))
}

/// Stage and verify a `.spool` file before committing it into the content-addressed store,
/// without holding any workspace lock. Accepts HTTPS URLs, local `.spool` file paths, or
/// `sha256:<64-hex>` references already present in the machine store.
pub async fn prepare_spool_add(target: &str) -> Result<PreparedSpoolAdd> {
    let trimmed = target.trim().to_string();
    if trimmed.is_empty() {
        bail!("spool target cannot be empty");
    }
    let mut source_urls: Vec<String> = Vec::new();
    let (file_sha256, staged_opt, existing_path) = if trimmed.starts_with("https://")
        || trimmed.starts_with("http://")
    {
        source_urls.push(trimmed.clone());
        let (sha, staged) = stage_spool_url(&trimmed, None).await?;
        (sha, Some(staged), None)
    } else if let Some(raw_sha) = trimmed.strip_prefix("sha256:") {
        let norm = raw_sha.trim().to_ascii_lowercase();
        if !crate::spool::store::is_valid_sha256_hex(&norm) {
            bail!("invalid cached spool sha256 `{raw_sha}` (expected 64 lowercase hex characters)");
        }
        let Some(p) = find_hydrated_spool_blob(&norm) else {
            bail!("cached spool `sha256:{norm}` was not found in the local machine spool store");
        };
        let p_verify = p.clone();
        let expected = norm.clone();
        tokio::task::spawn_blocking(move || -> Result<()> {
            let actual = crate::spool::store::hash_file_sha256_cached(&p_verify)?;
            if actual != expected {
                bail!(
                    "cached spool blob `{}` is corrupted on disk (expected `{expected}`, got `{actual}`)",
                    p_verify.display()
                );
            }
            Ok(())
        })
        .await
        .map_err(|e| anyhow!("spool verify task failed: {e}"))??;
        (norm, None, Some(p))
    } else {
        let local_path = PathBuf::from(&trimmed);
        let (sha, staged) = tokio::task::spawn_blocking(move || stage_spool_file(&local_path))
            .await
            .map_err(|e| anyhow!("spool stage task failed: {e}"))??;
        (sha, Some(staged), None)
    };

    let sha_commit = file_sha256.clone();
    let (mf, scan_flags, item_count) = tokio::task::spawn_blocking(move || -> Result<_> {
        let path_to_check = match (&staged_opt, &existing_path) {
            (Some(s), _) => s.path(),
            (None, Some(p)) => p.as_path(),
            (None, None) => bail!("missing spool blob to validate"),
        };
        let res = validate_spool_blob(path_to_check)?;
        if let Some(staged) = staged_opt {
            commit_staged_spool(staged, &sha_commit)?;
        }
        Ok(res)
    })
    .await
    .map_err(|e| anyhow!("spool open/verify task failed: {e}"))??;

    Ok(PreparedSpoolAdd {
        file_sha256,
        source_urls,
        mf,
        scan_flags,
        item_count,
    })
}

/// Commit a previously prepared spool into `spools.toml` and `.evidence/_spools/`.
pub fn commit_prepared_spool_add(
    root: &Path,
    prep: PreparedSpoolAdd,
    mount_override: Option<&str>,
    origin_note: Option<String>,
) -> Result<SpoolAddOutcome> {
    let PreparedSpoolAdd {
        file_sha256,
        source_urls,
        mf,
        scan_flags,
        item_count,
    } = prep;
    let mount = mount_override
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&mf.name)
        .to_string();
    if !is_valid_spool_mount(&mount) {
        bail!("invalid spool mount name `{mount}`");
    }
    let _locks = crate::fsutil::acquire_domain_lock(root, crate::fsutil::LockDomain::Evidence)?;
    let ws = Workspace::load(root)?;
    if let Some(ref err) = ws.spools.config_error {
        bail!("cannot modify `spools.toml` while it has an error: {err}");
    }
    let mut cfg = ws.spools.config.clone();
    let existing_same = if let Some(existing) = cfg.spools.get(&mount) {
        if existing.file_sha256 != file_sha256 || existing.pack_name != mf.name {
            bail!(
                "spool `@{mount}` is already mounted ({} v{}); use `autocrank spool update {mount}` or pass `--as <new-mount>`",
                existing.pack_name,
                existing.version
            );
        }
        Some(existing.clone())
    } else {
        None
    };
    if cfg
        .spools
        .iter()
        .any(|(k, v)| k != &mount && v.pack_name == mf.name)
    {
        bail!(
            "canonical pack_name `{}` is already mounted under another name in `spools.toml`",
            mf.name
        );
    }
    let clean_note = origin_note
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());
    let (trust, merged_sources, final_note, extra) = if let Some(prev) = existing_same {
        let mut merged = prev.sources;
        for u in source_urls {
            if !merged.contains(&u) {
                merged.push(u);
            }
        }
        (
            prev.trust,
            merged,
            clean_note.or(prev.origin_note),
            prev.extra,
        )
    } else {
        (
            SpoolTrust::Adopted,
            source_urls,
            clean_note,
            BTreeMap::new(),
        )
    };
    cfg.spools.insert(
        mount.clone(),
        SpoolMount {
            pack_name: mf.name.clone(),
            kind: mf.kind.clone(),
            version: mf.version.clone(),
            file_sha256: file_sha256.clone(),
            content_hash: mf.content_hash.clone(),
            trust,
            sources: merged_sources,
            origin_note: final_note,
            scan_flags: scan_flags.clone(),
            extra,
        },
    );
    save_spools_config(root, &cfg)?;

    let existing_pins = ws.spools.pins.get(&mount);
    let pins_file = match existing_pins {
        Some(pf) if pf.spool_file_sha256 == file_sha256 => pf.clone(),
        _ => SpoolPinsFile {
            pack_name: mf.name.clone(),
            spool_file_sha256: file_sha256.clone(),
            pins: BTreeMap::new(),
            suspect: BTreeMap::new(),
        },
    };
    save_spool_pins(root, &mount, &pins_file)?;

    Ok(SpoolAddOutcome {
        mount,
        pack_name: mf.name,
        kind: mf.kind,
        version: mf.version,
        file_sha256,
        content_hash: mf.content_hash,
        item_count,
        scan_flags,
    })
}

fn verify_hydrated_manifest_matches(
    mount: &str,
    expected_pack_name: &str,
    expected_kind: &str,
    expected_content_hash: &str,
    mf: &crate::spool::SpoolManifest,
) -> Result<()> {
    if mf.content_hash != expected_content_hash {
        bail!("hydrated `.spool` failed logical content_hash verification for `@{mount}`");
    }
    if mf.name != expected_pack_name {
        bail!(
            "hydrated `.spool` manifest name `{}` does not match `@{mount}` pack_name `{expected_pack_name}` in spools.toml",
            mf.name
        );
    }
    if mf.kind != expected_kind {
        bail!(
            "hydrated `.spool` manifest kind `{}` does not match `@{mount}` kind `{expected_kind}` in spools.toml",
            mf.kind
        );
    }
    Ok(())
}

fn persist_hydrated_scan_flags(root: &Path, updates: &BTreeMap<String, Vec<String>>) -> Result<()> {
    if updates.is_empty() {
        return Ok(());
    }
    let _lock = crate::fsutil::acquire_domain_lock(root, crate::fsutil::LockDomain::Evidence)?;
    let ws_latest = Workspace::load(root)?;
    let mut cfg = ws_latest.spools.config.clone();
    let mut changed = false;
    for (mount, flags) in updates {
        if let Some(entry) = cfg.spools.get_mut(mount)
            && entry.scan_flags != *flags
        {
            entry.scan_flags = flags.clone();
            changed = true;
        }
    }
    if changed {
        save_spools_config(root, &cfg)?;
    }
    Ok(())
}

/// Hydrate a mounted spool from an uploaded local `.spool` file by staging it in `store/tmp`,
/// verifying its SHA-256, logical `content_hash`, manifest `name`/`kind`, and text-scan flags
/// against `spools.toml`, and only then committing it into the content-addressed machine store.
pub fn hydrate_spool_from_file(root: &Path, mount: &str, uploaded_path: &Path) -> Result<String> {
    let store = crate::spool::store::spool_store_root()?;
    hydrate_spool_from_file_in(root, &store, mount, uploaded_path)
}

pub(crate) fn hydrate_spool_from_file_in(
    root: &Path,
    store_root: &Path,
    mount: &str,
    uploaded_path: &Path,
) -> Result<String> {
    let ws = Workspace::load(root)?;
    let Some(m) = ws.spools.get_mount(mount) else {
        bail!("unknown spool mount `@{mount}`");
    };
    let (sha, staged) = crate::spool::store::stage_spool_file_in(store_root, uploaded_path)?;
    if sha != m.file_sha256 {
        bail!(
            "uploaded `.spool` SHA-256 ({}) does not match `@{mount}` in spools.toml (expected {})",
            &sha[..12.min(sha.len())],
            &m.file_sha256[..12.min(m.file_sha256.len())]
        );
    }
    let (mf, scan_flags, _) = validate_spool_blob(staged.path())?;
    verify_hydrated_manifest_matches(mount, &m.pack_name, &m.kind, &m.content_hash, &mf)?;
    crate::spool::store::commit_staged_spool_in(store_root, staged, &sha)?;
    if scan_flags != m.scan_flags {
        let mut updates = BTreeMap::new();
        updates.insert(mount.to_string(), scan_flags);
        persist_hydrated_scan_flags(root, &updates)?;
    }
    Ok(sha)
}

/// Add a `.spool` (public HTTPS URL or local file) into the content-addressed
/// machine store and register `[spools.<mount>]` in `spools.toml`.
pub async fn spool_add(
    root: &Path,
    target: &str,
    mount_override: Option<&str>,
    origin_note: Option<String>,
) -> Result<SpoolAddOutcome> {
    let prep = prepare_spool_add(target).await?;
    commit_prepared_spool_add(root, prep, mount_override, origin_note)
}

/// Hydrate missing `.spool` blobs declared in `spools.toml` from `--from` directories (matching
/// by exact `file_sha256`) or from declared HTTPS `sources` URLs unless `offline == true`.
/// Always validates manifest identity (`pack_name`, `kind`, `content_hash`) and `scan_flags`,
/// including for blobs already present in the shared machine store.
pub async fn spool_fetch(
    root: &Path,
    mount_filter: Option<&str>,
    from_dirs: &[PathBuf],
    offline: bool,
) -> Result<SpoolFetchReport> {
    let store = crate::spool::store::spool_store_root()?;
    spool_fetch_in(root, &store, mount_filter, from_dirs, offline, true).await
}

/// Read-only variant of `spool_fetch` used by `autocrank sync`: hydrates missing blobs into the
/// machine store and verifies manifest integrity without mutating tracked `spools.toml`.
pub async fn spool_fetch_readonly(
    root: &Path,
    mount_filter: Option<&str>,
    from_dirs: &[PathBuf],
    offline: bool,
) -> Result<SpoolFetchReport> {
    let store = crate::spool::store::spool_store_root()?;
    spool_fetch_in(root, &store, mount_filter, from_dirs, offline, false).await
}

fn record_hydrated_scan_flags(
    mount: &str,
    recorded_flags: &[String],
    scanned_flags: Vec<String>,
    persist_scan_flags: bool,
    scan_flag_updates: &mut BTreeMap<String, Vec<String>>,
    warnings: &mut Vec<String>,
) {
    if scanned_flags == recorded_flags {
        return;
    }
    if persist_scan_flags {
        scan_flag_updates.insert(mount.to_string(), scanned_flags);
    } else {
        warnings.push(format!(
            "spool `@{mount}` scan_flags in spools.toml differ from hydrated blob ({} flag(s)); run `autocrank spool fetch {mount}` to refresh",
            scanned_flags.len()
        ));
    }
}

pub(crate) async fn spool_fetch_in(
    root: &Path,
    store_root: &Path,
    mount_filter: Option<&str>,
    from_dirs: &[PathBuf],
    offline: bool,
    persist_scan_flags: bool,
) -> Result<SpoolFetchReport> {
    let ws = Workspace::load(root)?;
    if let Some(m) = mount_filter
        && let Some(reason) = ws.spools.invalid_mounts.get(m)
    {
        bail!("spool mount `{m}` in `spools.toml` is invalid: {reason}");
    }
    if mount_filter.is_none()
        && let Some(ref err) = ws.spools.config_error
    {
        bail!("cannot fetch spools while `spools.toml` has errors: {err}");
    }
    let mut report = SpoolFetchReport::default();
    let mut scan_flag_updates: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (mount, m) in &ws.spools.config.spools {
        if mount_filter.is_some_and(|f| f != mount) {
            continue;
        }
        if let Some(existing_blob) =
            crate::spool::store::find_hydrated_spool_blob_in(store_root, &m.file_sha256)
            && hash_file_sha256(&existing_blob).ok().as_deref() == Some(m.file_sha256.as_str())
        {
            let expected_ch = m.content_hash.clone();
            let expected_name = m.pack_name.clone();
            let expected_kind = m.kind.clone();
            let mount_owned = mount.clone();
            let scan_flags = tokio::task::spawn_blocking(move || -> Result<Vec<String>> {
                let (mf, scan_flags, _) = validate_spool_blob(&existing_blob)?;
                verify_hydrated_manifest_matches(
                    &mount_owned,
                    &expected_name,
                    &expected_kind,
                    &expected_ch,
                    &mf,
                )?;
                Ok(scan_flags)
            })
            .await
            .map_err(|e| anyhow!("spool fetch verify task failed: {e}"))??;
            record_hydrated_scan_flags(
                mount,
                &m.scan_flags,
                scan_flags,
                persist_scan_flags,
                &mut scan_flag_updates,
                &mut report.warnings,
            );
            report.already_hydrated.push(mount.clone());
            continue;
        }
        let mut hydrated = false;
        for dir in from_dirs {
            let Some(found) = find_local_spool_by_sha256(dir, &m.file_sha256) else {
                continue;
            };
            let expected_file_sha = m.file_sha256.clone();
            let expected_ch = m.content_hash.clone();
            let expected_name = m.pack_name.clone();
            let expected_kind = m.kind.clone();
            let mount_owned = mount.clone();
            let store_owned = store_root.to_path_buf();
            let res = tokio::task::spawn_blocking(move || -> Result<Vec<String>> {
                let (sha, staged) = crate::spool::store::stage_spool_file_in(&store_owned, &found)?;
                if sha != expected_file_sha {
                    bail!(
                        "staged local spool file_sha256 mismatch (expected `{expected_file_sha}`, got `{sha}`)"
                    );
                }
                let (mf, scan_flags, _) = validate_spool_blob(staged.path())?;
                verify_hydrated_manifest_matches(
                    &mount_owned,
                    &expected_name,
                    &expected_kind,
                    &expected_ch,
                    &mf,
                )?;
                crate::spool::store::commit_staged_spool_in(&store_owned, staged, &sha)?;
                Ok(scan_flags)
            })
            .await
            .map_err(|e| anyhow!("spool fetch verify task failed: {e}"))?;
            if let Ok(scan_flags) = res {
                record_hydrated_scan_flags(
                    mount,
                    &m.scan_flags,
                    scan_flags,
                    persist_scan_flags,
                    &mut scan_flag_updates,
                    &mut report.warnings,
                );
                report.hydrated_local.push(mount.clone());
                hydrated = true;
                break;
            }
        }
        if hydrated {
            continue;
        }
        if !offline {
            for url in &m.sources {
                let Ok((sha, staged)) = stage_spool_url(url, Some(&m.file_sha256)).await else {
                    continue;
                };
                let expected_ch = m.content_hash.clone();
                let expected_name = m.pack_name.clone();
                let expected_kind = m.kind.clone();
                let mount_owned = mount.clone();
                let res = tokio::task::spawn_blocking(move || -> Result<Vec<String>> {
                    let (mf, scan_flags, _) = validate_spool_blob(staged.path())?;
                    verify_hydrated_manifest_matches(
                        &mount_owned,
                        &expected_name,
                        &expected_kind,
                        &expected_ch,
                        &mf,
                    )?;
                    commit_staged_spool(staged, &sha)?;
                    Ok(scan_flags)
                })
                .await
                .ok()
                .and_then(Result::ok);
                if let Some(scan_flags) = res {
                    record_hydrated_scan_flags(
                        mount,
                        &m.scan_flags,
                        scan_flags,
                        persist_scan_flags,
                        &mut scan_flag_updates,
                        &mut report.warnings,
                    );
                    report.hydrated_remote.push(mount.clone());
                    hydrated = true;
                    break;
                }
            }
        }
        if !hydrated {
            report.missing.push((mount.clone(), m.file_sha256.clone()));
        }
    }
    if persist_scan_flags {
        persist_hydrated_scan_flags(root, &scan_flag_updates)?;
    }
    Ok(report)
}

/// Find all active workspace cards referencing `@<mount>/<item_id>` (or any item in `@<mount>`
/// when `item_id_filter` is `None`).
pub fn find_spool_citers(
    ws: &Workspace,
    mount: &str,
    item_id_filter: Option<&str>,
) -> Vec<(String, String, bool)> {
    let mut out = Vec::new();
    for (th, td) in &ws.threads {
        for (cid, doc) in &td.claims {
            if doc.frontmatter.lifecycle != Lifecycle::Active {
                continue;
            }
            let matched = doc
                .frontmatter
                .deps
                .iter()
                .chain(doc.frontmatter.sources.iter())
                .any(|raw| {
                    parse_spool_ref(raw)
                        .is_some_and(|(m, id)| m == mount && item_id_filter.is_none_or(|f| f == id))
                });
            if matched {
                let locked = td
                    .evidence
                    .get(cid)
                    .is_some_and(|e| e.locked_interface_hash.is_some());
                out.push((th.clone(), cid.clone(), locked));
            }
        }
    }
    out
}

/// Update a mounted `.spool` from a local file or remote `sources` URL, returning a readable
/// statement/convention/retired diff for all pinned items and affected cards.
pub async fn spool_update(
    root: &Path,
    mount: &str,
    from_file: Option<&Path>,
    dry_run: bool,
) -> Result<SpoolUpdateReport> {
    let ws = Workspace::load(root)?;
    if let Some(reason) = ws.spools.invalid_mounts.get(mount) {
        bail!("spool mount `{mount}` in `spools.toml` is invalid: {reason}");
    }
    if let Some(ref err) = ws.spools.config_error {
        bail!("cannot update spools while `spools.toml` has errors: {err}");
    }
    let old_mount = ws
        .spools
        .get_mount(mount)
        .ok_or_else(|| anyhow!("unknown spool mount `{mount}` in `spools.toml`"))?
        .clone();

    let (new_sha256, staged_new) = if let Some(p) = from_file {
        let local_path = p.to_path_buf();
        tokio::task::spawn_blocking(move || stage_spool_file(&local_path))
            .await
            .map_err(|e| anyhow!("spool stage task failed: {e}"))??
    } else if let Some(url) = old_mount.sources.first() {
        stage_spool_url(url, None).await?
    } else {
        bail!("spool `{mount}` has no remote `sources` URL; pass `--from <file.spool>`");
    };

    let new_reader = SpoolReader::open(staged_new.path())?;
    let _guard = ScopedSpoolTimeout::arm(new_reader.interrupt_handle(), SPOOL_VALIDATE_TIMEOUT);
    let new_mf = new_reader.manifest().clone();
    if new_mf.name != old_mount.pack_name {
        bail!(
            "refusing to update spool `{mount}`: new pack_name `{}` does not match `{}`",
            new_mf.name,
            old_mount.pack_name
        );
    }
    let computed_ch = new_reader.compute_logical_content_hash()?;
    if computed_ch != new_mf.content_hash {
        bail!("new spool `{mount}` failed logical content_hash verification");
    }
    let scan_flags = new_reader.scan_for_flags()?;
    let old_reader = open_mounted_spool(&ws.spools, mount).ok().flatten();
    let old_pins = ws
        .spools
        .pins
        .get(mount)
        .cloned()
        .unwrap_or_else(|| SpoolPinsFile {
            pack_name: old_mount.pack_name.clone(),
            spool_file_sha256: old_mount.file_sha256.clone(),
            pins: BTreeMap::new(),
            suspect: BTreeMap::new(),
        });

    let mut unchanged = 0usize;
    let mut changes = Vec::new();
    let mut convention_flips = Vec::new();
    let mut next_pins = SpoolPinsFile {
        pack_name: new_mf.name.clone(),
        spool_file_sha256: new_sha256.clone(),
        pins: BTreeMap::new(),
        suspect: old_pins.suspect.clone(),
    };
    let mut affected_stale = BTreeSet::new();
    let mut affected_locked = BTreeSet::new();

    for (item_id, old_pin) in &old_pins.pins {
        let citers = find_spool_citers(&ws, mount, Some(item_id));
        let citer_labels: Vec<String> = citers.iter().map(|(t, c, _)| format!("{t}/{c}")).collect();
        match new_reader.get_item(item_id)? {
            Some(new_item) => {
                let new_pin = pin_from_item(&new_reader, &new_item);
                if new_pin.interface_hash == old_pin.interface_hash
                    && new_pin.kind == old_pin.kind
                    && new_pin.state == old_pin.state
                {
                    unchanged += 1;
                } else {
                    for (t, c, locked) in &citers {
                        let lbl = format!("{t}/{c}");
                        if *locked {
                            affected_locked.insert(lbl);
                        } else {
                            affected_stale.insert(lbl);
                        }
                    }
                    changes.push(SpoolUpdateItemChange {
                        id: item_id.clone(),
                        status: "changed",
                        detail: format!(
                            "{} -> {} (state {} -> {}, hash {} -> {})",
                            old_pin.title,
                            new_pin.title,
                            old_pin.state,
                            new_pin.state,
                            &old_pin.interface_hash[..7.min(old_pin.interface_hash.len())],
                            &new_pin.interface_hash[..7.min(new_pin.interface_hash.len())]
                        ),
                        citing_cards: citer_labels,
                    });
                    if let Some(ref ordr) = old_reader
                        && let Ok(Some(old_it)) = ordr.get_item(item_id)
                        && let (Ok(old_sc), Ok(new_sc)) = (
                            ordr.get_scope(&old_it.scope_id),
                            new_reader.get_scope(&new_item.scope_id),
                        )
                    {
                        for (k, nv) in &new_sc.defaults {
                            if let Some(ov) = old_sc.defaults.get(k)
                                && ov != nv
                            {
                                convention_flips.push(format!(
                                    "`@{mount}/{item_id}` default `{k}` flipped: `{ov}` -> `{nv}`"
                                ));
                            }
                        }
                    }
                }
                next_pins.pins.insert(item_id.clone(), new_pin);
            }
            None => {
                for (t, c, locked) in &citers {
                    let lbl = format!("{t}/{c}");
                    if *locked {
                        affected_locked.insert(lbl);
                    } else {
                        affected_stale.insert(lbl);
                    }
                }
                if let Some(ret) = new_reader.get_retired(item_id)? {
                    let tgts = if ret.targets.is_empty() {
                        "none".to_string()
                    } else {
                        ret.targets.join(", ")
                    };
                    changes.push(SpoolUpdateItemChange {
                        id: item_id.clone(),
                        status: "retired",
                        detail: format!("reason={} targets=[{tgts}] {}", ret.reason, ret.note),
                        citing_cards: citer_labels,
                    });
                } else {
                    changes.push(SpoolUpdateItemChange {
                        id: item_id.clone(),
                        status: "removed",
                        detail: format!("item `{item_id}` is no longer present in updated spool"),
                        citing_cards: citer_labels,
                    });
                }
            }
        }
    }

    drop(_guard);
    drop(new_reader);

    if !dry_run {
        commit_staged_spool(staged_new, &new_sha256)?;
        let _locks = crate::fsutil::acquire_domain_lock(root, crate::fsutil::LockDomain::Evidence)?;
        let ws_latest = Workspace::load(root)?;
        let mut cfg = ws_latest.spools.config.clone();
        if let Some(entry) = cfg.spools.get_mut(mount) {
            let changed_blob = entry.file_sha256 != new_sha256;
            entry.version = new_mf.version.clone();
            entry.file_sha256 = new_sha256.clone();
            entry.content_hash = new_mf.content_hash.clone();
            entry.scan_flags = scan_flags.clone();
            if changed_blob {
                entry.trust = SpoolTrust::Adopted;
            }
        }
        save_spools_config(root, &cfg)?;
        save_spool_pins(root, mount, &next_pins)?;
    }

    Ok(SpoolUpdateReport {
        mount: mount.to_string(),
        old_version: old_mount.version,
        new_version: new_mf.version,
        old_sha256: old_mount.file_sha256,
        new_sha256,
        unchanged,
        changes,
        convention_flips,
        affected_stale_cards: affected_stale.into_iter().collect(),
        affected_locked_cards: affected_locked.into_iter().collect(),
        scan_flags,
    })
}

pub fn spool_remove(root: &Path, mount: &str, force: bool) -> Result<usize> {
    let _locks = crate::fsutil::acquire_domain_locks(
        root,
        &[
            crate::fsutil::LockDomain::Cards,
            crate::fsutil::LockDomain::Evidence,
        ],
    )?;
    let ws = Workspace::load(root)?;
    let is_quarantined = ws.spools.invalid_mounts.contains_key(mount);
    if ws.spools.get_mount(mount).is_none() && !is_quarantined {
        bail!("unknown spool mount `{mount}` in `spools.toml`");
    }
    let citers = if is_quarantined {
        Vec::new()
    } else {
        find_spool_citers(&ws, mount, None)
    };
    if !citers.is_empty() && !force {
        bail!(
            "refusing to remove spool `{mount}`: cited by {} active card(s) (pass `--force` to detach anyway)",
            citers.len()
        );
    }
    if !ws.spools.invalid_mounts.is_empty() {
        // When removing a quarantined bad entry (or when other invalid mounts exist), remove
        // strictly from the parsed raw `spools.toml` so valid mounts stay intact and users can
        // recover from a bad entry without hand-editing `spools.toml`.
        let cfg_path = root.join("spools.toml");
        let raw_bytes = crate::fsutil::read_regular_file_bounded(&cfg_path, 16 * 1024 * 1024)
            .with_context(|| format!("read {}", cfg_path.display()))?;
        let raw = String::from_utf8(raw_bytes)?;
        let mut cfg: crate::model::SpoolsConfig = toml::from_str(&raw)?;
        cfg.spools.remove(mount);
        save_spools_config(root, &cfg)?;
    } else {
        let mut cfg = ws.spools.config.clone();
        cfg.spools.remove(mount);
        save_spools_config(root, &cfg)?;
    }
    if crate::identifiers::is_valid_spool_mount(mount) {
        remove_spool_pins(root, mount);
    }
    Ok(citers.len())
}

pub fn spool_set_trust(root: &Path, mount: &str, trust: SpoolTrust) -> Result<String> {
    let _locks = crate::fsutil::acquire_domain_lock(root, crate::fsutil::LockDomain::Evidence)?;
    let ws = Workspace::load(root)?;
    if let Some(err) = &ws.spools.config_error {
        bail!("cannot modify spool trust while `spools.toml` has errors: {err}");
    }
    let mut cfg = ws.spools.config.clone();
    let entry = cfg
        .spools
        .get_mut(mount)
        .ok_or_else(|| anyhow!("unknown spool mount `{mount}` in `spools.toml`"))?;
    entry.trust = trust;
    let sha = entry.file_sha256.clone();
    save_spools_config(root, &cfg)?;
    Ok(sha)
}

/// Pin one `@<mount>/<item_id>` item into `.evidence/_spools/<mount>.json` from its hydrated blob.
/// On miss, checks `retired` redirects and top-3 FTS hits for an actionable error message.
pub fn pin_spool_item_for_link(root: &Path, mount: &str, item_id: &str) -> Result<SpoolPinEntry> {
    let _locks = crate::fsutil::acquire_domain_lock(root, crate::fsutil::LockDomain::Evidence)?;
    let ws = Workspace::load(root)?;
    if let Some(err) = ws.spools.invalid_mounts.get(mount) {
        bail!("cannot pin item from invalid spool mount `{mount}`: {err}");
    }
    let m = ws
        .spools
        .get_mount(mount)
        .ok_or_else(|| anyhow!("unknown spool mount `{mount}` in `spools.toml`"))?;
    let Some(reader) = open_mounted_spool(&ws.spools, mount)? else {
        if let Some(existing) = ws.spools.get_pin(mount, item_id) {
            return Ok(existing.clone());
        }
        bail!(
            "spool `{mount}` is not hydrated locally; run `autocrank spool fetch {mount}` before linking `@{mount}/{item_id}`"
        );
    };
    let Some(item) = reader.get_item(item_id)? else {
        if let Some(ret) = reader.get_retired(item_id)? {
            bail!(
                "spool item `@{mount}/{item_id}` was retired ({}): replacements [{}]",
                ret.reason,
                ret.targets.join(", ")
            );
        }
        let sugg = reader.search_fts(mount, item_id, 3).unwrap_or_default();
        if sugg.is_empty() {
            bail!("unknown spool item `@{mount}/{item_id}`");
        }
        let hints: Vec<String> = sugg
            .iter()
            .map(|h| format!("@{}/{} ({})", h.mount, h.id, h.title))
            .collect();
        bail!(
            "unknown spool item `@{mount}/{item_id}`; closest matches: {}",
            hints.join(", ")
        );
    };
    let pin = pin_from_item(&reader, &item);
    let mut pf = ws
        .spools
        .pins
        .get(mount)
        .cloned()
        .unwrap_or_else(|| SpoolPinsFile {
            pack_name: m.pack_name.clone(),
            spool_file_sha256: m.file_sha256.clone(),
            pins: BTreeMap::new(),
            suspect: BTreeMap::new(),
        });
    pf.pack_name = m.pack_name.clone();
    pf.spool_file_sha256 = m.file_sha256.clone();
    pf.pins.insert(item_id.to_string(), pin.clone());
    save_spool_pins(root, mount, &pf)?;
    Ok(pin)
}

pub fn set_spool_item_suspect(
    root: &Path,
    mount: &str,
    item_id: &str,
    reason: &str,
    clear: bool,
) -> Result<()> {
    if !crate::identifiers::is_valid_spool_mount(mount) {
        bail!("invalid spool mount `{mount}`");
    }
    let _locks = crate::fsutil::acquire_domain_lock(root, crate::fsutil::LockDomain::Evidence)?;
    let ws = Workspace::load(root)?;
    if let Some(err) = ws.spools.invalid_mounts.get(mount) {
        bail!("spool mount `{mount}` in `spools.toml` is invalid: {err}");
    }
    let m = ws
        .spools
        .get_mount(mount)
        .ok_or_else(|| anyhow!("unknown spool mount `{mount}` in `spools.toml`"))?;
    let mut pf = ws
        .spools
        .pins
        .get(mount)
        .cloned()
        .unwrap_or_else(|| SpoolPinsFile {
            pack_name: m.pack_name.clone(),
            spool_file_sha256: m.file_sha256.clone(),
            pins: BTreeMap::new(),
            suspect: BTreeMap::new(),
        });
    if clear {
        pf.suspect.remove(item_id);
    } else {
        if !pf.pins.contains_key(item_id)
            && let Ok(pin) = pin_spool_item_for_link(root, mount, item_id)
        {
            pf.pins.insert(item_id.to_string(), pin);
        }
        let clean_reason = if reason.trim().is_empty() {
            "Flagged as suspect".to_string()
        } else {
            reason.trim().to_string()
        };
        pf.suspect.insert(
            item_id.to_string(),
            SpoolSuspectRecord {
                reason: clean_reason,
                flagged_at: Utc::now().to_rfc3339(),
            },
        );
    }
    save_spool_pins(root, mount, &pf)?;
    Ok(())
}

fn map_epistemic_state_to_spool(state: EpistemicState, kind: CardKind) -> &'static str {
    match kind {
        CardKind::Definition | CardKind::Example => "ok",
        CardKind::DeadEnd => "unverified",
        CardKind::Claim => match state {
            EpistemicState::FormalProved => "formal",
            EpistemicState::HumanVerified => "verified",
            EpistemicState::RefereedPass => "pass",
            _ => "unverified",
        },
    }
}

fn vendor_external_spool_defs(
    ws: &Workspace,
    spec: &mut SpoolBuildSpec,
    from_item_id: &str,
    ext_mount: &str,
    ext_id: &str,
) -> Result<()> {
    let Some(m) = ws.spools.get_mount(ext_mount) else {
        return Ok(());
    };
    let Some(reader) = open_mounted_spool(&ws.spools, ext_mount)? else {
        return Ok(());
    };
    let Some(root_item) = reader.get_item(ext_id)? else {
        return Ok(());
    };
    let mut to_vendor = Vec::new();
    if root_item.kind.eq_ignore_ascii_case("definition") {
        to_vendor.push(root_item.clone());
    }
    to_vendor.extend(reader.collect_definition_closure(ext_id, 32)?);

    for vitem in to_vendor {
        let op = if vitem.origin_pack.is_empty() {
            m.pack_name.clone()
        } else {
            vitem.origin_pack.clone()
        };
        let oi = if vitem.origin_id.is_empty() {
            vitem.id.clone()
        } else {
            vitem.origin_id.clone()
        };
        let stub_id = format!("vendor:{op}:{oi}");
        let v_scope_id = format!("vendor:{op}:{}", vitem.scope_id);
        if !spec.scopes.contains_key(&v_scope_id)
            && let Ok(mut sc) = reader.get_scope(&vitem.scope_id)
        {
            sc.scope_id = v_scope_id.clone();
            spec.scopes.insert(v_scope_id.clone(), sc);
        }
        spec.items
            .entry(stub_id.clone())
            .or_insert_with(|| SpoolItem {
                id: stub_id.clone(),
                slug: vitem.slug.clone(),
                kind: "definition".to_string(),
                title: vitem.title.clone(),
                statement: vitem.statement.clone(),
                interface_hash: vitem.interface_hash.clone(),
                full_hash: vitem.full_hash.clone(),
                exported: false,
                origin_pack: op.clone(),
                origin_id: oi.clone(),
                state: vitem.state.clone(),
                taints: vitem.taints.clone(),
                waived_gap: vitem.waived_gap,
                scope_id: v_scope_id,
                locator: vitem.locator.clone(),
                aliases_text: String::new(),
            });
        spec.deps.push(SpoolDep {
            from_id: from_item_id.to_string(),
            to_id: stub_id,
            origin_pack: op,
            origin_id: oi,
        });
    }
    Ok(())
}

/// Pack settled (or explicitly selected) threads from this workspace into a deterministic
/// `kind = "cards"` `.spool` file with vendored transitive `DEF` stubs.
fn try_rewrite_wikilink_at(
    text: &str,
    i: usize,
    owner_thread: &str,
    packed_ids: &BTreeMap<(String, String), String>,
) -> Option<(String, usize)> {
    let bytes = text.as_bytes();
    let n = bytes.len();
    if !text[i..].starts_with("[[") || crate::katex_lint::is_escaped_backslash_parity(bytes, i) {
        return None;
    }
    let line_end = text[i + 2..].find('\n').map_or(n, |rel| i + 2 + rel);
    let rel_end = text[i + 2..line_end].find("]]")?;
    let inner = &text[i + 2..i + 2 + rel_end];
    if inner.contains('[') || inner.contains(']') {
        return None;
    }
    let (target, label_opt) = match inner.split_once('|') {
        Some((t, l)) => (t.trim(), Some(l)),
        None => (inner.trim(), None),
    };
    if target.starts_with('@') || target.contains('#') {
        return None;
    }
    let (rt, rc) = crate::identifiers::parse_card_ref(owner_thread, target);
    let self_id = packed_ids.get(&(rt.to_string(), rc.to_string()))?;
    let mut repl = format!("[[@self/{self_id}");
    if let Some(lbl) = label_opt {
        repl.push('|');
        repl.push_str(lbl);
    }
    repl.push_str("]]");
    Some((repl, i + 2 + rel_end + 2))
}

fn rewrite_packed_wikilinks(
    text: &str,
    owner_thread: &str,
    packed_ids: &BTreeMap<(String, String), String>,
) -> String {
    if !text.contains("[[") {
        return text.to_string();
    }
    let spans = crate::katex_lint::scan_markdown_math_spans(text, None);
    let n = text.len();
    let mut out = String::with_capacity(n);
    let mut i = 0usize;
    let mut span_idx = 0usize;
    let mut fence: Option<(u8, usize)> = None;

    while i < n {
        while span_idx < spans.len() && spans[span_idx].end <= i {
            span_idx += 1;
        }
        if span_idx < spans.len() && i == spans[span_idx].start {
            let sp = &spans[span_idx];
            out.push_str(&text[sp.start..sp.end]);
            i = sp.end;
            span_idx += 1;
            continue;
        }
        if let Some(next_i) = crate::katex_lint::advance_code_or_fence(text, i, &mut fence) {
            out.push_str(&text[i..next_i]);
            i = next_i;
            continue;
        }
        if let Some((repl, next_i)) = try_rewrite_wikilink_at(text, i, owner_thread, packed_ids) {
            out.push_str(&repl);
            i = next_i;
            continue;
        }
        let Some(ch) = text[i..].chars().next() else {
            break;
        };
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

pub fn spool_pack(root: &Path, opts: &SpoolPackOptions) -> Result<SpoolPackOutcome> {
    let ws = Workspace::load(root)?;
    let ws_eval = evaluate_workspace(&ws);

    let selected_threads: Vec<String> = if opts.threads.is_empty() {
        ws.threads
            .iter()
            .filter(|(_, td)| td.config.status == ThreadStatus::Settled)
            .map(|(slug, _)| slug.clone())
            .collect()
    } else {
        for t in &opts.threads {
            if !ws.threads.contains_key(t) {
                bail!("unknown thread `{t}`");
            }
        }
        opts.threads.clone()
    };
    if selected_threads.is_empty() {
        bail!("no threads to pack (settle a thread first or pass explicit thread slugs)");
    }

    let raw_name = opts
        .pack_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(String::from)
        .unwrap_or_else(|| crate::workspace::slugify(&ws.config.name));
    if !is_valid_spool_mount(&raw_name) {
        bail!("invalid pack name `{raw_name}`");
    }

    let built_at = opts.built_at.clone().unwrap_or_else(|| {
        std::env::var("SOURCE_DATE_EPOCH")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| Utc::now().to_rfc3339())
    });

    let mut spec = SpoolBuildSpec {
        name: raw_name.clone(),
        kind: "cards".to_string(),
        version: opts.version.clone().unwrap_or_else(|| "0.1.0".to_string()),
        built_at,
        cite_key: opts.cite_key.clone(),
        citation: opts
            .citation
            .clone()
            .or_else(|| Some(ws.config.name.clone())),
        ..Default::default()
    };

    let multi_thread = selected_threads.len() > 1;
    let item_id_for = |th: &str, cid: &str| -> String {
        if multi_thread {
            format!("{th}:{cid}")
        } else {
            cid.to_string()
        }
    };
    let selected_set: BTreeSet<&str> = selected_threads.iter().map(String::as_str).collect();
    let mut packed_ids: BTreeMap<(String, String), String> = BTreeMap::new();
    for th in &selected_threads {
        for (cid, doc) in &ws.threads[th].claims {
            if doc.frontmatter.lifecycle == Lifecycle::Active
                && doc.frontmatter.kind != CardKind::DeadEnd
            {
                packed_ids.insert((th.clone(), cid.clone()), item_id_for(th, cid));
            }
        }
    }

    for th in &selected_threads {
        let td = &ws.threads[th];
        let te = &ws_eval.threads[th];
        let eff_scope = resolve_thread_ambient_scope(&ws.conventions, Some(&td.conventions));
        let mut symbols = BTreeMap::new();
        for (k, (cv, _, _)) in ws.effective_conventions(th) {
            let tex_exp = cv
                .effective_tex_macro(&k)
                .map(|(_, e)| e)
                .unwrap_or_default();
            let typst_exp = cv
                .effective_typst_macro(&k)
                .map(|(_, e)| e)
                .unwrap_or_default();
            let expanded_tex = cv.normalized_expanded_tex().unwrap_or("").to_string();
            let expanded_typst = cv
                .expanded_typst
                .as_deref()
                .map(str::trim)
                .unwrap_or("")
                .to_string();
            symbols.insert(
                k.clone(),
                SpoolSymbol {
                    scope_id: th.clone(),
                    stem: k,
                    tex: tex_exp,
                    typst: typst_exp,
                    definition: cv.definition.clone(),
                    expanded_tex,
                    expanded_typst,
                },
            );
        }
        spec.scopes.insert(
            th.clone(),
            SpoolScope {
                scope_id: th.clone(),
                standing_assumptions: eff_scope.standing_assumptions.unwrap_or_default(),
                defaults: eff_scope.defaults,
                symbols,
            },
        );

        for (cid, doc) in &td.claims {
            if doc.frontmatter.lifecycle != Lifecycle::Active
                || doc.frontmatter.kind == CardKind::DeadEnd
            {
                continue;
            }
            let st = &te.states[cid];
            if let Some(reason) = st.blocker_reason() {
                bail!("refusing to pack `{th}/{cid}`: {reason}");
            }
            let blocking_taints: Vec<&str> = st
                .taint_entries
                .iter()
                .filter(|t| {
                    matches!(
                        t.category,
                        TaintCategory::Structural | TaintCategory::SuspectSource
                    )
                })
                .map(|t| t.message.as_str())
                .collect();
            if !blocking_taints.is_empty() {
                bail!(
                    "refusing to pack `{th}/{cid}`: {}",
                    blocking_taints.join("; ")
                );
            }
            let id = item_id_for(th, cid);
            let taints: Vec<SpoolTaintEntry> = st
                .taint_entries
                .iter()
                .map(|t| SpoolTaintEntry {
                    category: t.category.as_str().to_string(),
                    message: t.message.clone(),
                })
                .collect();
            let waived_gap = st.referee_gap_waived;
            spec.items.insert(
                id.clone(),
                SpoolItem {
                    id: id.clone(),
                    slug: cid.clone(),
                    kind: doc.frontmatter.kind.label().to_string(),
                    title: doc.frontmatter.title.clone(),
                    statement: rewrite_packed_wikilinks(&doc.statement_section, th, &packed_ids),
                    interface_hash: st.interface_hash.clone(),
                    full_hash: st.merkle_hash.clone(),
                    exported: td.config.exports.is_empty()
                        || td.config.exports.iter().any(|e| e == cid),
                    origin_pack: raw_name.clone(),
                    origin_id: id.clone(),
                    state: map_epistemic_state_to_spool(st.state, doc.frontmatter.kind).to_string(),
                    taints,
                    waived_gap,
                    scope_id: th.clone(),
                    locator: doc.frontmatter.title.clone(),
                    aliases_text: cid.replace('-', " "),
                },
            );
            let (_, _, notes_txt) =
                crate::workspace::split_body_sections_for_kind(&doc.body, doc.frontmatter.kind);
            let packed_notes = if opts.include_notes {
                rewrite_packed_wikilinks(&notes_txt, th, &packed_ids)
            } else {
                String::new()
            };
            spec.bodies.insert(
                id.clone(),
                SpoolBody {
                    item_id: id.clone(),
                    proof_or_prose: rewrite_packed_wikilinks(&doc.proof_section, th, &packed_ids),
                    notes: packed_notes,
                },
            );

            for raw_dep in &doc.frontmatter.deps {
                if let Some((ext_mount, ext_id)) = parse_spool_ref(raw_dep) {
                    vendor_external_spool_defs(&ws, &mut spec, &id, ext_mount, ext_id)?;
                } else {
                    let (dt, dc) = crate::identifiers::parse_card_ref(th, raw_dep);
                    if selected_set.contains(dt) {
                        spec.deps.push(SpoolDep {
                            from_id: id.clone(),
                            to_id: item_id_for(dt, dc),
                            origin_pack: raw_name.clone(),
                            origin_id: item_id_for(dt, dc),
                        });
                    }
                }
            }
        }
    }

    let summary = build_spool_file(&opts.out_path, &spec)?;
    let fname = opts
        .out_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("pack.spool");
    let handoff_cmd = format!("autocrank spool add {fname}");
    Ok(SpoolPackOutcome {
        out_path: opts.out_path.clone(),
        pack_name: raw_name,
        summary,
        handoff_cmd,
    })
}

pub fn spool_bundle(root: &Path, out_dir: &Path) -> Result<Vec<(String, PathBuf)>> {
    let ws = Workspace::load(root)?;
    if let Some(err) = &ws.spools.config_error {
        bail!("refusing to bundle spools while `spools.toml` has errors: {err}");
    }
    fs::create_dir_all(out_dir)?;
    let mut copied = Vec::new();
    for (mount, m) in &ws.spools.config.spools {
        if !crate::identifiers::is_valid_spool_mount(mount) {
            bail!("invalid spool mount `{mount}` in `spools.toml`");
        }
        let Some(blob) = find_hydrated_spool_blob(&m.file_sha256) else {
            bail!(
                "spool `{mount}` is not downloaded locally; run `autocrank spool fetch {mount}` before bundling"
            );
        };
        let short: String = m.file_sha256.chars().take(8).collect();
        let dest = out_dir.join(format!("{mount}-{short}.spool"));
        fs::copy(&blob, &dest)
            .with_context(|| format!("copy spool `{mount}` to {}", dest.display()))?;
        copied.push((mount.clone(), dest));
    }
    Ok(copied)
}

fn statement_uses_macro(stmt: &str, stem: &str) -> bool {
    let needle = format!("\\{stem}");
    let bytes = stmt.as_bytes();
    let mut pos = 0usize;
    while let Some(rel) = stmt[pos..].find(&needle) {
        let end = pos + rel + needle.len();
        let next_alpha = end < bytes.len() && bytes[end].is_ascii_alphabetic();
        if !next_alpha {
            return true;
        }
        pos = end;
    }
    false
}

fn adopt_and_wire_spool_symbols(
    ws: &Workspace,
    thread: &str,
    slug: &str,
    mount: &str,
    rewritten_stmt: &str,
    sc: &crate::spool::SpoolScope,
    notes_lines: &mut Vec<String>,
) {
    let eff_convs = ws.effective_conventions(thread);
    for sym in sc.symbols.values() {
        if !statement_uses_macro(rewritten_stmt, &sym.stem) {
            continue;
        }
        if let Some((local_cv, _, _)) = eff_convs.get(&sym.stem) {
            let local_tex_owned = local_cv
                .effective_tex_macro(&sym.stem)
                .map(|(_, e)| e)
                .unwrap_or_else(|| local_cv.tex.clone().unwrap_or_default());
            let local_tex = local_tex_owned.trim();
            let local_def = local_cv.definition.trim();
            let same_tex = local_tex == sym.tex.trim();
            let same_def = local_def == sym.definition.trim() || sym.definition.trim().is_empty();
            if !(same_tex && same_def) {
                notes_lines.push(format!(
                    "Notation conflict: `\\{}` already exists locally (`{}`), while `@{mount}` defines it as `{}`. Check the statement above or adopt under an alias.",
                    sym.stem,
                    if local_tex.is_empty() { local_def } else { local_tex },
                    if sym.tex.trim().is_empty() { sym.definition.trim() } else { sym.tex.trim() },
                ));
            } else {
                let _ = update_claim_link(
                    &ws.root,
                    thread,
                    slug,
                    CardLinkField::Conventions,
                    &sym.stem,
                    true,
                );
            }
            continue;
        }
        if adopt_spool_symbol(&ws.root, Some(thread), mount, &sym.stem, None).is_ok() {
            let _ = update_claim_link(
                &ws.root,
                thread,
                slug,
                CardLinkField::Conventions,
                &sym.stem,
                true,
            );
        }
    }
}

/// Copy a mounted spool item into an editable local card in `thread` (optionally rewiring active
/// workspace citers from `@<mount>/<item_id>` to `<thread>/<slug>`).
/// Rewrites `[[@self/<id>` links to `[[@<mount>/<id>`, auto-adopts non-colliding macros used in
/// the statement into thread conventions, and wires direct spool dependencies.
pub fn adopt_spool_item_into_thread(
    root: &Path,
    thread: &str,
    mount: &str,
    item_id: &str,
    explicit_slug: Option<&str>,
    rewire: bool,
) -> Result<(String, PathBuf, usize)> {
    if !is_valid_slug(thread) {
        bail!("invalid thread slug `{thread}`");
    }
    let _locks = crate::fsutil::acquire_domain_locks(
        root,
        &[
            crate::fsutil::LockDomain::Cards,
            crate::fsutil::LockDomain::Evidence,
            crate::fsutil::LockDomain::Conventions,
        ],
    )?;
    let ws = Workspace::load(root)?;
    let Some(td) = ws.threads.get(thread) else {
        bail!("unknown thread `{thread}`");
    };
    if td.config.status == ThreadStatus::Settled {
        bail!("thread `{thread}` is settled; reopen it before copying a spool item into it");
    }
    let Some(reader) = open_mounted_spool(&ws.spools, mount)? else {
        bail!(
            "spool `{mount}` is not downloaded locally; run `autocrank spool fetch {mount}` first"
        );
    };
    let item = reader
        .get_item_loose(item_id)?
        .ok_or_else(|| anyhow!("unknown spool item `@{mount}/{item_id}`"))?;
    let canonical_id = item.id.clone();
    let card_kind = match item.kind.to_ascii_lowercase().as_str() {
        "definition" | "entry" => CardKind::Definition,
        "example" => CardKind::Example,
        _ => CardKind::Claim,
    };
    let rewritten_stmt_full = item.statement.replace("[[@self/", &format!("[[@{mount}/"));
    let rewritten_stmt = if rewritten_stmt_full.len() > 60_000 {
        let mut end = 60_000;
        while end > 0 && !rewritten_stmt_full.is_char_boundary(end) {
            end -= 1;
        }
        format!(
            "{}\n\n[Truncated after 60 KB; see `@{mount}/{canonical_id}` for full text.]",
            &rewritten_stmt_full[..end]
        )
    } else {
        rewritten_stmt_full
    };
    let scope_opt = reader.get_scope(&item.scope_id).ok();
    let body_opt = reader.get_body(&canonical_id).ok().flatten();
    let direct_deps = reader.list_deps(&canonical_id).unwrap_or_default();
    let is_cards_spool = ws
        .spools
        .get_mount(mount)
        .is_some_and(|m| m.kind == "cards");
    let locator = reader.manifest().format_locator(&item);
    let upstream_url = reader.manifest().format_item_url(&item);

    let mut prov_parts = vec![
        format!("pack `{}`", reader.manifest().name),
        format!("kind `{}`", item.kind),
        format!(
            "interface `{}`",
            &item.interface_hash[..7.min(item.interface_hash.len())]
        ),
    ];
    if !reader.manifest().version.trim().is_empty() {
        prov_parts.push(format!("version `{}`", reader.manifest().version.trim()));
    }
    if !locator.trim().is_empty() {
        prov_parts.push(format!("locator `{locator}`"));
    }
    let mut notes_lines = vec![format!(
        "Adopted from `@{mount}/{canonical_id}` ({}).",
        prov_parts.join(", ")
    )];
    if let Some(url) = upstream_url {
        notes_lines.push(format!("Upstream URL: {url}"));
    }
    if let Some(ref sc) = scope_opt {
        let thread_eff = crate::conventions::resolve_thread_ambient_scope(
            &ws.conventions,
            Some(&td.conventions),
        );
        let conflicts = crate::conventions::detect_scope_default_conflicts(
            &format!("thread {thread}"),
            &thread_eff,
            &[(format!("@{mount}/{canonical_id}"), sc.to_ambient_scope())],
        );
        for c in conflicts {
            notes_lines.push(format!(
                "Convention note: `{}` differs from `@{mount}` (thread uses `{}`, spool uses `{}`).",
                c.key, c.left_value, c.right_value
            ));
        }
    }

    let preferred_slug = explicit_slug
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .or_else(|| {
            let cand = item.slug.trim();
            (is_valid_slug(cand) && !td.claims.contains_key(cand)).then_some(cand)
        });
    let (slug, path) = create_card_with_seed(
        root,
        thread,
        &item.title,
        card_kind,
        preferred_slug,
        Some(&rewritten_stmt),
        None,
    )?;

    // Auto-adopt non-colliding macros used in the copied statement into the target thread,
    // and note any local macro collision in `## Notes` so nothing fails silently.
    if let Some(ref sc) = scope_opt {
        adopt_and_wire_spool_symbols(
            &ws,
            thread,
            &slug,
            mount,
            &rewritten_stmt,
            sc,
            &mut notes_lines,
        );
    }

    // Wire ONLY formal `deps` table edges into card sources/deps + pins (do not auto-wire
    // prose `[[@mount/...]]` wiki hyperlinks, which would flood sources and pin files).
    let link_field = if is_cards_spool {
        CardLinkField::Deps
    } else {
        CardLinkField::Sources
    };
    let refs_to_wire: BTreeSet<String> = direct_deps.into_iter().map(|d| d.to_id).collect();
    for dep_id in refs_to_wire {
        let dep_ref = format!("@{mount}/{dep_id}");
        if pin_spool_item_for_link(root, mount, &dep_id).is_ok() {
            let _ = update_claim_link(root, thread, &slug, link_field, &dep_ref, true);
        }
    }

    // Preserve proof_or_prose from spool body (demoting `## ` headings so card structure stays valid)
    // and append provenance + standing-setup conflict notes under `## Notes`.
    let raw = fs::read_to_string(&path)?;
    if let Some(body) = body_opt {
        let prose = body
            .proof_or_prose
            .trim()
            .replace("[[@self/", &format!("[[@{mount}/"));
        if !prose.is_empty() {
            let truncated = prose.len() > 24_000;
            let slice = if truncated {
                let mut end = 24_000;
                while end > 0 && !prose.is_char_boundary(end) {
                    end -= 1;
                }
                &prose[..end]
            } else {
                prose.as_str()
            };
            let demoted = crate::workspace::demote_h2_outside_fences(slice);
            let clipped = if truncated {
                format!(
                    "{demoted}\n\n[Truncated after 24 KB; inspect `@{mount}/{canonical_id}` for full body.]"
                )
            } else {
                demoted
            };
            notes_lines.push(format!("\n### Imported proof / prose\n\n{clipped}"));
        }
    }
    let updated = format!("{}\n\n{}\n", raw.trim_end(), notes_lines.join("\n"));
    crate::fsutil::atomic_write_bytes(&path, updated.as_bytes())?;

    let mut rewired = 0usize;
    if rewire {
        let old_ref = format!("@{mount}/{canonical_id}");
        let citers = find_spool_citers(&ws, mount, Some(&canonical_id));
        for (ct, cc, locked) in citers {
            if locked {
                continue;
            }
            let target_ref = if ct == thread {
                slug.clone()
            } else {
                format!("{thread}/{slug}")
            };
            let _ = update_claim_link(root, &ct, &cc, CardLinkField::Deps, &old_ref, false);
            let _ = update_claim_link(root, &ct, &cc, CardLinkField::Sources, &old_ref, false);
            if update_claim_link(root, &ct, &cc, CardLinkField::Deps, &target_ref, true).is_ok() {
                rewired += 1;
            }
        }
    }
    Ok((slug, path, rewired))
}

/// Adopt a symbol definition/macro from a mounted spool into root or thread `conventions.toml`
/// with unhashed `origin = "@<mount>/<stem>"`.
pub fn adopt_spool_symbol(
    root: &Path,
    scope_thread: Option<&str>,
    mount: &str,
    stem: &str,
    alias: Option<&str>,
) -> Result<(String, String, String, String)> {
    let _locks = crate::fsutil::acquire_domain_lock(root, crate::fsutil::LockDomain::Conventions)?;
    let ws = Workspace::load(root)?;
    if let Some(th) = scope_thread
        && let Some(td) = ws.threads.get(th)
        && td.config.status == ThreadStatus::Settled
    {
        bail!("thread `{th}` is settled; reopen it before modifying conventions");
    }
    let Some(reader) = open_mounted_spool(&ws.spools, mount)? else {
        bail!("spool `{mount}` is not downloaded locally");
    };
    let hits = reader.suggest_symbols(mount, stem, 20)?;
    let sym = hits
        .into_iter()
        .find(|s| s.stem == stem)
        .ok_or_else(|| anyhow!("symbol `{stem}` not found in spool `{mount}`"))?;
    let key = alias
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(&sym.stem)
        .to_string();
    let tex_str = sym.tex.trim().to_string();
    let typst_str = sym.typst.trim().to_string();
    let exp_tex_str = sym.expanded_tex.trim().to_string();
    let exp_typst_str = sym.expanded_typst.trim().to_string();
    if !tex_str.is_empty() && !key.bytes().all(|b| b.is_ascii_alphabetic()) {
        bail!(
            "macro alias `{key}` must contain only ASCII letters (A-Z, a-z) so LaTeX and KaTeX can parse \\{key}"
        );
    }
    if let Some(reason) =
        crate::spool::lint::validate_adoptable_spool_macro(&key, &tex_str, &exp_tex_str)
    {
        bail!("refusing to adopt unsafe spool macro `{key}`: {reason}");
    }
    if let Some(reason) =
        crate::spool::lint::validate_adoptable_spool_typst_macro(&key, &typst_str, &exp_typst_str)
    {
        bail!("refusing to adopt unsafe spool Typst macro `{key}`: {reason}");
    }
    let conv_to_entry = |k: &str, cv: &crate::model::Convention| -> (String, String, String) {
        let (stem, tex) = match cv.effective_tex_macro(k) {
            Some((cmd, exp)) => (cmd.trim_start_matches('\\').to_string(), exp),
            None => (k.to_string(), cv.tex.clone().unwrap_or_default()),
        };
        (stem, tex, cv.expanded_tex.clone().unwrap_or_default())
    };
    let check_scope_cycle = |existing: Vec<(String, String, String)>| -> Result<()> {
        let mut entries: Vec<(String, String, String)> = existing
            .into_iter()
            .filter(|(k, _, _)| k.as_str() != key)
            .collect();
        entries.push((key.clone(), tex_str.clone(), exp_tex_str.clone()));
        let (cyclic_stems, _) = crate::spool::lint::analyze_scope_macro_cycles(
            entries
                .iter()
                .map(|(k, t, e)| (k.as_str(), t.as_str(), e.as_str())),
        );
        if cyclic_stems.contains(&key) {
            bail!(
                "refusing to adopt spool macro `\\{key}`: introduces a macro expansion cycle with existing conventions"
            );
        }
        Ok(())
    };
    match scope_thread {
        Some(th) => {
            let entries = ws
                .effective_conventions(th)
                .into_iter()
                .map(|(k, (cv, _, _))| conv_to_entry(&k, cv))
                .collect();
            check_scope_cycle(entries)?;
        }
        None => {
            let root_entries = ws
                .conventions
                .symbols
                .iter()
                .map(|(k, cv)| conv_to_entry(k, cv))
                .collect();
            check_scope_cycle(root_entries)?;
            for th in ws.threads.keys() {
                let th_entries = ws
                    .effective_conventions(th)
                    .into_iter()
                    .map(|(k, (cv, _, _))| conv_to_entry(&k, cv))
                    .collect();
                check_scope_cycle(th_entries)?;
            }
        }
    }
    let target_syms = match scope_thread {
        Some(th) => ws.threads.get(th).map(|td| &td.conventions.symbols),
        None => Some(&ws.conventions.symbols),
    };
    if let Some(existing) = target_syms.and_then(|m| m.get(&key)) {
        let existing_tex = existing
            .effective_tex_macro(&key)
            .map(|(_, e)| e)
            .unwrap_or_else(|| existing.tex.clone().unwrap_or_default());
        let existing_exp_typst = existing
            .expanded_typst
            .as_deref()
            .map(str::trim)
            .unwrap_or("");
        let same_def = existing.definition.trim() == sym.definition.trim();
        let same_tex = existing_tex.trim() == tex_str;
        let same_exp = existing.normalized_expanded_tex().unwrap_or("") == exp_tex_str;
        let same_exp_typst = existing_exp_typst == exp_typst_str;
        if !same_def || !same_tex || !same_exp || !same_exp_typst {
            bail!(
                "convention `{key}` already exists with a different definition; pass an explicit alias instead of overwriting it"
            );
        }
    }
    upsert_convention_entry(
        root,
        scope_thread,
        &key,
        ConventionEntryInput {
            symbol: "",
            definition: &sym.definition,
            katex_macro: None,
            source_notation: None,
            tex: (!tex_str.is_empty()).then_some(tex_str.clone()),
            expanded_tex: (!exp_tex_str.is_empty()).then_some(exp_tex_str),
            typst: (!typst_str.is_empty()).then_some(typst_str.clone()),
            expanded_typst: (!exp_typst_str.is_empty()).then_some(exp_typst_str),
            origin: Some(format!("@{mount}/{stem}")),
        },
    )?;
    Ok((key, tex_str, typst_str, sym.definition.trim().to_string()))
}

/// Extract all `[[@mount/id]]` / `[[@mount/id|label]]` spool references from card statement/proof
/// (outside math and code spans) and optionally auto-wire them into `deps` or `sources`.
pub fn extract_body_spool_refs(statement: &str, proof: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    for section in [statement, proof] {
        for target in crate::markdown::extract_trail_refs(section) {
            if let Some((m, id)) = parse_spool_ref(&target)
                && seen.insert((m.to_string(), id.to_string()))
            {
                out.push((m.to_string(), id.to_string()));
            }
        }
    }
    out
}
