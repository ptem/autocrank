use super::headings::heading_kind_label;
use super::model::{
    CardEnvKind, CardRenderMode, PaperItem, PaperManifest, PaperSection, ProseStashFile,
    StashedProseEntry, load_paper_manifest, manuscript_dir, read_optional_file,
};
use super::slots::{SlotEditRequest, update_slot_block_in_file};
use super::sync::ParsedManuscriptSource;
use crate::merkle::{WorkspaceEvaluation, parse_card_ref};
use crate::model::{CardKind, Lifecycle};
use crate::workspace::Workspace;
use anyhow::{Result, bail};
use chrono::Utc;
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub fn next_unique_id(prefix: &str, existing: &[String]) -> String {
    let mut n = 1usize;
    loop {
        let cand = format!("{prefix}-{n}");
        if !existing.iter().any(|x| x == &cand) {
            return cand;
        }
        n += 1;
    }
}

pub fn heading_id_prefix(level: u8) -> &'static str {
    match level {
        1 => "sec",
        2 => "sub",
        _ => "subsub",
    }
}

pub fn default_heading_title(level: u8) -> String {
    format!("New {}", heading_kind_label(level))
}

pub fn collect_all_prose_ids(manifest: &PaperManifest) -> Vec<String> {
    let mut ids = Vec::new();
    for s in &manifest.sections {
        for it in &s.items {
            if let PaperItem::Prose { prose, .. } = it {
                ids.push(prose.clone());
            }
        }
        for sb in &s.subsections {
            for it in &sb.items {
                if let PaperItem::Prose { prose, .. } = it {
                    ids.push(prose.clone());
                }
            }
        }
    }
    ids
}

fn normalize_section_id(ckey: &str) -> &str {
    if let Some(sec_id) = ckey.strip_prefix("sec:") {
        sec_id
    } else if let Some(rest) = ckey.strip_prefix("sub:")
        && let Some((_sec_id, sub_id)) = rest.split_once(':')
    {
        sub_id
    } else {
        ckey
    }
}

pub fn container_items_mut<'a>(
    manifest: &'a mut PaperManifest,
    ckey: &str,
) -> Option<&'a mut Vec<PaperItem>> {
    let target = normalize_section_id(ckey);
    manifest
        .sections
        .iter_mut()
        .find(|s| s.id == target)
        .map(|s| &mut s.items)
}

/// Resolve an item key (exact `slot_id`, exact `prose_id`, or unambiguous `thread/card` ref)
/// to `(section_index, item_index)` inside a normalized `PaperManifest`.
pub fn find_item_location(manifest: &PaperManifest, key: &str) -> Result<(usize, usize)> {
    let target = key.trim();
    if target.is_empty() {
        bail!("empty item identifier");
    }
    for (si, sec) in manifest.sections.iter().enumerate() {
        for (ii, it) in sec.items.iter().enumerate() {
            match it {
                PaperItem::Prose { prose, .. } if prose == target => return Ok((si, ii)),
                PaperItem::Card { .. } if it.effective_slot_id().as_deref() == Some(target) => {
                    return Ok((si, ii));
                }
                _ => {}
            }
        }
    }
    let mut card_matches = Vec::new();
    for (si, sec) in manifest.sections.iter().enumerate() {
        for (ii, it) in sec.items.iter().enumerate() {
            if let PaperItem::Card { card, mode, .. } = it
                && card == target
            {
                card_matches.push((si, ii, *mode));
            }
        }
    }
    match card_matches.len() {
        1 => Ok((card_matches[0].0, card_matches[0].1)),
        0 => bail!("item `{target}` not found in manuscript"),
        _ => {
            // Prefer the statement-bearing slot when unambiguous.
            let non_proof: Vec<_> = card_matches
                .iter()
                .filter(|(_, _, m)| *m != CardRenderMode::Proof)
                .collect();
            if non_proof.len() == 1 {
                Ok((non_proof[0].0, non_proof[0].1))
            } else {
                bail!("ambiguous card `{target}` matches multiple slots; pass an explicit slot id")
            }
        }
    }
}

pub fn stash_prose_items(
    items: &[PaperItem],
    parsed: &ParsedManuscriptSource,
    from_section: &str,
    stash: &mut ProseStashFile,
) {
    for it in items {
        if let PaperItem::Prose { prose, label, .. } = it {
            let text = parsed
                .prose_blocks
                .get(prose)
                .map(|p| p.text.clone())
                .unwrap_or_default();
            if !text.trim().is_empty() {
                stash.entries.push(StashedProseEntry {
                    id: format!("stash-{}-{}", prose, Utc::now().timestamp_millis()),
                    label: label.clone().unwrap_or_else(|| from_section.to_string()),
                    text,
                    from_section: from_section.to_string(),
                    stashed_at: Utc::now(),
                });
            }
        }
    }
}

