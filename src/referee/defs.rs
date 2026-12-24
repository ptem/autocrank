use super::{render_unified_diff, truncate_finding_text};
use crate::git::GitBatchReader;
use crate::merkle::{CardKey, WorkspaceEvaluation, compute_card_statement_hash, parse_card_ref};
use crate::model::*;
use crate::workspace::{Workspace, parse_claim_file};
use std::collections::{BTreeMap, BTreeSet};

/// An upstream `CardKind::Definition` card reached by walking `deps` transitively.
#[derive(Debug, Clone)]
pub struct InheritedDefEntry {
    pub thread: String,
    pub card: String,
    pub title: String,
    pub statement: String,
    pub conventions: Vec<String>,
    pub is_direct: bool,
}

/// Topologically ordered closure of upstream `CardKind::Definition` cards for a target card.
#[derive(Debug, Clone, Default)]
pub struct TransitiveDefClosure {
    /// Upstream `Definition` cards ordered dependencies-before-dependents.
    pub all_defs: Vec<InheritedDefEntry>,
}

impl TransitiveDefClosure {
    pub fn inherited_only(&self) -> impl Iterator<Item = &InheritedDefEntry> {
        self.all_defs.iter().filter(|d| !d.is_direct)
    }

    pub fn all_def_keys(&self) -> BTreeSet<(String, String)> {
        self.all_defs
            .iter()
            .map(|d| (d.thread.clone(), d.card.clone()))
            .collect()
    }

    pub fn as_fidelity_tuples(&self) -> Vec<(String, String, String)> {
        self.all_defs
            .iter()
            .map(|d| {
                (
                    format!("{}/{}", d.thread, d.card),
                    d.title.clone(),
                    d.statement.clone(),
                )
            })
            .collect()
    }
}

fn dfs_collect_defs<F>(
    thread: &str,
    card: &str,
    direct_keys: &BTreeSet<(String, String)>,
    visited: &mut BTreeSet<(String, String)>,
    load_card: &mut F,
    out: &mut Vec<InheritedDefEntry>,
) where
    F: FnMut(&str, &str) -> Option<ClaimDoc>,
{
    let key = (thread.to_string(), card.to_string());
    if !visited.insert(key.clone()) {
        return;
    }
    let Some(doc) = load_card(thread, card) else {
        return;
    };
    if doc.frontmatter.kind == CardKind::DeadEnd {
        return;
    }
    for raw_dep in &doc.frontmatter.deps {
        let (dt, dc) = parse_card_ref(thread, raw_dep);
        dfs_collect_defs(dt, dc, direct_keys, visited, load_card, out);
    }
    if doc.frontmatter.kind == CardKind::Definition {
        let is_direct = direct_keys.contains(&key);
        out.push(InheritedDefEntry {
            thread: thread.to_string(),
            card: card.to_string(),
            title: doc.frontmatter.title,
            statement: doc.statement_section.trim().to_string(),
            conventions: doc.frontmatter.conventions,
            is_direct,
        });
    }
}

/// Generic cycle-safe post-order DFS over upstream `deps`, collecting every `CardKind::Definition`
/// while traversing through `Claim`/`Example`/`Definition` nodes and stopping at `DeadEnd` cards.
fn collect_transitive_defs_with_loader<F>(
    root_thread: &str,
    root_card: &str,
    root_deps: &[String],
    mut load_card: F,
) -> TransitiveDefClosure
where
    F: FnMut(&str, &str) -> Option<ClaimDoc>,
{
    let mut direct_keys: BTreeSet<(String, String)> = BTreeSet::new();
    let mut initial: Vec<(String, String)> = Vec::new();
    for raw_dep in root_deps {
        let (dt, dc) = parse_card_ref(root_thread, raw_dep);
        let key = (dt.to_string(), dc.to_string());
        if direct_keys.insert(key.clone()) {
            initial.push(key);
        }
    }

    let mut visited: BTreeSet<(String, String)> = BTreeSet::new();
    visited.insert((root_thread.to_string(), root_card.to_string()));
    let mut out = Vec::new();

    for (dt, dc) in initial {
        dfs_collect_defs(
            &dt,
            &dc,
            &direct_keys,
            &mut visited,
            &mut load_card,
            &mut out,
        );
    }

    TransitiveDefClosure { all_defs: out }
}