pub(super) fn ensure_appendix_section(
    manifest: &mut PaperManifest,
    preferred_id: Option<&str>,
) -> String {
    manifest.normalize_headings();
    if let Some(pref) = preferred_id.map(str::trim).filter(|s| !s.is_empty())
        && let Some(sec) = manifest.sections.iter_mut().find(|s| s.id == pref)
    {
        sec.appendix = true;
        let id = sec.id.clone();
        manifest.normalize_headings();
        return id;
    }
    if let Some(sec) = manifest
        .sections
        .iter()
        .rev()
        .find(|s| s.appendix && s.level == 1)
    {
        return sec.id.clone();
    }
    if let Some(sec) = manifest.sections.iter_mut().rev().find(|s| {
        s.level == 1
            && (s.id.starts_with("sec-app") || s.title.to_ascii_lowercase().contains("appendix"))
    }) {
        sec.appendix = true;
        let id = sec.id.clone();
        manifest.normalize_headings();
        return id;
    }
    let ids: Vec<String> = manifest.sections.iter().map(|s| s.id.clone()).collect();
    let app_id = if !ids.iter().any(|x| x == "sec-appendix") {
        "sec-appendix".to_string()
    } else {
        next_unique_id("sec-appendix", &ids)
    };
    manifest.sections.push(PaperSection {
        id: app_id.clone(),
        title: "Appendix: Deferred Proofs".to_string(),
        level: 1,
        appendix: true,
        items: Vec::new(),
        subsections: Vec::new(),
    });
    manifest.normalize_headings();
    app_id
}

pub fn add_section_op(
    manifest: &mut PaperManifest,
    title: &str,
    level: u8,
    index: Option<usize>,
    explicit_id: Option<&str>,
    appendix: bool,
) -> Result<String> {
    manifest.normalize_headings();
    let lvl = level.clamp(1, 3);
    let ids: Vec<String> = manifest.sections.iter().map(|s| s.id.clone()).collect();
    let sid = match explicit_id.map(str::trim).filter(|s| !s.is_empty()) {
        Some(custom) => {
            if ids.iter().any(|x| x == custom) {
                bail!("section id `{custom}` already exists in manuscript");
            }
            custom.to_string()
        }
        None => next_unique_id(heading_id_prefix(lvl), &ids),
    };
    let clean_title = if title.trim().is_empty() {
        default_heading_title(lvl)
    } else {
        title.trim().to_string()
    };
    let default_idx = if appendix {
        manifest.sections.len()
    } else {
        manifest
            .sections
            .iter()
            .position(|s| s.appendix)
            .unwrap_or(manifest.sections.len())
    };
    let idx = index.unwrap_or(default_idx).min(manifest.sections.len());
    manifest.sections.insert(
        idx,
        PaperSection {
            id: sid.clone(),
            title: clean_title,
            level: lvl,
            appendix,
            items: Vec::new(),
            subsections: Vec::new(),
        },
    );
    manifest.normalize_headings();
    Ok(sid)
}

fn validate_placeable_card(ws: &Workspace, card_ref: &str) -> Result<(String, String)> {
    let trimmed = card_ref.trim();
    let Some((th, cid)) = trimmed.split_once('/') else {
        bail!("invalid card reference `{trimmed}` (expected `<thread>/<card>`)");
    };
    let Some(card) = ws.card(th, cid) else {
        bail!("unknown card `{trimmed}` in workspace");
    };
    if card.frontmatter.kind == CardKind::DeadEnd {
        bail!("cannot place dead-end card `{trimmed}` in a manuscript");
    }
    if card.frontmatter.lifecycle != Lifecycle::Active {
        bail!(
            "cannot place non-active card `{trimmed}` (lifecycle: {}) in a manuscript",
            card.frontmatter.lifecycle
        );
    }
    Ok((th.to_string(), cid.to_string()))
}

pub struct PlaceCardOpts<'a> {
    pub sec_id: Option<&'a str>,
    pub index: Option<usize>,
    pub mode: CardRenderMode,
    pub env: CardEnvKind,
    pub allow_duplicate: bool,
}