/// Collect transitive upstream `Definition` cards from the live workspace.
pub fn collect_transitive_defs_workspace(
    ws: &Workspace,
    root_thread: &str,
    root_card: &str,
    root_deps: &[String],
) -> TransitiveDefClosure {
    collect_transitive_defs_with_loader(root_thread, root_card, root_deps, |t, c| {
        ws.card(t, c).cloned()
    })
}

fn load_card_at_oid(reader: &mut GitBatchReader, oid: &str, t: &str, c: &str) -> Option<ClaimDoc> {
    let rel = format!("threads/{t}/cards/{c}.md");
    let bytes = reader.read_workspace_blob(oid, &rel)?;
    let raw = std::str::from_utf8(bytes).ok()?;
    parse_claim_file(raw).ok()
}

/// Collect transitive upstream `Definition` cards at a committed git revision using a batched
/// `git cat-file --batch` session, also returning the parsed card cache to avoid re-parsing.
pub(super) fn collect_transitive_defs_git_batched(
    reader: &mut GitBatchReader,
    oid: &str,
    root_thread: &str,
    root_card: &str,
    root_deps: &[String],
) -> (
    TransitiveDefClosure,
    BTreeMap<(String, String), Option<ClaimDoc>>,
) {
    let mut cache: BTreeMap<(String, String), Option<ClaimDoc>> = BTreeMap::new();
    let closure = collect_transitive_defs_with_loader(root_thread, root_card, root_deps, |t, c| {
        let key = (t.to_string(), c.to_string());
        if let Some(hit) = cache.get(&key) {
            return hit.clone();
        }
        let parsed = load_card_at_oid(reader, oid, t, c);
        cache.insert(key, parsed.clone());
        parsed
    });
    (closure, cache)
}

pub(super) struct DefRevisionQuery<'a> {
    pub ws: &'a Workspace,
    pub base_oid: &'a str,
    pub head_oid: Option<&'a str>,
    pub thread: &'a str,
    pub card: &'a str,
    pub old_deps: &'a [String],
    pub cur_deps: &'a [String],
}

/// Collect transitive upstream `Definition` cards across both current and historical deps,
/// loading from `head_oid` (or live `ws` when `head_oid` is `None`) with fallback to `base_oid`.
pub(super) fn collect_fidelity_def_closure(
    q: &DefRevisionQuery<'_>,
    reader: &mut GitBatchReader,
) -> TransitiveDefClosure {
    let mut combined_deps: Vec<String> = q.cur_deps.to_vec();
    for d in q.old_deps {
        if !combined_deps.contains(d) {
            combined_deps.push(d.clone());
        }
    }
    let mut cache: BTreeMap<(String, String), Option<ClaimDoc>> = BTreeMap::new();
    collect_transitive_defs_with_loader(q.thread, q.card, &combined_deps, |t, c| {
        let key = (t.to_string(), c.to_string());
        if let Some(hit) = cache.get(&key) {
            return hit.clone();
        }
        let parsed = match q.head_oid {
            Some(h) => load_card_at_oid(reader, h, t, c)
                .or_else(|| load_card_at_oid(reader, q.base_oid, t, c)),
            None => {
                q.ws.card(t, c)
                    .cloned()
                    .or_else(|| load_card_at_oid(reader, q.base_oid, t, c))
            }
        };
        cache.insert(key, parsed.clone());
        parsed
    })
}