/// Place a single card into `opts.sec_id` at `opts.index`, preventing accidental duplicate
/// non-`Proof` placements unless `opts.allow_duplicate` is `true`.
fn resolve_or_create_target_items<'a>(
    manifest: &'a mut PaperManifest,
    sec_id: Option<&str>,
) -> Result<&'a mut Vec<PaperItem>> {
    if manifest.sections.is_empty() {
        manifest.sections.push(PaperSection {
            id: "sec-1".into(),
            title: "Introduction".into(),
            level: 1,
            appendix: false,
            items: Vec::new(),
            subsections: Vec::new(),
        });
    }
    let target_sec = match sec_id.map(normalize_section_id).filter(|s| !s.is_empty()) {
        Some(sid) => sid.to_string(),
        None => manifest.sections[0].id.clone(),
    };
    let Some(items) = container_items_mut(manifest, &target_sec) else {
        bail!("unknown section `{target_sec}` in manuscript");
    };
    Ok(items)
}

pub fn place_card_op(
    ws: &Workspace,
    manifest: &mut PaperManifest,
    card_ref: &str,
    opts: PlaceCardOpts<'_>,
) -> Result<String> {
    let PlaceCardOpts {
        sec_id,
        index,
        mode,
        env,
        allow_duplicate,
    } = opts;
    validate_placeable_card(ws, card_ref)?;
    let trimmed = card_ref.trim();
    if !allow_duplicate && mode != CardRenderMode::Proof {
        let already_stmt = manifest
            .placed_cards()
            .into_iter()
            .any(|(c, _, m, _)| c == trimmed && m != CardRenderMode::Proof);
        if already_stmt {
            bail!("card `{trimmed}` is already placed in this manuscript");
        }
    }
    let items = resolve_or_create_target_items(manifest, sec_id)?;
    let idx = index.unwrap_or(items.len()).min(items.len());
    items.insert(
        idx,
        PaperItem::Card {
            card: trimmed.to_string(),
            mode,
            env,
            slot: None,
            display_title: None,
            backing: Vec::new(),
        },
    );
    manifest.ensure_unique_slots();
    Ok(PaperItem::card_slot_id(trimmed, mode, None))
}

/// Collect missing active non-dead-end transitive upstream prerequisites for `target_ref` in
/// topological order (prerequisites before dependents), stopping expansion at `DeadEnd`, inactive
/// cards, already-placed cards, and `backing` attached to `target_ref` itself.
pub fn missing_upstream_cone_order(
    ws: &Workspace,
    manifest: &PaperManifest,
    target_ref: &str,
) -> Vec<String> {
    let placed: BTreeSet<String> = manifest
        .placed_cards()
        .into_iter()
        .map(|(c, _, _, _)| c)
        .collect();
    let target_backing: BTreeSet<String> = manifest
        .card_backing_map()
        .remove(target_ref)
        .unwrap_or_default()
        .into_iter()
        .collect();

    // BFS over direct missing active non-dead-end prerequisites.
    let mut visited: BTreeSet<String> = BTreeSet::new();
    let mut queue: VecDeque<String> = VecDeque::new();
    let mut edges: BTreeMap<String, Vec<String>> = BTreeMap::new();
    if !placed.contains(target_ref) {
        visited.insert(target_ref.to_string());
    }
    queue.push_back(target_ref.to_string());

    while let Some(cur) = queue.pop_front() {
        let Some((th, cid)) = cur.split_once('/') else {
            continue;
        };
        let Some(card) = ws.card(th, cid) else {
            continue;
        };
        for raw_dep in &card.frontmatter.deps {
            let (dth, dcid) = parse_card_ref(th, raw_dep);
            let dep_ref = format!("{dth}/{dcid}");
            if placed.contains(&dep_ref) {
                continue;
            }
            if cur == target_ref && target_backing.contains(&dep_ref) {
                continue;
            }
            let Some(dcard) = ws.card(dth, dcid) else {
                continue;
            };
            if dcard.frontmatter.kind == CardKind::DeadEnd
                || dcard.frontmatter.lifecycle != Lifecycle::Active
            {
                continue;
            }
            edges.entry(cur.clone()).or_default().push(dep_ref.clone());
            if visited.insert(dep_ref.clone()) {
                queue.push_back(dep_ref);
            }
        }
    }

    // Kahn topological sort over `visited` (prerequisites before dependents, deterministic tie-break).
    let mut indeg: BTreeMap<String, usize> = BTreeMap::new();
    let mut rev: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for node in &visited {
        indeg.entry(node.clone()).or_insert(0);
    }
    for (dependent, deps) in &edges {
        if !visited.contains(dependent) {
            continue;
        }
        for dep in deps {
            if visited.contains(dep) {
                if let Some(d) = indeg.get_mut(dependent) {
                    *d += 1;
                }
                rev.entry(dep.clone()).or_default().push(dependent.clone());
            }
        }
    }

    let mut ready: BTreeSet<String> = indeg
        .iter()
        .filter_map(|(k, &d)| (d == 0).then_some(k.clone()))
        .collect();
    let mut ordered = Vec::with_capacity(visited.len());
    while let Some(next) = ready.pop_first() {
        if let Some(dependents) = rev.get(&next) {
            for d in dependents {
                if let Some(deg) = indeg.get_mut(d) {
                    *deg = deg.saturating_sub(1);
                    if *deg == 0 {
                        ready.insert(d.clone());
                    }
                }
            }
        }
        ordered.push(next);
    }
    // Append any cycle members deterministically.
    for node in visited {
        if !ordered.contains(&node) {
            ordered.push(node);
        }
    }
    ordered
}