/// Fast boolean predicate: returns true iff any transitive upstream `Definition` was added,
/// removed, or had its statement/kind hash changed between `base_oid` and current workspace.
pub(super) fn has_any_transitive_def_diff_vs_oid(
    q: &DefRevisionQuery<'_>,
    cur_closure: &TransitiveDefClosure,
    reader: &mut GitBatchReader,
) -> bool {
    let (old_closure, old_docs) =
        collect_transitive_defs_git_batched(reader, q.base_oid, q.thread, q.card, q.old_deps);
    let old_set = old_closure.all_def_keys();
    let cur_set = cur_closure.all_def_keys();
    if old_set != cur_set {
        for (dt, dc) in old_set.union(&cur_set) {
            let old_doc = old_docs
                .get(&(dt.clone(), dc.clone()))
                .cloned()
                .flatten()
                .or_else(|| load_card_at_oid(reader, q.base_oid, dt, dc));
            let cur_doc = q.ws.card(dt, dc);
            let is_def = old_doc
                .as_ref()
                .is_some_and(|d| d.frontmatter.kind == CardKind::Definition)
                || cur_doc.is_some_and(|d| d.frontmatter.kind == CardKind::Definition);
            if is_def {
                return true;
            }
        }
        return false;
    }
    for (dt, dc) in &old_set {
        let old_doc = old_docs
            .get(&(dt.clone(), dc.clone()))
            .cloned()
            .flatten()
            .or_else(|| load_card_at_oid(reader, q.base_oid, dt, dc));
        let cur_doc = q.ws.card(dt, dc);
        match (old_doc, cur_doc) {
            (Some(a), Some(b)) => {
                if compute_card_statement_hash(a.frontmatter.kind, &a.statement_section)
                    != compute_card_statement_hash(b.frontmatter.kind, &b.statement_section)
                {
                    return true;
                }
            }
            (None, Some(_)) | (Some(_), None) => return true,
            (None, None) => {}
        }
    }
    false
}

/// Compute human-readable diffs across all direct and transitively inherited `Definition` deps
/// between `base_oid` and `head_oid` (or live workspace when `head_oid` is `None`).
pub(super) fn compute_transitive_def_diffs_vs_oid(
    q: &DefRevisionQuery<'_>,
    reader: &mut GitBatchReader,
) -> Vec<String> {
    let (old_closure, old_docs) =
        collect_transitive_defs_git_batched(reader, q.base_oid, q.thread, q.card, q.old_deps);
    let (cur_closure, cur_docs) = match q.head_oid {
        Some(h) => collect_transitive_defs_git_batched(reader, h, q.thread, q.card, q.cur_deps),
        None => (
            collect_transitive_defs_workspace(q.ws, q.thread, q.card, q.cur_deps),
            BTreeMap::new(),
        ),
    };
    let old_set = old_closure.all_def_keys();
    let cur_set = cur_closure.all_def_keys();
    let all_keys: BTreeSet<(String, String)> = old_set.union(&cur_set).cloned().collect();

    let mut diffs = Vec::new();
    for (dt, dc) in all_keys {
        let key = (dt.clone(), dc.clone());
        let in_old = old_set.contains(&key);
        let in_cur = cur_set.contains(&key);
        let old_doc = old_docs
            .get(&key)
            .cloned()
            .flatten()
            .or_else(|| load_card_at_oid(reader, q.base_oid, &dt, &dc));
        let cur_doc = match q.head_oid {
            Some(h) => cur_docs
                .get(&key)
                .cloned()
                .flatten()
                .or_else(|| load_card_at_oid(reader, h, &dt, &dc)),
            None => q.ws.card(&dt, &dc).cloned(),
        };
        let is_def = old_doc
            .as_ref()
            .is_some_and(|d| d.frontmatter.kind == CardKind::Definition)
            || cur_doc
                .as_ref()
                .is_some_and(|d| d.frontmatter.kind == CardKind::Definition);
        if !is_def {
            continue;
        }
        match (in_old, in_cur) {
            (false, true) => {
                if let Some(b) = cur_doc {
                    let preview = truncate_finding_text(b.statement_section.trim(), 220);
                    diffs.push(format!(
                        "linked Definition `{dt}/{dc}` ({}) added to card prerequisites: {preview}",
                        b.frontmatter.title
                    ));
                }
            }
            (true, false) => {
                if let Some(a) = old_doc {
                    let preview = truncate_finding_text(a.statement_section.trim(), 220);
                    diffs.push(format!(
                        "linked Definition `{dt}/{dc}` ({}) removed from card prerequisites: {preview}",
                        a.frontmatter.title
                    ));
                }
            }
            (true, true) => match (old_doc, cur_doc) {
                (Some(a), Some(b)) => {
                    let ah = compute_card_statement_hash(a.frontmatter.kind, &a.statement_section);
                    let bh = compute_card_statement_hash(b.frontmatter.kind, &b.statement_section);
                    if ah != bh {
                        let ud = render_unified_diff(
                            &format!("{dt}/{dc}"),
                            a.statement_section.trim(),
                            b.statement_section.trim(),
                            2_048,
                        );
                        diffs.push(format!(
                            "linked Definition `{dt}/{dc}` ({}) changed:\n{ud}",
                            b.frontmatter.title
                        ));
                    }
                }
                (None, Some(b)) => {
                    diffs.push(format!(
                        "linked Definition `{dt}/{dc}` ({}) added since baseline",
                        b.frontmatter.title
                    ));
                }
                (Some(a), None) => {
                    diffs.push(format!(
                        "linked Definition `{dt}/{dc}` ({}) removed since baseline",
                        a.frontmatter.title
                    ));
                }
                (None, None) => {}
            },
            (false, false) => {}
        }
    }
    diffs
}