pub fn place_card_with_cone_op(
    ws: &Workspace,
    manifest: &mut PaperManifest,
    card_ref: &str,
    sec_id: Option<&str>,
    index: Option<usize>,
    mode: CardRenderMode,
    env: CardEnvKind,
) -> Result<Vec<String>> {
    validate_placeable_card(ws, card_ref)?;
    let trimmed = card_ref.trim();
    let to_place = missing_upstream_cone_order(ws, manifest, trimmed);
    if to_place.is_empty() {
        bail!("card `{trimmed}` and its upstream cone are already placed");
    }
    let items = resolve_or_create_target_items(manifest, sec_id)?;
    let start_idx = index.unwrap_or(items.len()).min(items.len());
    for (offset, cref) in to_place.iter().enumerate() {
        let is_target = cref == trimmed;
        items.insert(
            start_idx + offset,
            PaperItem::Card {
                card: cref.clone(),
                mode: if is_target {
                    mode
                } else {
                    CardRenderMode::Full
                },
                env: if is_target { env } else { CardEnvKind::Auto },
                slot: None,
                display_title: None,
                backing: Vec::new(),
            },
        );
    }
    manifest.ensure_unique_slots();
    Ok(to_place)
}

/// Extract ONLY the statement-bearing placement of `card_ref`, preserving any companion
/// `CardRenderMode::Proof` slot in the Appendix.
fn take_statement_card_item(manifest: &mut PaperManifest, card_ref: &str) -> Option<PaperItem> {
    for s in &mut manifest.sections {
        if let Some(pos) = s.items.iter().position(|it| {
            matches!(it, PaperItem::Card { card, mode, .. } if card == card_ref && *mode != CardRenderMode::Proof)
        }) {
            return Some(s.items.remove(pos));
        }
    }
    // Fallback: if the card only exists as a standalone Proof slot, move it.
    for s in &mut manifest.sections {
        if let Some(pos) = s
            .items
            .iter()
            .position(|it| matches!(it, PaperItem::Card { card, .. } if card == card_ref))
        {
            return Some(s.items.remove(pos));
        }
    }
    None
}

pub fn move_dep_before_op(
    manifest: &mut PaperManifest,
    dep_ref: &str,
    container: &str,
    index: usize,
) -> Result<()> {
    if container_items_mut(manifest, container).is_none() {
        bail!("unknown container `{container}`");
    }
    let dep = dep_ref.trim().to_string();
    let existing = take_statement_card_item(manifest, &dep).unwrap_or(PaperItem::Card {
        card: dep,
        mode: CardRenderMode::Full,
        env: CardEnvKind::Auto,
        slot: None,
        display_title: None,
        backing: Vec::new(),
    });
    let Some(items) = container_items_mut(manifest, container) else {
        bail!("unknown container `{container}`");
    };
    let idx = index.min(items.len());
    items.insert(idx, existing);
    Ok(())
}

pub fn move_item_to_op(
    manifest: &mut PaperManifest,
    src_container: &str,
    src_idx: usize,
    dst_container: &str,
    dst_idx_opt: Option<usize>,
) -> Result<()> {
    let src_sec = normalize_section_id(src_container).to_string();
    let dst_sec = normalize_section_id(dst_container).to_string();
    let same_container = src_sec == dst_sec;
    if container_items_mut(manifest, &dst_sec).is_none() {
        bail!("unknown target section `{dst_sec}`");
    }
    let Some(src_items) = container_items_mut(manifest, &src_sec) else {
        bail!("unknown source section `{src_sec}`");
    };
    if src_idx >= src_items.len() {
        bail!("source index {src_idx} out of bounds");
    }
    let moved = src_items.remove(src_idx);
    let Some(dst_items) = container_items_mut(manifest, &dst_sec) else {
        bail!("unknown target section `{dst_sec}`");
    };
    let mut dst_idx = dst_idx_opt.unwrap_or(dst_items.len());
    if same_container && src_idx < dst_idx {
        dst_idx = dst_idx.saturating_sub(1);
    }
    let clamped = dst_idx.min(dst_items.len());
    dst_items.insert(clamped, moved);
    Ok(())
}