/// Collect convention keys owned by `claim`, its same-thread direct `deps`, and any same-thread
/// transitively inherited `Definition` cards.
pub(super) fn collect_same_thread_linked_conventions(
    ws: &Workspace,
    thread_slug: &str,
    card_slug: &str,
    claim: &ClaimDoc,
) -> BTreeSet<String> {
    let mut set: BTreeSet<String> = claim.frontmatter.conventions.iter().cloned().collect();
    for raw_dep in &claim.frontmatter.deps {
        let (dt, dc_id) = parse_card_ref(thread_slug, raw_dep);
        if dt == thread_slug
            && let Some(dc) = ws.card(dt, dc_id)
        {
            for ck in &dc.frontmatter.conventions {
                set.insert(ck.clone());
            }
        }
    }
    let closure =
        collect_transitive_defs_workspace(ws, thread_slug, card_slug, &claim.frontmatter.deps);
    for def in &closure.all_defs {
        if def.thread == thread_slug {
            for ck in &def.conventions {
                set.insert(ck.clone());
            }
        }
    }
    set
}

/// Format strictly non-direct inherited `Definition` cards in topological order for prompt
/// inclusion under `DEP` anchors (matching the format of direct `### Upstream dependencies`).
pub(super) fn format_inherited_def_lines(
    ws_eval: &WorkspaceEvaluation,
    target_thread: &str,
    closure: &TransitiveDefClosure,
    hide_epistemic_label: bool,
) -> Vec<String> {
    let mut lines = Vec::new();
    for def in closure.inherited_only() {
        let disp = CardKey::new(&def.thread, &def.card).display_for(target_thread);
        let short_hash = ws_eval
            .card(&def.thread, &def.card)
            .map(|st| st.short_hash.as_str())
            .unwrap_or("unknown");
        if hide_epistemic_label {
            lines.push(format!(
                "`{disp}` (DEF | inherited | hash `{short_hash}`): {}",
                def.statement
            ));
        } else {
            let label = ws_eval
                .card(&def.thread, &def.card)
                .map(|st| st.label.as_str())
                .unwrap_or("DEF");
            lines.push(format!(
                "`{disp}` (DEF | {label} | inherited | hash `{short_hash}`): {}",
                def.statement
            ));
        }
    }
    lines
}

/// Extract all LaTeX control sequences (`\foo` with 1+ ASCII letters) present in `text`.
pub(super) use crate::tex_scan::collect_tex_control_sequences;

pub(super) fn format_convention_def_with_expanded(cv: &crate::model::Convention) -> String {
    match cv.normalized_expanded_tex() {
        Some(exp) if cv.definition.trim().is_empty() => format!("expanded: `{exp}`"),
        Some(exp) => format!("{} [expanded: `{exp}`]", cv.definition),
        None => cv.definition.clone(),
    }
}

pub(super) fn format_macro_with_expanded(tex: &str, expanded: Option<&str>) -> String {
    match expanded.map(str::trim).filter(|s| !s.is_empty()) {
        Some(exp) => format!("{tex}` (expanded: `{exp}"),
        None => tex.to_string(),
    }
}

/// Collect deduplicated `(source_id, ParsedSourceMeta)` for every source cited by `claim` (including
/// transitive excerpt `context` closures and thread-local `sources.toml` entries).
/// When `include_audited_excerpt` is false (blind referee), excludes `audited_excerpt` from BFS.
pub(super) fn collect_cited_source_metas(
    ws: &Workspace,
    thread_slug: &str,
    claim: &ClaimDoc,
    include_audited_excerpt: bool,
) -> Vec<(String, crate::library::ParsedSourceMeta)> {
    let mut sids: BTreeSet<String> = BTreeSet::new();
    let mut seeds: Vec<(String, String)> = Vec::new();
    for raw in &claim.frontmatter.sources {
        let (sid, ex_opt) = crate::library::parse_source_ref(raw);
        if !sid.is_empty() {
            sids.insert(sid.to_string());
        }
        if let Some(ex) = ex_opt {
            seeds.push((sid.to_string(), ex.to_string()));
        }
    }
    let skip_ae = if !include_audited_excerpt {
        claim.frontmatter.audited_excerpt.as_deref().and_then(|ae| {
            let (s, e) = crate::library::parse_source_ref(ae);
            e.map(|ex| (s, ex))
        })
    } else {
        if let Some(ref ae) = claim.frontmatter.audited_excerpt {
            let (s, e) = crate::library::parse_source_ref(ae);
            if !s.is_empty() {
                sids.insert(s.to_string());
            }
            if let Some(ex) = e {
                seeds.push((s.to_string(), ex.to_string()));
            }
        }
        None
    };
    for visited in ws.library.walk_excerpt_bfs(seeds, skip_ae) {
        sids.insert(visited.source_id);
    }

    let mut out = Vec::new();
    for sid in sids {
        let meta = match ws.resolve_source(thread_slug, &sid) {
            Some(crate::workspace::ResolvedSource::Library(lsrc)) => {
                crate::library::parse_source_meta(&sid, lsrc)
            }
            Some(crate::workspace::ResolvedSource::ThreadLocal(tsrc)) => {
                crate::library::parse_citation_meta_fallback(&sid, &tsrc.citation)
            }
            None => crate::library::parse_citation_meta_fallback(&sid, &sid),
        };
        out.push((sid, meta));
    }
    out
}

/// Format an optional convention `source_notation` string filtered to `cited_sources` (or raw when
/// `cited_sources` is `None`, e.g. thread-level prompts with no target card).
pub(super) fn format_scoped_source_notation(
    symbol: &str,
    source_notation: Option<&str>,
    cited_sources: Option<&[(String, crate::library::ParsedSourceMeta)]>,
) -> String {
    let Some(raw) = source_notation.map(str::trim).filter(|s| !s.is_empty()) else {
        return String::new();
    };
    match cited_sources {
        Some(sources) => crate::library::filter_rosetta_for_sources(symbol, raw, sources)
            .map(|filtered| format!(" [source notation: {filtered}]"))
            .unwrap_or_default(),
        None => format!(" [source notation: {raw}]"),
    }
}

/// Collect deduplicated convention entries from cross-thread direct `deps` and all transitively
/// inherited `Definition` cards (across any thread). Deduplicates by `(Option<thread>, key)` so
/// shared root conventions `(None, key)` emit once while distinct thread-local overrides
/// `(Some(thread), key)` are preserved without shadowing collisions.
pub(super) fn collect_upstream_convention_lines(
    ws: &Workspace,
    target_thread: &str,
    direct_deps: &[String],
    closure: &TransitiveDefClosure,
    cited_sources: Option<&[(String, crate::library::ParsedSourceMeta)]>,
    emitted_convs: &mut BTreeSet<(Option<String>, String)>,
) -> Vec<String> {
    let mut candidates: BTreeSet<(String, String)> = BTreeSet::new();
    for raw_dep in direct_deps {
        let (dt, dc_id) = parse_card_ref(target_thread, raw_dep);
        if dt != target_thread
            && let Some(dc) = ws.card(dt, dc_id)
        {
            for ck in &dc.frontmatter.conventions {
                candidates.insert((dt.to_string(), ck.clone()));
            }
        }
    }
    for def in &closure.all_defs {
        for ck in &def.conventions {
            candidates.insert((def.thread.clone(), ck.clone()));
        }
    }

    let mut lines = Vec::new();
    for (owner_thread, ck) in candidates {
        if let Some((cv, is_shared)) = ws.resolve_convention(&owner_thread, &ck) {
            let dedup_key = if is_shared {
                (None, ck.clone())
            } else {
                (Some(owner_thread.clone()), ck.clone())
            };
            if !emitted_convs.insert(dedup_key) {
                continue;
            }
            let src = format_scoped_source_notation(
                &cv.symbol,
                cv.source_notation.as_deref(),
                cited_sources,
            );
            if is_shared {
                lines.push(format!(
                    "`{ck}` ({}): {} [shared]{src}",
                    cv.symbol, cv.definition
                ));
            } else if owner_thread == target_thread {
                lines.push(format!("`{ck}` ({}): {}{src}", cv.symbol, cv.definition));
            } else {
                lines.push(format!(
                    "[from thread `{owner_thread}`] `{ck}` ({}): {}{src}",
                    cv.symbol, cv.definition
                ));
            }
        }
    }
    lines
}