/// Remove a placed item (card slot or prose block). Removing a statement-bearing slot that has a
/// deferred companion `Proof` slot also cleans up the companion `Proof` slot so no dangling `\ref`
/// remains in the Appendix.
pub fn remove_item_at_op(
    manifest: &mut PaperManifest,
    parsed: &ParsedManuscriptSource,
    stash: &mut ProseStashFile,
    sec_idx: usize,
    item_idx: usize,
    stash_prose: bool,
) -> Result<()> {
    let Some(sec) = manifest.sections.get_mut(sec_idx) else {
        bail!("section index {sec_idx} out of bounds");
    };
    if item_idx >= sec.items.len() {
        bail!("item index {item_idx} out of bounds");
    }
    let sec_title = sec.title.clone();
    let removed = sec.items.remove(item_idx);
    match removed {
        PaperItem::Prose { .. } => {
            if stash_prose {
                stash_prose_items(&[removed], parsed, &sec_title, stash);
            }
        }
        PaperItem::Card { card, mode, .. } if mode != CardRenderMode::Proof => {
            for s in &mut manifest.sections {
                s.items.retain(|it| {
                    !matches!(it, PaperItem::Card { card: c, mode: m, .. } if c == &card && *m == CardRenderMode::Proof)
                });
            }
        }
        PaperItem::Card { .. } => {}
    }
    Ok(())
}

/// Apply a structured per-section TeX save atomically (saving prose blocks and card inner bodies
/// without allowing edits outside managed fences).
#[derive(Debug, Clone, serde::Deserialize)]
pub struct SectionBlockEdit {
    pub kind: String,
    pub id: String,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub statement: Option<String>,
    #[serde(default)]
    pub proof: Option<String>,
    #[serde(default)]
    pub raw_body: Option<String>,
}

pub fn apply_section_block_edits(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    slug: &str,
    sec_id: &str,
    blocks: &[SectionBlockEdit],
    expected_source_sha256: Option<&str>,
) -> Result<String> {
    let manifest = load_paper_manifest(&ws.root, slug)?;
    let Some(sec) = manifest.sections.iter().find(|s| s.id == sec_id) else {
        bail!("unknown section `{sec_id}` in manuscript `{slug}`");
    };
    let mut allowed_prose: BTreeSet<String> = BTreeSet::new();
    let mut allowed_slots: BTreeSet<String> = BTreeSet::new();
    for it in &sec.items {
        match it {
            PaperItem::Prose { prose, .. } => {
                allowed_prose.insert(prose.clone());
            }
            PaperItem::Card { .. } => {
                if let Some(sid) = it.effective_slot_id() {
                    allowed_slots.insert(sid);
                }
            }
        }
    }

    let dir = manuscript_dir(&ws.root, slug)?;
    let src_path = dir.join(manifest.engine.source_filename());
    let mut cur_sha = crate::merkle::sha256_bytes(read_optional_file(&src_path)?.as_bytes());
    if let Some(exp) = expected_source_sha256.filter(|s| !s.trim().is_empty())
        && cur_sha != exp.trim()
    {
        bail!("CONFLICT: manuscript changed on disk since you opened it; reload before saving");
    }

    for blk in blocks {
        match blk.kind.as_str() {
            "prose" => {
                if !allowed_prose.contains(&blk.id) {
                    bail!(
                        "prose block `{}` does not belong to section `{sec_id}`",
                        blk.id
                    );
                }
                if let Some(ref txt) = blk.text {
                    cur_sha = super::slots::update_prose_block_in_file(
                        ws,
                        ws_eval,
                        slug,
                        &blk.id,
                        txt,
                        Some(&cur_sha),
                    )?;
                }
            }
            "card" => {
                if !allowed_slots.contains(&blk.id) {
                    bail!(
                        "card slot `{}` does not belong to section `{sec_id}`",
                        blk.id
                    );
                }
                let out = update_slot_block_in_file(
                    ws,
                    ws_eval,
                    slug,
                    SlotEditRequest {
                        slot_id: &blk.id,
                        statement: blk.statement.as_deref(),
                        proof: blk.proof.as_deref(),
                        raw_body: blk.raw_body.as_deref(),
                        expected_source_sha256: Some(&cur_sha),
                        advance_local_baseline: false,
                    },
                )?;
                cur_sha = out.source_sha256;
            }
            other => bail!("unknown section block kind `{other}`"),
        }
    }
    Ok(cur_sha)
}