fn load_conventions_file_at_oid<'a>(
    reader: &mut GitBatchReader,
    oid: &str,
    rel: &str,
    cache: &'a mut BTreeMap<(String, String), BTreeMap<String, crate::model::Convention>>,
) -> &'a BTreeMap<String, crate::model::Convention> {
    cache
        .entry((oid.to_string(), rel.to_string()))
        .or_insert_with(|| {
            let Some(bytes) = reader.read_workspace_blob(oid, rel) else {
                return BTreeMap::new();
            };
            let Ok(raw) = std::str::from_utf8(bytes) else {
                return BTreeMap::new();
            };
            match toml::from_str::<crate::model::ConventionsFile>(raw) {
                Ok(cf) => cf.symbols,
                Err(_) => BTreeMap::new(),
            }
        })
}

fn resolve_convention_at_oid(
    reader: &mut GitBatchReader,
    oid: &str,
    thread: &str,
    key: &str,
    cache: &mut BTreeMap<(String, String), BTreeMap<String, crate::model::Convention>>,
) -> Option<(crate::model::Convention, bool)> {
    let th_rel = format!("threads/{thread}/conventions.toml");
    if let Some(cv) = load_conventions_file_at_oid(reader, oid, &th_rel, cache).get(key) {
        return Some((cv.clone(), false));
    }
    load_conventions_file_at_oid(reader, oid, "conventions.toml", cache)
        .get(key)
        .map(|cv| (cv.clone(), true))
}

/// Collect convention definitions referenced by a transitive `DEF` closure, resolving from
/// `head_oid` (strictly git-revision isolated when `Some`) or live `ws` with `base_oid` fallback.
pub(super) fn extend_fidelity_conventions_from_closure(
    q: &DefRevisionQuery<'_>,
    closure: &TransitiveDefClosure,
    seen_ids: &mut BTreeSet<String>,
    out: &mut Vec<(String, String, String, Option<String>)>,
    macro_defs: &mut Vec<(String, String, String)>,
    reader: &mut GitBatchReader,
) {
    let mut oid_cache = BTreeMap::new();
    for def in &closure.all_defs {
        for ck in &def.conventions {
            let resolved = match q.head_oid {
                Some(h) => resolve_convention_at_oid(reader, h, &def.thread, ck, &mut oid_cache)
                    .or_else(|| {
                        resolve_convention_at_oid(
                            reader,
                            q.base_oid,
                            &def.thread,
                            ck,
                            &mut oid_cache,
                        )
                    }),
                None => {
                    q.ws.resolve_convention(&def.thread, ck)
                        .map(|(cv, shared)| (cv.clone(), shared))
                        .or_else(|| {
                            resolve_convention_at_oid(
                                reader,
                                q.base_oid,
                                &def.thread,
                                ck,
                                &mut oid_cache,
                            )
                        })
                }
            };
            let Some((cv, is_shared)) = resolved else {
                continue;
            };
            let scope_label = if is_shared {
                "shared".to_string()
            } else {
                format!("thread `{}`", def.thread)
            };
            if let Some((cmd, exp)) = cv.effective_tex_macro(ck) {
                macro_defs.push((
                    scope_label,
                    cmd,
                    format_macro_with_expanded(&exp, cv.normalized_expanded_tex()),
                ));
            }
            let label = if is_shared || def.thread == q.thread {
                ck.clone()
            } else {
                format!("{}:{ck}", def.thread)
            };
            if !seen_ids.insert(label.clone()) {
                continue;
            }
            let disp = cv.display_symbol(ck);
            let def_str = format_convention_def_with_expanded(&cv);
            out.push((label, disp, def_str, cv.source_notation));
        }
    }
}

/// Collect convention definitions referenced by a card's transitive `DEF` closure in the live
/// workspace (deduplicating against `seen_ids` for statement-fidelity packets).
pub(super) fn extend_fidelity_conventions_from_defs(
    ws: &Workspace,
    thread: &str,
    card: &str,
    deps: &[String],
    seen_ids: &mut BTreeSet<String>,
    out: &mut Vec<(String, String, String, Option<String>)>,
    macro_defs: &mut Vec<(String, String, String)>,
) {
    let closure = collect_transitive_defs_workspace(ws, thread, card, deps);
    for def in &closure.all_defs {
        for ck in &def.conventions {
            let Some((cv, is_shared)) = ws.resolve_convention(&def.thread, ck) else {
                continue;
            };
            let scope_label = if is_shared {
                "shared".to_string()
            } else {
                format!("thread `{}`", def.thread)
            };
            if let Some((cmd, exp)) = cv.effective_tex_macro(ck) {
                macro_defs.push((
                    scope_label,
                    cmd,
                    format_macro_with_expanded(&exp, cv.normalized_expanded_tex()),
                ));
            }
            let label = if is_shared || def.thread == thread {
                ck.clone()
            } else {
                format!("{}:{ck}", def.thread)
            };
            if !seen_ids.insert(label.clone()) {
                continue;
            }
            out.push((
                label,
                cv.display_symbol(ck),
                format_convention_def_with_expanded(cv),
                cv.source_notation.clone(),
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::{
        CardLinkField, create_card, create_thread, init_workspace, update_claim_link,
    };
    use tempfile::tempdir;

    #[test]
    fn transitive_defs_topological_and_skips_claims_and_dead_ends() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "defs-test", "t1", VerificationMode::Hybrid).unwrap();
        create_card(root, "t1", "def-base", "Base object", CardKind::Definition).unwrap();
        create_card(root, "t1", "def-mid", "Mid object", CardKind::Definition).unwrap();
        create_card(root, "t1", "lem-helper", "Helper lemma", CardKind::Claim).unwrap();
        create_card(root, "t1", "dead-branch", "Dead branch", CardKind::DeadEnd).unwrap();
        create_card(
            root,
            "t1",
            "def-behind-dead",
            "Hidden def",
            CardKind::Definition,
        )
        .unwrap();
        create_card(root, "t1", "thm-main", "Main theorem", CardKind::Claim).unwrap();

        update_claim_link(root, "t1", "def-mid", CardLinkField::Deps, "def-base", true).unwrap();
        update_claim_link(
            root,
            "t1",
            "lem-helper",
            CardLinkField::Deps,
            "def-mid",
            true,
        )
        .unwrap();
        update_claim_link(
            root,
            "t1",
            "dead-branch",
            CardLinkField::Deps,
            "def-behind-dead",
            true,
        )
        .unwrap();
        update_claim_link(
            root,
            "t1",
            "thm-main",
            CardLinkField::Deps,
            "lem-helper",
            true,
        )
        .unwrap();
        update_claim_link(
            root,
            "t1",
            "thm-main",
            CardLinkField::Deps,
            "dead-branch",
            true,
        )
        .unwrap();

        let ws = Workspace::load(root).unwrap();
        let main = ws.card("t1", "thm-main").unwrap();
        let closure =
            collect_transitive_defs_workspace(&ws, "t1", "thm-main", &main.frontmatter.deps);

        let ids: Vec<&str> = closure.all_defs.iter().map(|d| d.card.as_str()).collect();
        assert_eq!(ids, vec!["def-base", "def-mid"]);
        assert!(closure.all_defs.iter().all(|d| !d.is_direct));

        // Both Referee and Fix prompts must inline inherited DEFs (and Referee must anchor under DEP).
        let ref_prompt = crate::referee::compose_prompt(
            &ws,
            "t1",
            Some("thm-main"),
            crate::referee::PromptRole::Referee,
        )
        .unwrap();
        assert!(ref_prompt.contains("### Inherited upstream definitions (via deps)"));
        assert!(ref_prompt.contains("[DEP:"));
        assert!(ref_prompt.contains("`def-base` (DEF | inherited"));
        assert!(ref_prompt.contains("`def-mid` (DEF | inherited"));
        assert!(!ref_prompt.contains("def-behind-dead"));

        let fix_prompt = crate::referee::compose_prompt(
            &ws,
            "t1",
            Some("thm-main"),
            crate::referee::PromptRole::Fix,
        )
        .unwrap();
        assert!(fix_prompt.contains("### Inherited upstream definitions (via deps)"));
        assert!(fix_prompt.contains("`def-base`"));
        assert!(fix_prompt.contains("`def-mid`"));
    }

    #[test]
    fn transitive_defs_handles_cycles_without_looping() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "cyc", "t1", VerificationMode::Hybrid).unwrap();
        create_card(root, "t1", "def-a", "Def A", CardKind::Definition).unwrap();
        create_card(root, "t1", "def-b", "Def B", CardKind::Definition).unwrap();
        update_claim_link(root, "t1", "def-a", CardLinkField::Deps, "def-b", true).unwrap();
        update_claim_link(root, "t1", "def-b", CardLinkField::Deps, "def-a", true).unwrap();

        let ws = Workspace::load(root).unwrap();
        let doc_a = ws.card("t1", "def-a").unwrap();
        let closure =
            collect_transitive_defs_workspace(&ws, "t1", "def-a", &doc_a.frontmatter.deps);
        let ids: Vec<&str> = closure.all_defs.iter().map(|d| d.card.as_str()).collect();
        assert_eq!(ids, vec!["def-b"]);
        assert!(closure.all_defs[0].is_direct);
    }

    #[test]
    fn upstream_conventions_preserve_thread_shadowing_and_dedup_shared() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "conv-test", "t1", VerificationMode::Hybrid).unwrap();
        create_thread(root, "t2", "T2", "Q2", VerificationMode::Hybrid).unwrap();

        std::fs::write(
            root.join("conventions.toml"),
            "[symbols.G]\nsymbol = \"G\"\ndefinition = \"reductive group\"\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/conventions.toml"),
            "[symbols.X]\nsymbol = \"X\"\ndefinition = \"curve in t1\"\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t2/conventions.toml"),
            "[symbols.X]\nsymbol = \"X\"\ndefinition = \"variety in t2\"\n",
        )
        .unwrap();

        create_card(root, "t2", "def-x", "Def X in t2", CardKind::Definition).unwrap();
        update_claim_link(root, "t2", "def-x", CardLinkField::Conventions, "X", true).unwrap();
        update_claim_link(root, "t2", "def-x", CardLinkField::Conventions, "G", true).unwrap();
        create_card(root, "t1", "lem", "Lemma", CardKind::Claim).unwrap();
        update_claim_link(root, "t1", "lem", CardLinkField::Deps, "t2/def-x", true).unwrap();
        create_card(root, "t1", "thm", "Thm", CardKind::Claim).unwrap();
        update_claim_link(root, "t1", "thm", CardLinkField::Deps, "lem", true).unwrap();
        update_claim_link(root, "t1", "thm", CardLinkField::Conventions, "X", true).unwrap();
        update_claim_link(root, "t1", "thm", CardLinkField::Conventions, "G", true).unwrap();

        let ws = Workspace::load(root).unwrap();
        let thm = ws.card("t1", "thm").unwrap();
        let closure = collect_transitive_defs_workspace(&ws, "t1", "thm", &thm.frontmatter.deps);

        // Pretend t1 already emitted shared G and t1-local X in `## Conventions`.
        let mut emitted: BTreeSet<(Option<String>, String)> = BTreeSet::new();
        emitted.insert((None, "G".into()));
        emitted.insert((Some("t1".into()), "X".into()));

        let lines = collect_upstream_convention_lines(
            &ws,
            "t1",
            &thm.frontmatter.deps,
            &closure,
            None,
            &mut emitted,
        );
        // Shared G must NOT be duplicated, while t2's distinct local X MUST be preserved.
        assert_eq!(lines.len(), 1);
        assert!(lines[0].contains("[from thread `t2`]"));
        assert!(lines[0].contains("variety in t2"));
    }
}
