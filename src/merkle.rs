mod restamp;
mod taint_acc;
pub use restamp::restamp_legacy_receipts;
use taint_acc::CardTaintAcc;

use crate::library::{EffectiveExcerptStatus, parse_source_ref, resolve_excerpt_context_ref};
use crate::model::*;
use crate::workspace::{ThreadData, Workspace, safe_join};
use sha2::{Digest, Sha256};
use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub(crate) use crate::fsutil::canonicalize_text;
pub use crate::fsutil::{sha256_bytes, sha256_file};
pub use crate::identifiers::{CardKey, parse_card_ref};
pub use crate::model::compute_card_statement_hash;

/// Snapshot of on-disk SHA-256 hashes (including transitive local Lean import closures for
/// `formal_proof` checks) for every check script declared on a card.
pub fn current_check_file_hashes(thread: &ThreadData, doc: &ClaimDoc) -> BTreeMap<String, String> {
    let mut cache = crate::lean::LeanEvalCache::default();
    current_check_file_hashes_cached(thread, doc, &mut cache)
}

fn current_check_file_hashes_cached(
    thread: &ThreadData,
    doc: &ClaimDoc,
    lean_cache: &mut crate::lean::LeanEvalCache,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for ch in &doc.frontmatter.checks {
        let h = lean_cache
            .compute_check_file_hash(&thread.ws_root, &thread.dir, ch)
            .unwrap_or_else(|| "MISSING_FILE".to_string());
        out.insert(ch.id.clone(), h);
    }
    out
}

#[derive(Debug, Clone)]
pub struct ThreadEvaluation {
    pub states: BTreeMap<String, DerivedClaimState>,
    pub diagnostics: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct WorkspaceEvaluation {
    pub threads: BTreeMap<String, ThreadEvaluation>,
    pub diagnostics: Vec<String>,
}

impl WorkspaceEvaluation {
    pub fn card(&self, thread: &str, card: &str) -> Option<&DerivedClaimState> {
        self.threads.get(thread).and_then(|te| te.states.get(card))
    }
}

/// Find every card participating in a directed dependency cycle (SCC of size >= 2 or self-loop)
/// over non-`DeadEnd` `deps` edges in deterministic O(V + E) time using iterative Tarjan's SCC.
pub(crate) fn find_cycle_nodes(ws: &Workspace) -> BTreeSet<CardKey> {
    struct TarjanFrame {
        v: CardKey,
        idx: usize,
        deps: Vec<CardKey>,
        next_dep: usize,
        self_loop: bool,
    }
    struct TarjanState<'a> {
        ws: &'a Workspace,
        next_index: usize,
        indices: BTreeMap<CardKey, usize>,
        lowlink: BTreeMap<CardKey, usize>,
        scc_stack: Vec<CardKey>,
        on_stack: BTreeSet<CardKey>,
        cycles: BTreeSet<CardKey>,
    }

    impl TarjanState<'_> {
        fn push_node(&mut self, v: CardKey, call_stack: &mut Vec<TarjanFrame>) {
            let idx = self.next_index;
            self.next_index += 1;
            self.indices.insert(v.clone(), idx);
            self.lowlink.insert(v.clone(), idx);
            self.scc_stack.push(v.clone());
            self.on_stack.insert(v.clone());
            let mut deps = Vec::new();
            if let Some(doc) = self.ws.card(&v.thread, &v.card)
                && doc.frontmatter.kind != CardKind::DeadEnd
            {
                deps = doc
                    .frontmatter
                    .deps
                    .iter()
                    .filter_map(|raw| {
                        let (dt, dc) = parse_card_ref(&v.thread, raw);
                        self.ws.card(dt, dc).map(|_| CardKey::new(dt, dc))
                    })
                    .collect();
                deps.sort();
                deps.dedup();
            }
            call_stack.push(TarjanFrame {
                v,
                idx,
                deps,
                next_dep: 0,
                self_loop: false,
            });
        }

        fn finish_frame(&mut self, finished: TarjanFrame, parent: Option<&CardKey>) {
            let finished_low = self.lowlink.get(&finished.v).copied();
            if finished_low == Some(finished.idx) {
                let mut scc = Vec::new();
                while let Some(w) = self.scc_stack.pop() {
                    self.on_stack.remove(&w);
                    let done = w == finished.v;
                    scc.push(w);
                    if done {
                        break;
                    }
                }
                if scc.len() >= 2 || finished.self_loop {
                    self.cycles.extend(scc);
                }
            }
            if let Some(pv) = parent
                && let Some(child_low) = finished_low
                && let Some(p_low) = self.lowlink.get_mut(pv)
                && child_low < *p_low
            {
                *p_low = child_low;
            }
        }

        fn visit_iterative(&mut self, root: CardKey) {
            let mut call_stack = Vec::new();
            self.push_node(root, &mut call_stack);
            while let Some(frame) = call_stack.last_mut() {
                if frame.next_dep < frame.deps.len() {
                    let w = frame.deps[frame.next_dep].clone();
                    frame.next_dep += 1;
                    if w == frame.v {
                        frame.self_loop = true;
                    }
                    if !self.indices.contains_key(&w) {
                        self.push_node(w, &mut call_stack);
                    } else if self.on_stack.contains(&w)
                        && let Some(w_idx) = self.indices.get(&w).copied()
                        && let Some(v_low) = self.lowlink.get_mut(&frame.v)
                        && w_idx < *v_low
                    {
                        *v_low = w_idx;
                    }
                } else if let Some(finished) = call_stack.pop() {
                    let parent = call_stack.last().map(|p| &p.v);
                    self.finish_frame(finished, parent);
                }
            }
        }
    }

    let mut state = TarjanState {
        ws,
        next_index: 0,
        indices: BTreeMap::new(),
        lowlink: BTreeMap::new(),
        scc_stack: Vec::new(),
        on_stack: BTreeSet::new(),
        cycles: BTreeSet::new(),
    };
    for (t_slug, td) in &ws.threads {
        for c_id in td.claims.keys() {
            let root = CardKey::new(t_slug, c_id);
            if !state.indices.contains_key(&root) {
                state.visit_iterative(root);
            }
        }
    }
    state.cycles
}

struct CachedProofResolution {
    merkle_token: String,
    error_message: Option<String>,
}

#[derive(Default)]
struct ProofHashCache {
    entries: BTreeMap<(String, String), CachedProofResolution>,
    files: crate::proof_file::ProofFileCache,
}

fn resolve_proof_file_cached<'a>(
    cache: &'a mut ProofHashCache,
    thread_slug: &str,
    thread_dir: &Path,
    pf: &str,
) -> &'a CachedProofResolution {
    let cache_key = (thread_slug.to_string(), pf.to_string());
    let files = &mut cache.files;
    cache.entries.entry(cache_key).or_insert_with(|| {
        match files.resolve_proof_file(thread_dir, pf) {
            Ok(resolved) => CachedProofResolution {
                merkle_token: resolved.merkle_hash_token(),
                error_message: None,
            },
            Err(err) => CachedProofResolution {
                merkle_token: err.merkle_sentinel().to_string(),
                error_message: Some(err.to_string()),
            },
        }
    })
}

#[derive(Debug, Clone, Copy)]
struct HashOptions {
    include_excerpt_status: bool,
    thread_qualified_deps: bool,
}

/// Evaluate the complete workspace-wide Merkle DAG and derived epistemic states across all threads.
/// Supports local (`lemma`) and cross-thread (`other-thread/lemma`) dependencies, two-tier conventions
/// (thread-local overriding optional workspace-root `conventions.toml`), `CardKind` (`claim`, `definition`,
/// `example`), unified `SRC` library excerpts (`context`, shared `conventions`, unhashed `## Notes`,
/// `suspect`), statement locks, non-destructive excerpt verification with legacy hash compatibility,
/// typed taint categories, and post-referee check script modification warnings.
pub fn evaluate_workspace(ws: &Workspace) -> WorkspaceEvaluation {
    evaluate_workspace_inner(ws, false)
}

/// Evaluate workspace while unconditionally computing legacy hash variants for every card
/// (used by 3-way `.evidence/` merges where remote branches may hold legacy-hashed receipts).
pub fn evaluate_workspace_with_all_legacy(ws: &Workspace) -> WorkspaceEvaluation {
    evaluate_workspace_inner(ws, true)
}

fn evaluate_workspace_inner(ws: &Workspace, force_all_legacy: bool) -> WorkspaceEvaluation {
    let mut interface_hashes: BTreeMap<CardKey, String> = BTreeMap::new();
    let mut hashes: BTreeMap<CardKey, String> = BTreeMap::new();
    let mut legacy_v1_canon_hashes: BTreeMap<CardKey, String> = BTreeMap::new();
    let mut legacy_dep_hashes: BTreeMap<CardKey, String> = BTreeMap::new();
    let mut legacy_excerpt_hashes: BTreeMap<CardKey, String> = BTreeMap::new();
    let mut proof_cache = ProofHashCache::default();
    let cycles = find_cycle_nodes(ws);

    for (t_slug, td) in &ws.threads {
        for c_id in td.claims.keys() {
            compute_interface_hash(
                ws,
                &CardKey::new(t_slug, c_id),
                &mut interface_hashes,
                &cycles,
            );
        }
    }

    for (t_slug, td) in &ws.threads {
        for c_id in td.claims.keys() {
            compute_hash_v2(
                ws,
                &CardKey::new(t_slug, c_id),
                &interface_hashes,
                &mut hashes,
                &cycles,
                &mut proof_cache,
            );
        }
    }

    let (legacy_targets, needs_legacy_dep, needs_legacy_excerpt) =
        restamp::collect_legacy_hash_plan(ws, &hashes, force_all_legacy);
    if !legacy_targets.is_empty() {
        let legacy_v1_canon_opts = HashOptions {
            include_excerpt_status: false,
            thread_qualified_deps: false,
        };
        let legacy_dep_opts = HashOptions {
            include_excerpt_status: false,
            thread_qualified_deps: true,
        };
        let legacy_excerpt_opts = HashOptions {
            include_excerpt_status: true,
            thread_qualified_deps: true,
        };
        for key in &legacy_targets {
            compute_hash_v1(
                ws,
                key,
                legacy_v1_canon_opts,
                &mut legacy_v1_canon_hashes,
                &cycles,
                &mut proof_cache,
            );
            if needs_legacy_dep {
                compute_hash_v1(
                    ws,
                    key,
                    legacy_dep_opts,
                    &mut legacy_dep_hashes,
                    &cycles,
                    &mut proof_cache,
                );
            }
            if needs_legacy_excerpt {
                compute_hash_v1(
                    ws,
                    key,
                    legacy_excerpt_opts,
                    &mut legacy_excerpt_hashes,
                    &cycles,
                    &mut proof_cache,
                );
            }
        }
    }

    // 2. Compute derived epistemic state and transitive typed taint propagation across threads.
    let derive_ctx = DeriveContext {
        ws,
        interface_hashes: &interface_hashes,
        hashes: &hashes,
        legacy_v1_canon_hashes: &legacy_v1_canon_hashes,
        legacy_dep_hashes: &legacy_dep_hashes,
        legacy_excerpt_hashes: &legacy_excerpt_hashes,
        cycles: &cycles,
        proof_cache: &proof_cache.entries,
        lean_cache: RefCell::new(crate::lean::LeanEvalCache::default()),
        spool_cache: RefCell::new(BTreeMap::new()),
    };
    let mut all_states: BTreeMap<CardKey, DerivedClaimState> = BTreeMap::new();
    for (t_slug, td) in &ws.threads {
        for c_id in td.claims.keys() {
            let key = CardKey::new(t_slug, c_id);
            derive_card(&derive_ctx, &key, &mut all_states);
        }
    }

    // 3. Partition results back into per-thread evaluations + workspace diagnostics.
    let mut global_diags = ws.parse_errors.clone();
    global_diags.extend(ws.library.parse_errors.iter().cloned());
    for mount in &ws.spools.corrupt_pins {
        global_diags.push(format!(
            "corrupt spool pin file `.evidence/_spools/{mount}.json`"
        ));
    }

    let mut threads: BTreeMap<String, ThreadEvaluation> = BTreeMap::new();
    for (t_slug, td) in &ws.threads {
        let mut t_states = BTreeMap::new();
        let mut t_diags = ws.parse_errors.clone();
        t_diags.extend(td.parse_errors.iter().cloned());
        t_diags.extend(ws.library.parse_errors.iter().cloned());
        for mount in &ws.spools.corrupt_pins {
            t_diags.push(format!(
                "corrupt spool pin file `.evidence/_spools/{mount}.json`"
            ));
        }
        global_diags.extend(td.parse_errors.iter().cloned());

        for c_id in td.claims.keys() {
            let key = CardKey::new(t_slug, c_id);
            if let Some(st) = all_states.remove(&key) {
                for d in &st.diagnostics {
                    let msg = format!("{t_slug}/{c_id}: {d}");
                    t_diags.push(msg.clone());
                    global_diags.push(msg);
                }
                t_states.insert(c_id.clone(), st);
            }
        }

        threads.insert(
            t_slug.clone(),
            ThreadEvaluation {
                states: t_states,
                diagnostics: t_diags,
            },
        );
    }

    WorkspaceEvaluation {
        threads,
        diagnostics: global_diags,
    }
}

/// Compute the relocation-invariant interface hash (`autocrank-interface-v1`) for a single card.
pub fn compute_card_interface_hash(ws: &Workspace, thread: &str, card: &str) -> String {
    let cycles = find_cycle_nodes(ws);
    let mut cache = BTreeMap::new();
    compute_interface_hash(ws, &CardKey::new(thread, card), &mut cache, &cycles)
}

fn sorted_dep_keys(thread_slug: &str, deps: &[String]) -> Vec<CardKey> {
    let mut dep_keys: Vec<CardKey> = deps
        .iter()
        .filter(|raw| crate::identifiers::parse_spool_ref(raw).is_none())
        .map(|raw| {
            let (dt, dc) = parse_card_ref(thread_slug, raw);
            CardKey::new(dt, dc)
        })
        .collect();
    dep_keys.sort();
    dep_keys.dedup();
    dep_keys
}

fn sorted_spool_refs(refs: &[String]) -> Vec<(&str, &str)> {
    let mut out: Vec<(&str, &str)> = refs
        .iter()
        .filter_map(|raw| crate::identifiers::parse_spool_ref(raw))
        .collect();
    out.sort();
    out.dedup();
    out
}

fn hash_lp(hasher: &mut Sha256, bytes: &[u8]) {
    hasher.update((bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

fn hash_spool_refs_into(
    ws: &Workspace,
    tag_prefix: &str,
    refs: &[(&str, &str)],
    only_definitions: bool,
    hasher: &mut Sha256,
) {
    if refs.is_empty() {
        return;
    }
    let mut entries: Vec<(String, String, String, String)> = Vec::new();
    for &(mount, id) in refs {
        let mount_cfg = ws.spools.get_mount(mount);
        let pin = ws.spools.get_pin(mount, id);
        if only_definitions && !pin.is_some_and(SpoolPinEntry::is_definition) {
            continue;
        }
        let pack_name = mount_cfg
            .map(|m| m.pack_name.clone())
            .unwrap_or_else(|| mount.to_string());
        let (kind, ih) = match pin {
            Some(p) => (p.kind.clone(), p.interface_hash.clone()),
            None => ("missing".to_string(), "MISSING_SPOOL_PIN".to_string()),
        };
        entries.push((pack_name, id.to_string(), kind, ih));
    }
    entries.sort();
    for (pack_name, id, kind, ih) in &entries {
        hash_lp(hasher, tag_prefix.as_bytes());
        hash_lp(hasher, kind.as_bytes());
        hash_lp(hasher, pack_name.as_bytes());
        hash_lp(hasher, id.as_bytes());
        hash_lp(hasher, ih.as_bytes());
    }
}

fn hash_card_conventions(
    ws: &Workspace,
    thread_slug: &str,
    conventions: &[String],
    include_source_notation: bool,
    framed: bool,
    hasher: &mut Sha256,
) {
    let mut conv_ids = conventions.to_vec();
    conv_ids.sort();
    conv_ids.dedup();
    let mut any_expanded = false;
    for cid in &conv_ids {
        let cv = ws.resolve_convention(thread_slug, cid).map(|(c, _)| c);
        any_expanded |= hash_single_convention_entry(
            cid,
            cv,
            "CONV",
            b"MISSING_CONV",
            include_source_notation,
            framed,
            hasher,
        );
    }
    if any_expanded {
        let eff_raw = ws.effective_conventions(thread_slug);
        let eff_map: BTreeMap<String, &crate::model::Convention> =
            eff_raw.into_iter().map(|(k, (cv, _, _))| (k, cv)).collect();
        for dep_key in
            crate::conventions::resolve_expanded_transitive_keys(&conv_ids, &eff_map, false)
        {
            if let Some(cv) = eff_map.get(&dep_key) {
                hash_expanded_dep_entry(&dep_key, cv, "CONV_EXP_DEP", framed, hasher);
            }
        }
    }
}

#[derive(Clone, Copy)]
struct SourceHashOpts {
    include_excerpt_status: bool,
    include_source_notation: bool,
    framed: bool,
}

fn hash_card_sources(
    ws: &Workspace,
    thread_slug: &str,
    claim: &ClaimDoc,
    opts: SourceHashOpts,
    hasher: &mut Sha256,
) {
    let mut src_ids = claim.frontmatter.sources.clone();
    src_ids.sort();
    src_ids.dedup();
    for raw_ref in &src_ids {
        if crate::identifiers::parse_spool_ref(raw_ref).is_some() {
            continue;
        }
        let (sid, ex_opt) = parse_source_ref(raw_ref);
        if opts.framed {
            hash_lp(hasher, b"SRC");
            hash_lp(hasher, raw_ref.as_bytes());
        } else {
            hasher.update(b"\nSRC:");
            hasher.update(raw_ref.as_bytes());
            hasher.update(b"=");
        }
        match ws.resolve_source(thread_slug, sid) {
            Some(crate::workspace::ResolvedSource::ThreadLocal(src)) => {
                if opts.framed {
                    hash_lp(hasher, b"LOCAL_SRC");
                    hash_lp(hasher, src.provenance.label().as_bytes());
                    hash_lp(hasher, canonicalize_text(&src.citation).as_bytes());
                } else {
                    hasher.update(src.provenance.label().as_bytes());
                    hasher.update(b"|");
                    hasher.update(canonicalize_text(&src.citation).as_bytes());
                }
            }
            Some(crate::workspace::ResolvedSource::Library(lsrc)) => {
                // Normalize ExternalRef to local_pdf on canonical excerpt-pinned citations so
                // later attaching a local PDF copy never stales existing passing checks or referee PASSes.
                let prov_lbl = if !opts.include_excerpt_status
                    && ex_opt.is_some()
                    && lsrc.provenance == SourceProvenance::ExternalRef
                {
                    SourceProvenance::LocalPdf.label()
                } else {
                    lsrc.provenance.label()
                };
                if opts.framed {
                    hash_lp(hasher, b"LIB_SRC");
                    hash_lp(hasher, prov_lbl.as_bytes());
                    hash_lp(hasher, canonicalize_text(&lsrc.citation).as_bytes());
                    if ex_opt.is_none() {
                        let src_scope = crate::conventions::resolve_source_ambient_scope(lsrc);
                        crate::conventions::hash_ambient_scope_framed_into(
                            &src_scope, "SRC_", hasher,
                        );
                    }
                } else {
                    hasher.update(prov_lbl.as_bytes());
                    hasher.update(b"|");
                    hasher.update(canonicalize_text(&lsrc.citation).as_bytes());
                    if ex_opt.is_none() {
                        let src_scope = crate::conventions::resolve_source_ambient_scope(lsrc);
                        crate::conventions::hash_ambient_scope_into(&src_scope, "SRC_", hasher);
                    }
                }
            }
            None => {
                if opts.framed {
                    hash_lp(hasher, b"MISSING_SRC");
                } else {
                    hasher.update(b"MISSING_SRC");
                }
            }
        }
        if let Some(ex_slug) = ex_opt {
            if opts.framed {
                hash_lp(hasher, b"EX");
            } else {
                hasher.update(b"|EX:");
            }
            if let Some(ex_doc) = ws.library.excerpts.get(sid).and_then(|m| m.get(ex_slug)) {
                let status_lbl = if opts.include_excerpt_status {
                    ex_doc.frontmatter.status.label()
                } else {
                    "verified"
                };
                if opts.framed {
                    hash_lp(hasher, b"PRESENT");
                    hash_lp(hasher, status_lbl.as_bytes());
                    hash_lp(hasher, canonicalize_text(&ex_doc.verbatim_body).as_bytes());
                } else {
                    hasher.update(status_lbl.as_bytes());
                    hasher.update(b":");
                    hasher.update(canonicalize_text(&ex_doc.verbatim_body).as_bytes());
                }
                let mut seen_ctx = BTreeSet::new();
                if let Some(ref ae) = claim.frontmatter.audited_excerpt {
                    let (ae_sid, ae_ex) = parse_source_ref(ae);
                    if let Some(ae_slug) = ae_ex {
                        seen_ctx.insert((ae_sid.to_string(), ae_slug.to_string()));
                    }
                }
                seen_ctx.insert((sid.to_string(), ex_slug.to_string()));
                hash_excerpt_extras(ws, sid, ex_doc, opts, &mut seen_ctx, hasher);
            } else if opts.framed {
                hash_lp(hasher, b"MISSING_EXCERPT");
            } else {
                hasher.update(b"MISSING_EXCERPT");
            }
        }
    }
}

/// Strictly-tagged, length-prefixed, relocation-invariant interface hash (`autocrank-interface-v1`).
/// Absent/empty sections contribute zero bytes so future optional scope fields remain backward-compatible.
/// - Always hashes: `kind` (when != Claim), `statement_section`, and own `conventions` (excluding `source_notation`).
/// - For `Definition` and `Example`: also hashes direct `deps`' `interface_hash`es and `sources`.
/// - For `Claim`: hashes direct `Definition` `deps`' `interface_hash`es only (omitting `Claim.sources`
///   and `DEF`s behind `Claim` `deps` so lock-before-prove and upstream proof refactors never cascade).
fn interface_hash_deps_for(ws: &Workspace, key: &CardKey) -> Vec<CardKey> {
    let Some(claim) = ws.card(&key.thread, &key.card) else {
        return Vec::new();
    };
    let kind = claim.frontmatter.kind;
    if kind == CardKind::DeadEnd || claim.frontmatter.deps.is_empty() {
        return Vec::new();
    }
    sorted_dep_keys(&key.thread, &claim.frontmatter.deps)
        .into_iter()
        .filter(|dk| {
            matches!(kind, CardKind::Definition | CardKind::Example)
                || ws
                    .card(&dk.thread, &dk.card)
                    .is_some_and(|d| d.frontmatter.kind == CardKind::Definition)
        })
        .collect()
}

fn compute_interface_hash_leaf(
    ws: &Workspace,
    key: &CardKey,
    cache: &mut BTreeMap<CardKey, String>,
    cycles: &BTreeSet<CardKey>,
) -> String {
    if cycles.contains(key) {
        cache.insert(key.clone(), "CYCLE".to_string());
        return "CYCLE".to_string();
    }
    if let Some(h) = cache.get(key) {
        return h.clone();
    }
    let Some(thread) = ws.threads.get(&key.thread) else {
        return format!("MISSING:{key}");
    };
    let Some(claim) = thread.claims.get(&key.card) else {
        return format!("MISSING:{key}");
    };

    let mut hasher = Sha256::new();
    hasher.update(b"autocrank-interface-v1\0");
    let kind = claim.frontmatter.kind;
    if kind != CardKind::Claim {
        hash_lp(&mut hasher, b"KIND");
        hash_lp(&mut hasher, kind.label().as_bytes());
    }
    hash_lp(&mut hasher, b"STATEMENT");
    hash_lp(
        &mut hasher,
        canonicalize_text(&claim.statement_section).as_bytes(),
    );

    let ambient = crate::conventions::resolve_thread_ambient_scope(
        &ws.conventions,
        Some(&thread.conventions),
    );
    crate::conventions::hash_ambient_scope_framed_into(&ambient, "", &mut hasher);

    if !claim.frontmatter.conventions.is_empty() {
        hash_card_conventions(
            ws,
            &key.thread,
            &claim.frontmatter.conventions,
            false,
            true,
            &mut hasher,
        );
    }

    if kind != CardKind::DeadEnd && !claim.frontmatter.deps.is_empty() {
        let mut dep_entries: Vec<(String, String)> = interface_hash_deps_for(ws, key)
            .into_iter()
            .map(|dk| {
                let ih = if cycles.contains(&dk) {
                    "CYCLE".to_string()
                } else if let Some(h) = cache.get(&dk) {
                    h.clone()
                } else {
                    format!("MISSING:{dk}")
                };
                (dk.card, ih)
            })
            .collect();
        dep_entries.sort();
        for (slug, ih) in &dep_entries {
            hash_lp(&mut hasher, b"DEP");
            hash_lp(&mut hasher, slug.as_bytes());
            hash_lp(&mut hasher, ih.as_bytes());
        }
        let spool_deps = sorted_spool_refs(&claim.frontmatter.deps);
        let only_defs = !matches!(kind, CardKind::Definition | CardKind::Example);
        hash_spool_refs_into(ws, "SPOOL_DEP", &spool_deps, only_defs, &mut hasher);
    }

    if matches!(kind, CardKind::Definition | CardKind::Example)
        && !claim.frontmatter.sources.is_empty()
    {
        hash_card_sources(
            ws,
            &thread.slug,
            claim,
            SourceHashOpts {
                include_excerpt_status: false,
                include_source_notation: false,
                framed: true,
            },
            &mut hasher,
        );
        let spool_srcs = sorted_spool_refs(&claim.frontmatter.sources);
        hash_spool_refs_into(ws, "SPOOL_SRC", &spool_srcs, false, &mut hasher);
    }

    let digest = hex::encode(hasher.finalize());
    cache.insert(key.clone(), digest.clone());
    digest
}

fn compute_interface_hash(
    ws: &Workspace,
    key: &CardKey,
    cache: &mut BTreeMap<CardKey, String>,
    cycles: &BTreeSet<CardKey>,
) -> String {
    let mut stack: Vec<(CardKey, bool)> = vec![(key.clone(), false)];
    while let Some((cur, expanded)) = stack.pop() {
        if cache.contains_key(&cur) {
            continue;
        }
        if cycles.contains(&cur) {
            cache.insert(cur, "CYCLE".to_string());
            continue;
        }
        if !expanded {
            if ws.card(&cur.thread, &cur.card).is_none() {
                continue;
            }
            stack.push((cur.clone(), true));
            for dk in interface_hash_deps_for(ws, &cur).into_iter().rev() {
                if !cache.contains_key(&dk) && !cycles.contains(&dk) {
                    stack.push((dk, false));
                }
            }
        } else {
            compute_interface_hash_leaf(ws, &cur, cache, cycles);
        }
    }
    if cycles.contains(key) {
        "CYCLE".to_string()
    } else if let Some(h) = cache.get(key) {
        h.clone()
    } else {
        format!("MISSING:{key}")
    }
}

/// Canonical length-prefixed `autocrank-merkle-v2` card hash: binds `interface_hash`, `## Proof`,
/// `proof_file`, direct `deps`' `interface_hash`es (never upstream proof text), and
/// `Claim`/`DeadEnd` `sources` (with `source_notation` excluded from shared convention hashes).
fn compute_hash_v2(
    ws: &Workspace,
    key: &CardKey,
    interface_hashes: &BTreeMap<CardKey, String>,
    hashes: &mut BTreeMap<CardKey, String>,
    cycles: &BTreeSet<CardKey>,
    proof_cache: &mut ProofHashCache,
) -> String {
    if cycles.contains(key) {
        return "CYCLE".to_string();
    }
    if let Some(h) = hashes.get(key) {
        return h.clone();
    }
    let Some(thread) = ws.threads.get(&key.thread) else {
        return format!("MISSING:{key}");
    };
    let Some(claim) = thread.claims.get(&key.card) else {
        return format!("MISSING:{key}");
    };

    let mut hasher = Sha256::new();
    hasher.update(b"autocrank-merkle-v2\0");
    let own_ih = interface_hashes
        .get(key)
        .map(String::as_str)
        .unwrap_or("MISSING_IFACE");
    hash_lp(&mut hasher, b"IFACE");
    hash_lp(&mut hasher, own_ih.as_bytes());

    hash_lp(&mut hasher, b"PROOF");
    hash_lp(
        &mut hasher,
        canonicalize_text(&claim.proof_section).as_bytes(),
    );

    if let Some(ref pf) = claim.frontmatter.proof_file {
        hash_lp(&mut hasher, b"PROOF_FILE");
        hash_lp(&mut hasher, pf.as_bytes());
        let cached = resolve_proof_file_cached(proof_cache, &key.thread, &thread.dir, pf);
        hash_lp(&mut hasher, cached.merkle_token.as_bytes());
    }

    let dep_keys = sorted_dep_keys(&key.thread, &claim.frontmatter.deps);
    if claim.frontmatter.kind == CardKind::DeadEnd {
        let mut slugs: Vec<&str> = dep_keys.iter().map(|dk| dk.card.as_str()).collect();
        slugs.sort();
        for slug in slugs {
            hash_lp(&mut hasher, b"DEAD_DEP");
            hash_lp(&mut hasher, slug.as_bytes());
        }
    } else {
        let mut dep_entries: Vec<(String, String)> = dep_keys
            .iter()
            .map(|dk| {
                let ih = if cycles.contains(dk) {
                    "CYCLE".to_string()
                } else if let Some(h) = interface_hashes.get(dk) {
                    h.clone()
                } else {
                    format!("MISSING:{dk}")
                };
                (dk.card.clone(), ih)
            })
            .collect();
        dep_entries.sort();
        for (slug, ih) in &dep_entries {
            hash_lp(&mut hasher, b"DEP");
            hash_lp(&mut hasher, slug.as_bytes());
            hash_lp(&mut hasher, ih.as_bytes());
        }
        let spool_deps = sorted_spool_refs(&claim.frontmatter.deps);
        hash_spool_refs_into(ws, "SPOOL_DEP", &spool_deps, false, &mut hasher);
    }

    // Definition/Example sources are already bound inside `IFACE`.
    if !matches!(
        claim.frontmatter.kind,
        CardKind::Definition | CardKind::Example
    ) {
        hash_card_sources(
            ws,
            &thread.slug,
            claim,
            SourceHashOpts {
                include_excerpt_status: false,
                include_source_notation: false,
                framed: true,
            },
            &mut hasher,
        );
        let spool_srcs = sorted_spool_refs(&claim.frontmatter.sources);
        hash_spool_refs_into(ws, "SPOOL_SRC", &spool_srcs, false, &mut hasher);
    }

    let digest = hex::encode(hasher.finalize());
    hashes.insert(key.clone(), digest.clone());
    digest
}

fn compute_hash_v1_leaf(
    ws: &Workspace,
    key: &CardKey,
    opts: HashOptions,
    hashes: &mut BTreeMap<CardKey, String>,
    cycles: &BTreeSet<CardKey>,
    proof_cache: &mut ProofHashCache,
) -> String {
    if cycles.contains(key) {
        return "CYCLE".to_string();
    }
    if let Some(h) = hashes.get(key) {
        return h.clone();
    }

    let Some(thread) = ws.threads.get(&key.thread) else {
        return format!("MISSING:{key}");
    };
    let Some(claim) = thread.claims.get(&key.card) else {
        return format!("MISSING:{key}");
    };

    let mut hasher = Sha256::new();
    hasher.update(b"autocrank-merkle-v1\n");

    if claim.frontmatter.kind != CardKind::Claim {
        hasher.update(b"KIND:");
        hasher.update(claim.frontmatter.kind.label().as_bytes());
        hasher.update(b"\n");
    }

    hasher.update(b"STATEMENT:\n");
    hasher.update(canonicalize_text(&claim.statement_section).as_bytes());
    hasher.update(b"\nPROOF:\n");
    hasher.update(canonicalize_text(&claim.proof_section).as_bytes());

    if let Some(ref pf) = claim.frontmatter.proof_file {
        hasher.update(b"\nPROOF_FILE:");
        hasher.update(pf.as_bytes());
        hasher.update(b":");
        let cached = resolve_proof_file_cached(proof_cache, &key.thread, &thread.dir, pf);
        hasher.update(cached.merkle_token.as_bytes());
    }

    let dep_keys = sorted_dep_keys(&key.thread, &claim.frontmatter.deps);
    let lookup_dep_hash = |dk: &CardKey, hashes: &BTreeMap<CardKey, String>| -> String {
        if cycles.contains(dk) {
            "CYCLE".to_string()
        } else if let Some(h) = hashes.get(dk) {
            h.clone()
        } else {
            format!("MISSING:{dk}")
        }
    };

    if opts.thread_qualified_deps {
        let mut labeled: Vec<(String, CardKey)> = dep_keys
            .into_iter()
            .map(|dk| (dk.display_for(&key.thread), dk))
            .collect();
        labeled.sort_by(|a, b| a.0.cmp(&b.0));
        for (dep_label, dk) in &labeled {
            if claim.frontmatter.kind == CardKind::DeadEnd {
                hasher.update(b"\nDEAD_DEP:");
                hasher.update(dep_label.as_bytes());
            } else {
                let dh = lookup_dep_hash(dk, hashes);
                hasher.update(b"\nDEP:");
                hasher.update(dep_label.as_bytes());
                hasher.update(b"=");
                hasher.update(dh.as_bytes());
            }
        }
    } else if claim.frontmatter.kind == CardKind::DeadEnd {
        let mut slugs: Vec<&str> = dep_keys.iter().map(|dk| dk.card.as_str()).collect();
        slugs.sort();
        for slug in slugs {
            hasher.update(b"\nDEAD_DEP:");
            hasher.update(slug.as_bytes());
        }
    } else {
        let mut dep_entries: Vec<(String, String)> = dep_keys
            .iter()
            .map(|dk| {
                let dh = lookup_dep_hash(dk, hashes);
                (dk.card.clone(), dh)
            })
            .collect();
        dep_entries.sort();
        for (slug, dh) in &dep_entries {
            hasher.update(b"\nDEP:");
            hasher.update(slug.as_bytes());
            hasher.update(b"=");
            hasher.update(dh.as_bytes());
        }
    }

    hash_card_conventions(
        ws,
        &key.thread,
        &claim.frontmatter.conventions,
        true,
        false,
        &mut hasher,
    );
    hash_card_sources(
        ws,
        &thread.slug,
        claim,
        SourceHashOpts {
            include_excerpt_status: opts.include_excerpt_status,
            include_source_notation: true,
            framed: false,
        },
        &mut hasher,
    );

    let digest = hex::encode(hasher.finalize());
    hashes.insert(key.clone(), digest.clone());
    digest
}

/// Legacy `autocrank-merkle-v1` card hash (folds full upstream `merkle_hash` and `source_notation`)
/// retained strictly for read-time backward compatibility, 3-way merges, and `migrate-hashes` restamping.
fn compute_hash_v1(
    ws: &Workspace,
    key: &CardKey,
    opts: HashOptions,
    hashes: &mut BTreeMap<CardKey, String>,
    cycles: &BTreeSet<CardKey>,
    proof_cache: &mut ProofHashCache,
) -> String {
    let mut stack: Vec<(CardKey, bool)> = vec![(key.clone(), false)];
    while let Some((cur, expanded)) = stack.pop() {
        if hashes.contains_key(&cur) || cycles.contains(&cur) {
            continue;
        }
        if !expanded {
            let Some(claim) = ws.card(&cur.thread, &cur.card) else {
                continue;
            };
            stack.push((cur.clone(), true));
            if claim.frontmatter.kind != CardKind::DeadEnd {
                for dk in sorted_dep_keys(&cur.thread, &claim.frontmatter.deps)
                    .into_iter()
                    .rev()
                {
                    if !hashes.contains_key(&dk) && !cycles.contains(&dk) {
                        stack.push((dk, false));
                    }
                }
            }
        } else {
            compute_hash_v1_leaf(ws, &cur, opts, hashes, cycles, proof_cache);
        }
    }
    if cycles.contains(key) {
        "CYCLE".to_string()
    } else if let Some(h) = hashes.get(key) {
        h.clone()
    } else {
        format!("MISSING:{key}")
    }
}

fn hash_single_convention_entry(
    cid: &str,
    cv: Option<&crate::model::Convention>,
    tag_prefix: &str,
    missing_tag: &[u8],
    include_source_notation: bool,
    framed: bool,
    hasher: &mut Sha256,
) -> bool {
    let mut has_expanded = false;
    if framed {
        hash_lp(hasher, tag_prefix.as_bytes());
        hash_lp(hasher, cid.as_bytes());
        if let Some(cv) = cv {
            hash_lp(hasher, b"PRESENT");
            hash_lp(hasher, canonicalize_text(&cv.symbol).as_bytes());
            hash_lp(hasher, canonicalize_text(&cv.definition).as_bytes());
            if include_source_notation
                && let Some(ref sn) = cv.source_notation
                && !sn.trim().is_empty()
            {
                hash_lp(hasher, b"CONV_SRC");
                hash_lp(hasher, canonicalize_text(sn).as_bytes());
            }
            if let Some(exp) = cv.normalized_expanded_tex() {
                has_expanded = true;
                hash_lp(hasher, b"CONV_EXP");
                hash_lp(hasher, canonicalize_text(exp).as_bytes());
            }
        } else {
            hash_lp(hasher, missing_tag);
        }
    } else {
        hasher.update(b"\n");
        hasher.update(tag_prefix.as_bytes());
        hasher.update(b":");
        hasher.update(cid.as_bytes());
        hasher.update(b"=");
        if let Some(cv) = cv {
            hasher.update(canonicalize_text(&cv.symbol).as_bytes());
            hasher.update(b"|");
            hasher.update(canonicalize_text(&cv.definition).as_bytes());
            if include_source_notation
                && let Some(ref sn) = cv.source_notation
                && !sn.trim().is_empty()
            {
                hasher.update(b"|SRC:");
                hasher.update(canonicalize_text(sn).as_bytes());
            }
            if let Some(exp) = cv.normalized_expanded_tex() {
                has_expanded = true;
                hasher.update(b"|EXP:");
                hasher.update(canonicalize_text(exp).as_bytes());
            }
        } else {
            hasher.update(missing_tag);
        }
    }
    has_expanded
}

fn hash_expanded_dep_entry(
    dep_key: &str,
    cv: &crate::model::Convention,
    tag_prefix: &str,
    framed: bool,
    hasher: &mut Sha256,
) {
    if framed {
        hash_lp(hasher, tag_prefix.as_bytes());
        hash_lp(hasher, dep_key.as_bytes());
        hash_lp(hasher, canonicalize_text(&cv.symbol).as_bytes());
        hash_lp(hasher, canonicalize_text(&cv.definition).as_bytes());
        if let Some(exp) = cv.normalized_expanded_tex() {
            hash_lp(hasher, b"CONV_EXP");
            hash_lp(hasher, canonicalize_text(exp).as_bytes());
        }
    } else {
        hasher.update(b"\n");
        hasher.update(tag_prefix.as_bytes());
        hasher.update(b":");
        hasher.update(dep_key.as_bytes());
        hasher.update(b"=");
        hasher.update(canonicalize_text(&cv.symbol).as_bytes());
        hasher.update(b"|");
        hasher.update(canonicalize_text(&cv.definition).as_bytes());
        if let Some(exp) = cv.normalized_expanded_tex() {
            hasher.update(b"|EXP:");
            hasher.update(canonicalize_text(exp).as_bytes());
        }
    }
}

fn hash_excerpt_shared_conventions(
    ws: &Workspace,
    conventions: &[String],
    opts: SourceHashOpts,
    hasher: &mut Sha256,
) {
    if conventions.is_empty() {
        return;
    }
    let mut cids = conventions.to_vec();
    cids.sort();
    cids.dedup();
    let mut any_expanded = false;
    for cid in &cids {
        any_expanded |= hash_single_convention_entry(
            cid,
            ws.conventions.symbols.get(cid),
            "EX_CONV",
            b"MISSING_SHARED_CONV",
            opts.include_source_notation,
            opts.framed,
            hasher,
        );
    }
    if any_expanded {
        let root_map: BTreeMap<String, &crate::model::Convention> = ws
            .conventions
            .symbols
            .iter()
            .map(|(k, cv)| (k.clone(), cv))
            .collect();
        for dep_key in crate::conventions::resolve_expanded_transitive_keys(&cids, &root_map, false)
        {
            if let Some(cv) = root_map.get(&dep_key) {
                hash_expanded_dep_entry(&dep_key, cv, "EX_CONV_EXP_DEP", opts.framed, hasher);
            }
        }
    }
}

fn hash_excerpt_extras(
    ws: &Workspace,
    sid: &str,
    ex_doc: &ExcerptDoc,
    opts: SourceHashOpts,
    seen_ctx: &mut BTreeSet<(String, String)>,
    hasher: &mut Sha256,
) {
    // Source + inline excerpt ambient scope (zero bytes when absent).
    let ex_scope = crate::conventions::resolve_excerpt_ambient_scope(
        ws.library.index.sources.get(sid),
        &ex_doc.frontmatter,
    );
    if opts.framed {
        crate::conventions::hash_ambient_scope_framed_into(&ex_scope, "EX_", hasher);
    } else {
        crate::conventions::hash_ambient_scope_into(&ex_scope, "EX_", hasher);
    }

    // Excerpt-scoped workspace-root shared conventions (excluding `suspect` and `## Notes`).
    hash_excerpt_shared_conventions(ws, &ex_doc.frontmatter.conventions, opts, hasher);

    // Transitive cycle-guarded excerpt-to-excerpt context links inside `library/`.
    if ex_doc.frontmatter.context.is_empty() {
        return;
    }
    let mut ctx_refs: Vec<(String, String)> = ex_doc
        .frontmatter
        .context
        .iter()
        .map(|r| {
            let (csid, cex) = resolve_excerpt_context_ref(sid, r);
            (csid.to_string(), cex.to_string())
        })
        .collect();
    ctx_refs.sort();
    ctx_refs.dedup();
    if opts.framed {
        hash_lp(hasher, b"EX_CTX_LIST");
        hasher.update((ctx_refs.len() as u64).to_le_bytes());
    }
    for (csid, cex) in ctx_refs {
        let is_cycle = !seen_ctx.insert((csid.clone(), cex.clone()));
        let c_doc = (!is_cycle)
            .then(|| ws.library.excerpts.get(&csid).and_then(|m| m.get(&cex)))
            .flatten();
        if opts.framed {
            hash_lp(hasher, b"EX_CTX");
            hash_lp(hasher, csid.as_bytes());
            hash_lp(hasher, cex.as_bytes());
            if is_cycle {
                hash_lp(hasher, b"CYCLE");
                continue;
            }
            if let Some(c_doc) = c_doc {
                let status_lbl = if opts.include_excerpt_status {
                    c_doc.frontmatter.status.label()
                } else {
                    "verified"
                };
                hash_lp(hasher, b"PRESENT");
                hash_lp(hasher, status_lbl.as_bytes());
                hash_lp(hasher, canonicalize_text(&c_doc.verbatim_body).as_bytes());
                hash_excerpt_extras(ws, &csid, c_doc, opts, seen_ctx, hasher);
                hash_lp(hasher, b"EX_CTX_END");
            } else {
                hash_lp(hasher, b"MISSING_EXCERPT");
            }
        } else {
            hasher.update(b"\nEX_CTX:");
            hasher.update(csid.as_bytes());
            hasher.update(b"#");
            hasher.update(cex.as_bytes());
            hasher.update(b"=");
            if is_cycle {
                hasher.update(b"CYCLE");
                continue;
            }
            if let Some(c_doc) = c_doc {
                let status_lbl = if opts.include_excerpt_status {
                    c_doc.frontmatter.status.label()
                } else {
                    "verified"
                };
                hasher.update(status_lbl.as_bytes());
                hasher.update(b":");
                hasher.update(canonicalize_text(&c_doc.verbatim_body).as_bytes());
                hash_excerpt_extras(ws, &csid, c_doc, opts, seen_ctx, hasher);
            } else {
                hasher.update(b"MISSING_EXCERPT");
            }
        }
    }
}

fn lean_signature_matches_target(sig: &str, target: &str) -> bool {
    let trimmed = sig.trim();
    let without_at = trimmed.strip_prefix('@').unwrap_or(trimmed);
    let Some(rest) = without_at.strip_prefix(target) else {
        return false;
    };
    rest.is_empty()
        || rest.starts_with(".{")
        || rest.starts_with(|c: char| c.is_whitespace() || matches!(c, ':' | '{' | '(' | '['))
}

/// Validate that a stored `CheckReceipt` matches the declared `CheckSpec` metadata (`kind`,
/// `spec_hash` when present) and, for passing `formal_proof` checks, carries standard Lean axioms.
pub fn is_check_receipt_valid_for_spec(spec: &CheckSpec, rec: &CheckReceipt) -> bool {
    if rec.kind != spec.kind {
        return false;
    }
    if let Some(ref sh) = rec.spec_hash
        && sh != &spec.spec_hash()
    {
        return false;
    }
    if spec.kind == CheckKind::FormalProof && rec.passed {
        let Some(ref axioms) = rec.lean_axioms else {
            return false;
        };
        if !axioms
            .iter()
            .all(|a| crate::lean::STANDARD_LEAN_AXIOMS.contains(&a.as_str()))
        {
            return false;
        }
        if rec.spec_hash.is_none() {
            if spec.fresh_checker {
                return false;
            }
            if let Some(target) = spec
                .target
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
                && let Some(sig) = rec
                    .lean_signature
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                && !lean_signature_matches_target(sig, target)
            {
                return false;
            }
        }
    }
    true
}

/// True iff a check receipt matches the card's current mathematical Merkle hash
/// (canonical or read-time `legacy_merkle_hash`), the current on-disk hash of the check
/// script (including transitive local Lean imports for `formal_proof` checks), and the
/// declared `CheckSpec` metadata and Lean axiom invariants.
pub fn is_check_receipt_current_for_state(
    thread: &ThreadData,
    spec: &CheckSpec,
    rec: &CheckReceipt,
    st: &DerivedClaimState,
) -> bool {
    if !st.matches_receipt_hash(&rec.claim_hash) {
        return false;
    }
    if !is_check_receipt_valid_for_spec(spec, rec) {
        return false;
    }
    let cur_file = crate::lean::compute_check_file_hash(&thread.ws_root, &thread.dir, spec);
    cur_file.as_deref() == Some(rec.file_hash.as_str())
}

/// Fast check-receipt currency lookup reusing `st.current_check_file_hashes` from `evaluate_workspace`
/// (zero disk I/O), falling back to `is_check_receipt_current_for_state` when unset.
pub fn is_check_receipt_current_cached(
    thread: &ThreadData,
    spec: &CheckSpec,
    rec: &CheckReceipt,
    st: &DerivedClaimState,
) -> bool {
    if !st.matches_receipt_hash(&rec.claim_hash) {
        return false;
    }
    if !is_check_receipt_valid_for_spec(spec, rec) {
        return false;
    }
    if let Some(ref cur_hashes) = st.current_check_file_hashes
        && let Some(h) = cur_hashes.get(&spec.id)
    {
        return h != "MISSING_FILE" && h.as_str() == rec.file_hash.as_str();
    }
    let cur_file = crate::lean::compute_check_file_hash(&thread.ws_root, &thread.dir, spec);
    cur_file.as_deref() == Some(rec.file_hash.as_str())
}

fn collect_excerpt_taints(
    ws: &Workspace,
    sid: &str,
    ex_slug: &str,
    d: &ExcerptDoc,
    seen_ctx: &mut BTreeSet<(String, String)>,
    acc: &mut CardTaintAcc,
) {
    if d.frontmatter.suspect || d.frontmatter.has_erratum() {
        let message = if d.frontmatter.suspect {
            format!("suspect source: {sid}#{ex_slug}")
        } else {
            crate::library::format_erratum_taint_message(sid, ex_slug, &d.frontmatter)
        };
        acc.push_taint(TaintEntry {
            category: TaintCategory::SuspectSource,
            kind: TaintKind::SuspectSource,
            message,
            direct: true,
            origin: None,
            excerpt_ref: Some((sid.to_string(), ex_slug.to_string())),
        });
    }

    match ws.library.effective_excerpt_status(sid, ex_slug) {
        EffectiveExcerptStatus::UnreadableReceipt => {
            acc.diagnostics.push(format!(
                "library excerpt `{sid}#{ex_slug}` has unreadable verification receipt"
            ));
            acc.push_taint(TaintEntry {
                category: TaintCategory::HumanSignoff,
                kind: TaintKind::InvalidExcerptReceipt,
                message: format!("unreadable receipt: {sid}#{ex_slug}"),
                direct: true,
                origin: None,
                excerpt_ref: Some((sid.to_string(), ex_slug.to_string())),
            });
        }
        EffectiveExcerptStatus::ModifiedAfterVerify => {
            acc.diagnostics.push(format!(
                "library excerpt `{sid}#{ex_slug}` modified after verification"
            ));
            acc.push_taint(TaintEntry {
                category: TaintCategory::HumanSignoff,
                kind: TaintKind::ModifiedExcerpt,
                message: format!("modified after verify: {sid}#{ex_slug}"),
                direct: true,
                origin: None,
                excerpt_ref: Some((sid.to_string(), ex_slug.to_string())),
            });
        }
        EffectiveExcerptStatus::MissingReceipt => {
            acc.diagnostics.push(format!(
                "library excerpt `{sid}#{ex_slug}` is marked verified without a receipt in `.evidence/_excerpts/` (re-verify or run `autocrank migrate-hashes` in an interactive terminal)"
            ));
            acc.push_taint(TaintEntry {
                category: TaintCategory::HumanSignoff,
                kind: TaintKind::MissingExcerptReceipt,
                message: format!("missing receipt: {sid}#{ex_slug}"),
                direct: true,
                origin: None,
                excerpt_ref: Some((sid.to_string(), ex_slug.to_string())),
            });
        }
        EffectiveExcerptStatus::Draft | EffectiveExcerptStatus::OcrUnverified => {
            acc.push_taint(TaintEntry {
                category: TaintCategory::HumanSignoff,
                kind: TaintKind::UnverifiedExcerpt,
                message: format!("{} excerpt: {sid}#{ex_slug}", d.frontmatter.status.label()),
                direct: true,
                origin: None,
                excerpt_ref: Some((sid.to_string(), ex_slug.to_string())),
            });
        }
        EffectiveExcerptStatus::Verified | EffectiveExcerptStatus::Missing => {}
    }

    for cid in &d.frontmatter.conventions {
        if !ws.conventions.symbols.contains_key(cid) {
            acc.diagnostics.push(format!(
                "excerpt `{sid}#{ex_slug}` references undefined shared convention `{cid}`"
            ));
            acc.push_taint(TaintEntry {
                category: TaintCategory::Structural,
                kind: TaintKind::BrokenReference,
                message: format!("undefined convention: {cid} (on {sid}#{ex_slug})"),
                direct: true,
                origin: None,
                excerpt_ref: Some((sid.to_string(), ex_slug.to_string())),
            });
        }
    }

    for raw_ctx in &d.frontmatter.context {
        let (csid, cex) = resolve_excerpt_context_ref(sid, raw_ctx);
        if !seen_ctx.insert((csid.to_string(), cex.to_string())) {
            continue;
        }
        if let Some(c_doc) = ws.library.excerpts.get(csid).and_then(|m| m.get(cex)) {
            if let Some(lsrc) = ws.library.index.sources.get(csid)
                && lsrc.provenance.is_caveat_source()
            {
                acc.push_taint(TaintEntry {
                    category: TaintCategory::Caveat,
                    kind: TaintKind::SourceCaveat,
                    message: format!("{} source: {csid}", lsrc.provenance.label()),
                    direct: true,
                    origin: None,
                    excerpt_ref: None,
                });
            }
            collect_excerpt_taints(ws, csid, cex, c_doc, seen_ctx, acc);
        } else {
            acc.diagnostics.push(format!(
                "missing context excerpt `{csid}#{cex}` referenced by `{sid}#{ex_slug}`"
            ));
            acc.push_taint(TaintEntry {
                category: TaintCategory::Structural,
                kind: TaintKind::BrokenReference,
                message: format!("missing excerpt: {csid}#{cex}"),
                direct: true,
                origin: None,
                excerpt_ref: Some((csid.to_string(), cex.to_string())),
            });
        }
    }
}

fn flagged_reason_and_tone(
    taint_entries: &[TaintEntry],
    has_failed_check: bool,
) -> (&'static str, BadgeTone) {
    // Follows `PrimaryIssue` severity ordering: lock broken > failed check > corrupt receipt >
    // open gap > broken ref > suspect source > formal caveats > abstain note > upstream/sign-off.
    if taint_entries
        .iter()
        .any(|t| t.direct && t.kind == TaintKind::StatementLockBroken)
    {
        return ("lock broken", BadgeTone::Error);
    }
    if has_failed_check {
        return ("check failed", BadgeTone::Error);
    }
    if taint_entries
        .iter()
        .any(|t| t.direct && t.kind == TaintKind::CorruptEvidence)
    {
        return ("corrupt receipt", BadgeTone::Error);
    }
    if taint_entries
        .iter()
        .any(|t| t.direct && t.kind == TaintKind::OpenRefereeGap)
    {
        return ("open gap", BadgeTone::Error);
    }
    if taint_entries.iter().any(TaintEntry::is_direct_broken_ref) {
        return ("broken ref", BadgeTone::Error);
    }
    if taint_entries
        .iter()
        .any(|t| t.category == TaintCategory::SuspectSource)
    {
        return ("suspect source", BadgeTone::Error);
    }
    if taint_entries
        .iter()
        .any(|t| t.direct && t.kind == TaintKind::MissingFormalCheck)
    {
        return ("missing formal", BadgeTone::Warning);
    }
    if taint_entries
        .iter()
        .any(|t| t.direct && t.kind == TaintKind::FormalCheckModified)
    {
        return ("formal stale", BadgeTone::Warning);
    }
    if taint_entries
        .iter()
        .any(|t| t.direct && t.kind == TaintKind::AbstainSignoffNoteRequired)
    {
        return ("abstain note", BadgeTone::Warning);
    }
    if taint_entries
        .iter()
        .any(|t| t.category == TaintCategory::Structural)
    {
        return ("upstream", BadgeTone::Warning);
    }
    if taint_entries
        .iter()
        .any(|t| t.category == TaintCategory::HumanSignoff)
    {
        return ("sign-off", BadgeTone::Warning);
    }
    ("source caveat", BadgeTone::Warning)
}

enum CachedSpoolBlob {
    Unhydrated,
    Verified(Box<crate::spool::SpoolReader>),
    IntegrityError(String),
}

struct DeriveContext<'a> {
    ws: &'a Workspace,
    interface_hashes: &'a BTreeMap<CardKey, String>,
    hashes: &'a BTreeMap<CardKey, String>,
    legacy_v1_canon_hashes: &'a BTreeMap<CardKey, String>,
    legacy_dep_hashes: &'a BTreeMap<CardKey, String>,
    legacy_excerpt_hashes: &'a BTreeMap<CardKey, String>,
    cycles: &'a BTreeSet<CardKey>,
    proof_cache: &'a BTreeMap<(String, String), CachedProofResolution>,
    lean_cache: RefCell<crate::lean::LeanEvalCache>,
    spool_cache: RefCell<BTreeMap<String, CachedSpoolBlob>>,
}

fn verify_hydrated_spool_pin(
    ctx: &DeriveContext<'_>,
    mount: &str,
    mount_cfg: &SpoolMount,
    item_id: &str,
    pin: &SpoolPinEntry,
) -> Option<String> {
    let mut cache = ctx.spool_cache.borrow_mut();
    let entry = cache.entry(mount.to_string()).or_insert_with(|| {
        let Some(blob) = crate::spool::find_hydrated_spool_blob(&mount_cfg.file_sha256) else {
            return CachedSpoolBlob::Unhydrated;
        };
        match crate::spool::hash_file_sha256_cached(&blob) {
            Ok(actual) if actual == mount_cfg.file_sha256 => {}
            Ok(actual) => {
                return CachedSpoolBlob::IntegrityError(format!(
                    "hydrated spool `{mount}` sha256 mismatch (expected {}, got {actual})",
                    mount_cfg.file_sha256
                ));
            }
            Err(e) => {
                return CachedSpoolBlob::IntegrityError(format!(
                    "could not hash hydrated spool `{mount}`: {e}"
                ));
            }
        }
        match crate::spool::SpoolReader::open(&blob) {
            Ok(r) => {
                let mf = r.manifest();
                if mf.name != mount_cfg.pack_name || mf.kind != mount_cfg.kind {
                    CachedSpoolBlob::IntegrityError(format!(
                        "hydrated spool `{mount}` manifest ({}/{}) disagrees with `spools.toml` ({}/{})",
                        mf.name, mf.kind, mount_cfg.pack_name, mount_cfg.kind
                    ))
                } else {
                    CachedSpoolBlob::Verified(Box::new(r))
                }
            }
            Err(e) => {
                CachedSpoolBlob::IntegrityError(format!("could not open spool `{mount}`: {e}"))
            }
        }
    });
    match entry {
        CachedSpoolBlob::Unhydrated => None,
        CachedSpoolBlob::IntegrityError(msg) => Some(msg.clone()),
        CachedSpoolBlob::Verified(reader) => match reader.get_item(item_id) {
            Ok(Some(item)) => {
                if item.interface_hash != pin.interface_hash
                    || item.kind != pin.kind
                    || item.state != pin.state
                    || item.taints != pin.taints
                    || item.waived_gap != pin.waived_gap
                {
                    Some(format!(
                        "spool pin `@{mount}/{item_id}` disagrees with hydrated `.spool` (interface_hash/kind/state/taints/waived_gap mismatch)"
                    ))
                } else {
                    None
                }
            }
            Ok(None) => Some(format!(
                "spool pin `@{mount}/{item_id}` is missing from hydrated `.spool` blob"
            )),
            Err(e) => Some(format!(
                "could not read `@{mount}/{item_id}` from spool: {e}"
            )),
        },
    }
}

fn validate_spool_ref_taints(
    ctx: &DeriveContext<'_>,
    mount: &str,
    item_id: &str,
    in_deps: bool,
    acc: &mut CardTaintAcc,
) {
    let ws = ctx.ws;
    let ref_disp = format!("@{mount}/{item_id}");
    if ws.spools.corrupt_pins.contains(mount) {
        acc.diagnostics.push(format!(
            "corrupt spool pin file `.evidence/_spools/{mount}.json`"
        ));
        acc.push_taint(TaintEntry {
            category: TaintCategory::Structural,
            kind: TaintKind::CorruptEvidence,
            message: format!("corrupt spool pins: @{mount}"),
            direct: true,
            origin: None,
            excerpt_ref: None,
        });
        return;
    }
    let Some(mount_cfg) = ws.spools.get_mount(mount) else {
        push_direct_structural_ref_error(acc, format!("unmounted spool reference `{ref_disp}`"));
        return;
    };
    let Some(pins_file) = ws.spools.pins.get(mount) else {
        push_direct_structural_ref_error(
            acc,
            format!("unpinned spool item `{ref_disp}` (missing `.evidence/_spools/{mount}.json`)"),
        );
        return;
    };
    if pins_file.spool_file_sha256 != mount_cfg.file_sha256 {
        push_direct_structural_ref_error(
            acc,
            format!("spool `{mount}` pin SHA-256 disagrees with `spools.toml`"),
        );
        return;
    }
    let Some(pin) = pins_file.pins.get(item_id) else {
        push_direct_structural_ref_error(acc, format!("unpinned spool item `{ref_disp}`"));
        return;
    };
    if in_deps
        && (mount_cfg.kind.eq_ignore_ascii_case("corpus")
            || !crate::spool::SpoolItem::is_known_dep_kind(&pin.kind))
    {
        push_direct_structural_ref_error(
            acc,
            format!(
                "`{ref_disp}` is a `{}` spool item and must be cited in `sources`, not `deps`",
                pin.kind
            ),
        );
        return;
    }
    if let Some(blob_err) = verify_hydrated_spool_pin(ctx, mount, mount_cfg, item_id, pin) {
        push_direct_structural_ref_error(acc, blob_err);
        return;
    }
    if let Some(susp) = pins_file.suspect.get(item_id) {
        acc.push_taint(TaintEntry {
            category: TaintCategory::SuspectSource,
            kind: TaintKind::SuspectSource,
            message: format!("suspect spool item {ref_disp}: {}", susp.reason),
            direct: true,
            origin: Some(ref_disp.clone()),
            excerpt_ref: None,
        });
    }
    if mount_cfg.trust == SpoolTrust::Adopted {
        acc.push_taint(TaintEntry {
            category: TaintCategory::Caveat,
            kind: TaintKind::SourceCaveat,
            message: format!("adopted spool: {ref_disp}"),
            direct: true,
            origin: Some(ref_disp.clone()),
            excerpt_ref: None,
        });
    }
    if !mount_cfg.scan_flags.is_empty() {
        acc.push_taint(TaintEntry {
            category: TaintCategory::Caveat,
            kind: TaintKind::SourceCaveat,
            message: format!("flagged spool: @{mount}"),
            direct: true,
            origin: Some(ref_disp.clone()),
            excerpt_ref: None,
        });
    }
    if pin.waived_gap {
        acc.push_taint(TaintEntry {
            category: TaintCategory::Caveat,
            kind: TaintKind::SourceCaveat,
            message: format!("upstream waived gap: {ref_disp}"),
            direct: false,
            origin: Some(ref_disp.clone()),
            excerpt_ref: None,
        });
    }
    if !matches!(
        pin.state.as_str(),
        "formal" | "verified" | "pass" | "ok" | "corpus"
    ) {
        let (category, message) = if pin.state == "unverified" {
            (
                TaintCategory::Caveat,
                format!("unverified spool item: {ref_disp}"),
            )
        } else {
            (
                TaintCategory::Structural,
                format!("invalid spool item state `{}` on {ref_disp}", pin.state),
            )
        };
        acc.push_taint(TaintEntry {
            category,
            kind: TaintKind::UpstreamStatus,
            message,
            direct: false,
            origin: Some(ref_disp.clone()),
            excerpt_ref: None,
        });
    }
    for ut in &pin.taints {
        let cat = match ut.category.to_ascii_lowercase().as_str() {
            "structural" => TaintCategory::Structural,
            "suspect_source" | "suspectsource" => TaintCategory::SuspectSource,
            "human_signoff" | "humansignoff" => TaintCategory::HumanSignoff,
            _ => TaintCategory::Caveat,
        };
        acc.push_taint(TaintEntry {
            category: cat,
            kind: TaintKind::UpstreamStatus,
            message: format!("upstream {ref_disp}: {}", ut.message),
            direct: false,
            origin: Some(ref_disp.clone()),
            excerpt_ref: None,
        });
    }
}

struct CardEvidenceSummary {
    has_failed_falsify: bool,
    has_passed_falsification: bool,
    has_passed_formal: bool,
    has_passed_sanity: bool,
    has_any_passed_check: bool,
    has_failed_check: bool,
    has_check_error: bool,
    referee_current: bool,
    referee_stale: bool,
    referee_verdict: Option<RefereeVerdict>,
    human_current: bool,
    human_stale: bool,
    referee_gap_waived: bool,
    check_modified_since_referee: bool,
    current_check_file_hashes: BTreeMap<String, String>,
}

fn push_direct_structural_ref_error(acc: &mut CardTaintAcc, msg: String) {
    acc.diagnostics.push(msg.clone());
    acc.push_taint(TaintEntry {
        category: TaintCategory::Structural,
        kind: TaintKind::BrokenReference,
        message: msg,
        direct: true,
        origin: None,
        excerpt_ref: None,
    });
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum LockBreakKind {
    None,
    StatementChanged,
    InterfaceChanged,
    LeanSignatureChanged,
}

/// Phase 1 of `derive_card`: validate locks, corrupt evidence, proof_file, conventions,
/// cited sources/excerpts, audited_excerpt, check paths, and lean_file.
fn validate_card_references(
    ctx: &DeriveContext<'_>,
    key: &CardKey,
    thread: &ThreadData,
    claim: &ClaimDoc,
    lock_break: LockBreakKind,
    acc: &mut CardTaintAcc,
) {
    let ws = ctx.ws;
    match lock_break {
        LockBreakKind::None => {}
        LockBreakKind::StatementChanged => {
            acc.diagnostics.push(format!(
                "statement lock broken: statement changed while locked (revert edit or run `autocrank lock-statement --unlock {} {}`)",
                key.thread, key.card
            ));
            acc.push_taint(TaintEntry {
                category: TaintCategory::Structural,
                kind: TaintKind::StatementLockBroken,
                message: "statement lock broken".into(),
                direct: true,
                origin: None,
                excerpt_ref: None,
            });
        }
        LockBreakKind::InterfaceChanged => {
            acc.diagnostics.push(format!(
                "statement lock broken: linked convention or upstream definition changed while locked (revert edit or run `autocrank lock-statement --unlock {} {}`)",
                key.thread, key.card
            ));
            acc.push_taint(TaintEntry {
                category: TaintCategory::Structural,
                kind: TaintKind::StatementLockBroken,
                message: "statement lock broken".into(),
                direct: true,
                origin: None,
                excerpt_ref: None,
            });
        }
        LockBreakKind::LeanSignatureChanged => {
            acc.diagnostics.push(format!(
                "statement lock broken: pinned Lean theorem signature changed while locked (revert Lean declaration or run `autocrank lock-statement --unlock {} {}`)",
                key.thread, key.card
            ));
            acc.push_taint(TaintEntry {
                category: TaintCategory::Structural,
                kind: TaintKind::StatementLockBroken,
                message: "statement lock broken (Lean signature changed)".into(),
                direct: true,
                origin: None,
                excerpt_ref: None,
            });
        }
    }

    if let Some(ev_err) = thread.invalid_evidence.get(&key.card) {
        acc.diagnostics.push(format!(
            "corrupt evidence receipt `.evidence/{}/{}.json`: {ev_err}",
            key.thread, key.card
        ));
        acc.push_taint(TaintEntry {
            category: TaintCategory::Structural,
            kind: TaintKind::CorruptEvidence,
            message: format!("corrupt evidence receipt: {ev_err}"),
            direct: true,
            origin: None,
            excerpt_ref: None,
        });
    }

    if let Some(ref pf) = claim.frontmatter.proof_file {
        let proof_err = match ctx.proof_cache.get(&(key.thread.clone(), pf.clone())) {
            Some(cached) => cached.error_message.clone(),
            None => crate::proof_file::resolve_proof_file(&thread.dir, pf)
                .err()
                .map(|e| e.to_string()),
        };
        if let Some(msg) = proof_err {
            acc.diagnostics.push(msg.clone());
            acc.push_taint(TaintEntry {
                category: TaintCategory::Structural,
                kind: TaintKind::BrokenProofFile,
                message: msg,
                direct: true,
                origin: None,
                excerpt_ref: None,
            });
        }
    }
    for cid in &claim.frontmatter.conventions {
        if ws.resolve_convention(&key.thread, cid).is_none() {
            acc.diagnostics
                .push(format!("undefined convention `{cid}`"));
            acc.push_taint(TaintEntry {
                category: TaintCategory::Structural,
                kind: TaintKind::BrokenReference,
                message: format!("undefined convention: {cid}"),
                direct: true,
                origin: None,
                excerpt_ref: None,
            });
        }
    }
    for raw_ref in &claim.frontmatter.sources {
        if let Some((mount, item_id)) = crate::identifiers::parse_spool_ref(raw_ref) {
            validate_spool_ref_taints(ctx, mount, item_id, false, acc);
            continue;
        }
        let (sid, ex_opt) = parse_source_ref(raw_ref);
        let excerpt_doc =
            ex_opt.and_then(|ex| ws.library.excerpts.get(sid).and_then(|m| m.get(ex)));
        let excerpt_pinned_existing = excerpt_doc.is_some();

        if let Some(ex_slug) = ex_opt {
            match excerpt_doc {
                None => {
                    acc.diagnostics
                        .push(format!("missing library excerpt `{sid}#{ex_slug}`"));
                    acc.push_taint(TaintEntry {
                        category: TaintCategory::Structural,
                        kind: TaintKind::BrokenReference,
                        message: format!("missing excerpt: {sid}#{ex_slug}"),
                        direct: true,
                        origin: None,
                        excerpt_ref: Some((sid.to_string(), ex_slug.to_string())),
                    });
                }
                Some(d) => {
                    let mut seen_ctx = BTreeSet::new();
                    if let Some(ref ae) = claim.frontmatter.audited_excerpt {
                        let (ae_sid, ae_ex) = parse_source_ref(ae);
                        if let Some(ae_slug) = ae_ex {
                            seen_ctx.insert((ae_sid.to_string(), ae_slug.to_string()));
                        }
                    }
                    seen_ctx.insert((sid.to_string(), ex_slug.to_string()));
                    collect_excerpt_taints(ws, sid, ex_slug, d, &mut seen_ctx, acc);
                }
            }
        }

        let source_taint_cat = |prov: SourceProvenance| -> (TaintCategory, TaintKind) {
            if prov.clears_with_verified_excerpt() {
                (TaintCategory::HumanSignoff, TaintKind::SourceSignoff)
            } else {
                (TaintCategory::Caveat, TaintKind::SourceCaveat)
            }
        };

        match ws.resolve_source(&thread.slug, sid) {
            Some(crate::workspace::ResolvedSource::ThreadLocal(src)) => {
                if src.provenance.is_tainted()
                    && !(src.provenance.clears_with_verified_excerpt() && excerpt_pinned_existing)
                {
                    let (cat, tk) = source_taint_cat(src.provenance);
                    acc.push_taint(TaintEntry {
                        category: cat,
                        kind: tk,
                        message: format!("{} source: {sid}", src.provenance.label()),
                        direct: true,
                        origin: None,
                        excerpt_ref: None,
                    });
                }
                if let Some(ref sp) = src.path {
                    match safe_join(&thread.dir, sp) {
                        Ok(p) if p.is_file() => {}
                        Ok(_) => push_direct_structural_ref_error(
                            acc,
                            format!("source `{sid}` missing file `{sp}`"),
                        ),
                        Err(e) => push_direct_structural_ref_error(
                            acc,
                            format!("source `{sid}` invalid path: {e}"),
                        ),
                    }
                }
            }
            Some(crate::workspace::ResolvedSource::Library(lsrc)) => {
                // When an existing excerpt from a ScannedPdf or ExternalRef source is pinned, the
                // excerpt's own HumanSignoff state (draft/ocr_unverified/modified vs verified)
                // represents that single sign-off item (no double-count!). Preprints/recalled/abstract-only remain caveats.
                if lsrc.provenance.is_tainted()
                    && !(lsrc.provenance.clears_with_verified_excerpt() && excerpt_pinned_existing)
                {
                    let (cat, tk) = source_taint_cat(lsrc.provenance);
                    acc.push_taint(TaintEntry {
                        category: cat,
                        kind: tk,
                        message: format!("{} source: {sid}", lsrc.provenance.label()),
                        direct: true,
                        origin: None,
                        excerpt_ref: None,
                    });
                }
            }
            None => {
                acc.diagnostics.push(format!("undefined source `{sid}`"));
                acc.push_taint(TaintEntry {
                    category: TaintCategory::Structural,
                    kind: TaintKind::BrokenReference,
                    message: format!("missing source: {sid}"),
                    direct: true,
                    origin: None,
                    excerpt_ref: None,
                });
            }
        }
    }
    if let Some(ref raw_ae) = claim.frontmatter.audited_excerpt {
        let (ae_sid, ae_ex_opt) = parse_source_ref(raw_ae);
        let resolved = ae_ex_opt.is_some_and(|ex_slug| {
            ws.library
                .excerpts
                .get(ae_sid)
                .and_then(|m| m.get(ex_slug))
                .is_some()
        });
        if !resolved {
            push_direct_structural_ref_error(acc, format!("unresolved audited_excerpt `{raw_ae}`"));
        }
    }
    for ch in &claim.frontmatter.checks {
        match safe_join(&thread.dir, &ch.path) {
            Ok(p) if p.is_file() => {}
            Ok(_) => push_direct_structural_ref_error(
                acc,
                format!("check `{}` missing file `{}`", ch.id, ch.path),
            ),
            Err(e) => push_direct_structural_ref_error(
                acc,
                format!("check `{}` invalid path: {e}", ch.id),
            ),
        }
        if ch.kind == CheckKind::FormalProof && ch.target.is_none() {
            push_direct_structural_ref_error(
                acc,
                format!(
                    "formal_proof check `{}` requires `target` theorem name",
                    ch.id
                ),
            );
        }
    }
    if let Some(ref lf) = claim.frontmatter.lean_file {
        match safe_join(&thread.dir, lf) {
            Ok(p) if p.is_file() => {}
            Ok(_) => push_direct_structural_ref_error(acc, format!("lean_file `{lf}` not found")),
            Err(e) => {
                push_direct_structural_ref_error(acc, format!("lean_file invalid path `{lf}`: {e}"))
            }
        }
    }
}

/// Format a card's taint list concisely, capping inline display at `max_shown` entries with a
/// `(+N more)` overflow suffix so CLI status, digest, and audit outputs stay bounded on large DAGs.
pub fn format_flags_compact(taints: &[String], max_shown: usize) -> String {
    if taints.len() <= max_shown {
        return taints.join("; ");
    }
    let head = taints[..max_shown].join("; ");
    format!("{head} (+{} more)", taints.len() - max_shown)
}

#[derive(Default)]
struct InheritedTaintCap {
    pending_count: usize,
    structural_status_count: usize,
    caveat_status_count: usize,
    suspect_status_count: usize,
    human_signoff_count: usize,
    further_pending_origin: Option<String>,
    further_structural_status_origin: Option<String>,
    further_caveat_status_origin: Option<String>,
    further_suspect_status_origin: Option<String>,
    further_human_signoff_origin: Option<String>,
}

impl InheritedTaintCap {
    const MAX_PENDING: usize = 5;
    const MAX_STATUS: usize = 6;
    const MAX_SIGN_OFF: usize = 6;

    const MSG_PENDING: &'static str = "upstream (further ancestors pending)";
    const MSG_STRUCTURAL: &'static str = "upstream (further ancestors blocked)";
    const MSG_CAVEAT: &'static str = "upstream (further spool caveats)";
    const MSG_SUSPECT: &'static str = "upstream (further suspect sources)";
    const MSG_UNVERIFIED: &'static str = "upstream (further unverified excerpts)";

    /// Returns `true` if `ut` should be forwarded verbatim, or `false` if absorbed into a
    /// same-category summary marker (preserving category semantics across inheritance capping).
    fn accept(&mut self, ut: &TaintEntry, dep_is_pending: bool, dk: &CardKey) -> bool {
        if ut.kind == TaintKind::UpstreamPending {
            if dep_is_pending
                || ut.message == Self::MSG_PENDING
                || self.pending_count >= Self::MAX_PENDING
            {
                if self.further_pending_origin.is_none() {
                    self.further_pending_origin = Some(dk.to_string());
                }
                return false;
            }
            self.pending_count += 1;
            return true;
        }
        if ut.kind == TaintKind::UnverifiedExcerpt {
            if ut.message == Self::MSG_UNVERIFIED || self.human_signoff_count >= Self::MAX_SIGN_OFF
            {
                if self.further_human_signoff_origin.is_none() {
                    self.further_human_signoff_origin = Some(dk.to_string());
                }
                return false;
            }
            self.human_signoff_count += 1;
            return true;
        }
        if ut.kind == TaintKind::UpstreamStatus {
            return match ut.category {
                TaintCategory::Structural => {
                    if ut.message == Self::MSG_STRUCTURAL
                        || self.structural_status_count >= Self::MAX_STATUS
                    {
                        if self.further_structural_status_origin.is_none() {
                            self.further_structural_status_origin = Some(dk.to_string());
                        }
                        false
                    } else {
                        self.structural_status_count += 1;
                        true
                    }
                }
                TaintCategory::Caveat => {
                    if ut.message == Self::MSG_CAVEAT
                        || self.caveat_status_count >= Self::MAX_STATUS
                    {
                        if self.further_caveat_status_origin.is_none() {
                            self.further_caveat_status_origin = Some(dk.to_string());
                        }
                        false
                    } else {
                        self.caveat_status_count += 1;
                        true
                    }
                }
                TaintCategory::SuspectSource => {
                    if ut.message == Self::MSG_SUSPECT
                        || self.suspect_status_count >= Self::MAX_STATUS
                    {
                        if self.further_suspect_status_origin.is_none() {
                            self.further_suspect_status_origin = Some(dk.to_string());
                        }
                        false
                    } else {
                        self.suspect_status_count += 1;
                        true
                    }
                }
                TaintCategory::HumanSignoff => {
                    if ut.message == Self::MSG_UNVERIFIED
                        || self.human_signoff_count >= Self::MAX_SIGN_OFF
                    {
                        if self.further_human_signoff_origin.is_none() {
                            self.further_human_signoff_origin = Some(dk.to_string());
                        }
                        false
                    } else {
                        self.human_signoff_count += 1;
                        true
                    }
                }
            };
        }
        true
    }

    fn flush(self, acc: &mut CardTaintAcc) {
        for (origin, category, kind, message) in [
            (
                self.further_suspect_status_origin,
                TaintCategory::SuspectSource,
                TaintKind::UpstreamStatus,
                Self::MSG_SUSPECT,
            ),
            (
                self.further_structural_status_origin,
                TaintCategory::Structural,
                TaintKind::UpstreamStatus,
                Self::MSG_STRUCTURAL,
            ),
            (
                self.further_pending_origin,
                TaintCategory::Structural,
                TaintKind::UpstreamPending,
                Self::MSG_PENDING,
            ),
            (
                self.further_human_signoff_origin,
                TaintCategory::HumanSignoff,
                TaintKind::UnverifiedExcerpt,
                Self::MSG_UNVERIFIED,
            ),
            (
                self.further_caveat_status_origin,
                TaintCategory::Caveat,
                TaintKind::UpstreamStatus,
                Self::MSG_CAVEAT,
            ),
        ] {
            if let Some(orig) = origin {
                acc.push_taint(TaintEntry {
                    category,
                    kind,
                    message: message.to_string(),
                    direct: false,
                    origin: Some(orig),
                    excerpt_ref: None,
                });
            }
        }
    }
}

/// Read already-derived upstream dependencies and propagate typed taints for `derive_card`.
fn propagate_upstream_taints(
    ctx: &DeriveContext<'_>,
    key: &CardKey,
    claim: &ClaimDoc,
    states: &BTreeMap<CardKey, DerivedClaimState>,
    acc: &mut CardTaintAcc,
) {
    let kind = claim.frontmatter.kind;
    let mut cap = InheritedTaintCap::default();

    for raw_dep in &claim.frontmatter.deps {
        if let Some((mount, item_id)) = crate::identifiers::parse_spool_ref(raw_dep) {
            validate_spool_ref_taints(ctx, mount, item_id, true, acc);
            continue;
        }
        let (dep_t, dep_c) = parse_card_ref(&key.thread, raw_dep);
        let dk = CardKey::new(dep_t, dep_c);
        let dep_disp = dk.display_for(&key.thread);
        let exists = ctx
            .ws
            .threads
            .get(dep_t)
            .is_some_and(|td| td.claims.contains_key(dep_c));
        if !exists {
            acc.diagnostics
                .push(format!("missing upstream card `{dep_disp}`"));
            acc.push_taint(TaintEntry {
                category: TaintCategory::Structural,
                kind: TaintKind::BrokenReference,
                message: format!("missing upstream: {dep_disp}"),
                direct: true,
                origin: None,
                excerpt_ref: None,
            });
            continue;
        }
        if kind == CardKind::DeadEnd {
            continue;
        }
        let Some(up) = states.get(&dk) else {
            continue;
        };
        let up_clean_role = matches!(
            up.state,
            EpistemicState::RefereedPass
                | EpistemicState::FormalProved
                | EpistemicState::HumanVerified
                | EpistemicState::Definition
                | EpistemicState::Example
        );
        if up.state == EpistemicState::DeadEnd {
            acc.diagnostics
                .push(format!("depends on DEAD card `{dep_disp}`"));
            acc.push_taint(TaintEntry {
                category: TaintCategory::Structural,
                kind: TaintKind::DeadDep,
                message: format!("depends on DEAD card: {dep_disp}"),
                direct: true,
                origin: Some(dk.to_string()),
                excerpt_ref: None,
            });
            continue;
        }
        let dep_is_pending = !up_clean_role
            && !up.has_failed_check
            && matches!(
                up.state,
                EpistemicState::Untested | EpistemicState::NeedsReferee | EpistemicState::Stale
            );
        if claim.frontmatter.lifecycle == Lifecycle::Active
            && let Some(dep_doc) = ctx.ws.card(dep_t, dep_c)
            && dep_doc.frontmatter.lifecycle != Lifecycle::Active
        {
            acc.push_taint(TaintEntry {
                category: TaintCategory::Structural,
                kind: TaintKind::UpstreamStatus,
                message: format!("upstream {dep_disp} ({})", dep_doc.frontmatter.lifecycle),
                direct: false,
                origin: Some(dk.to_string()),
                excerpt_ref: None,
            });
        } else if !up_clean_role {
            let kind = if dep_is_pending {
                TaintKind::UpstreamPending
            } else {
                TaintKind::UpstreamStatus
            };
            acc.push_taint(TaintEntry {
                category: TaintCategory::Structural,
                kind,
                message: format!("upstream {dep_disp} ({})", up.label.to_lowercase()),
                direct: false,
                origin: Some(dk.to_string()),
                excerpt_ref: None,
            });
        } else if up.has_failed_check {
            acc.push_taint(TaintEntry {
                category: TaintCategory::Structural,
                kind: TaintKind::UpstreamStatus,
                message: format!("upstream {dep_disp} (check failed)"),
                direct: false,
                origin: Some(dk.to_string()),
                excerpt_ref: None,
            });
        }
        for ut in &up.taint_entries {
            if !cap.accept(ut, dep_is_pending, &dk) {
                continue;
            }
            let msg_cow: std::borrow::Cow<'_, str> = if dep_t != key.thread
                && matches!(
                    ut.kind,
                    TaintKind::UpstreamStatus | TaintKind::UpstreamPending
                )
                && ut.message.starts_with("upstream ")
                && ut
                    .origin
                    .as_deref()
                    .is_none_or(|orig| !orig.starts_with('@'))
            {
                let tail = ut.message.find(" (").map_or("", |i| &ut.message[i..]);
                let disp = ut.origin.as_deref().map_or_else(
                    || dk.display_for(&key.thread),
                    |orig| {
                        let (ot, oc) = parse_card_ref(dep_t, orig);
                        CardKey::new(ot, oc).display_for(&key.thread)
                    },
                );
                std::borrow::Cow::Owned(format!("upstream {disp}{tail}"))
            } else {
                std::borrow::Cow::Borrowed(ut.message.as_str())
            };
            if acc.merge_inherited_if_present(ut.category, &msg_cow, &ut.excerpt_ref) {
                continue;
            }
            acc.push_taint(TaintEntry {
                category: ut.category,
                kind: ut.kind,
                message: msg_cow.into_owned(),
                direct: false,
                origin: ut.origin.clone().or_else(|| Some(dk.to_string())),
                excerpt_ref: ut.excerpt_ref.clone(),
            });
        }
    }
    cap.flush(acc);
}

/// Phase 3 of `derive_card`: evaluate bound checks, referee receipt, human sign-off, and
/// evidence-level structural taints (duplicate check IDs, formal thread requirements, waivers).
fn evaluate_card_evidence(
    thread: &ThreadData,
    claim: &ClaimDoc,
    ev: Option<&EvidenceFile>,
    merkle_hash: &str,
    legacy_merkle_hashes: &[&str],
    lean_cache: &mut crate::lean::LeanEvalCache,
    acc: &mut CardTaintAcc,
) -> CardEvidenceSummary {
    let kind = claim.frontmatter.kind;
    let matches_receipt = |rec_hash: &str| -> bool {
        rec_hash == merkle_hash || legacy_merkle_hashes.contains(&rec_hash)
    };

    let mut has_failed_falsify = false;
    let mut has_passed_falsification = false;
    let mut has_passed_formal = false;
    let mut has_passed_sanity = false;
    let mut has_any_passed_check = false;
    let mut has_failed_check = false;
    let mut has_check_error = false;

    let cur_check_hashes = current_check_file_hashes_cached(thread, claim, lean_cache);
    let mut seen_check_ids: BTreeSet<&str> = BTreeSet::new();
    let mut duplicate_check_ids: BTreeSet<&str> = BTreeSet::new();
    for ch in &claim.frontmatter.checks {
        if !seen_check_ids.insert(ch.id.as_str()) {
            duplicate_check_ids.insert(ch.id.as_str());
        }
    }
    for dup_id in &duplicate_check_ids {
        acc.diagnostics
            .push(format!("duplicate check id `{dup_id}`"));
        acc.push_taint(TaintEntry {
            category: TaintCategory::Structural,
            kind: TaintKind::DuplicateCheckId,
            message: format!("duplicate check id `{dup_id}`"),
            direct: true,
            origin: None,
            excerpt_ref: None,
        });
    }
    if let Some(ev) = ev {
        for ch in &claim.frontmatter.checks {
            if duplicate_check_ids.contains(ch.id.as_str()) {
                continue;
            }
            if let Some(rec) = ev.checks.get(&ch.id)
                && matches_receipt(&rec.claim_hash)
                && is_check_receipt_valid_for_spec(ch, rec)
                && cur_check_hashes
                    .get(&ch.id)
                    .filter(|h| h.as_str() != "MISSING_FILE")
                    .map(String::as_str)
                    == Some(rec.file_hash.as_str())
            {
                if !rec.passed {
                    let is_cx = is_dead_end_cx_witness_receipt(kind, rec);
                    if !is_cx {
                        has_failed_check = true;
                    }
                    if rec.is_runner_error() {
                        has_check_error = true;
                    }
                    if ch.kind == CheckKind::Falsification
                        && rec.effective_failure_kind() == Some(CheckFailureKind::Counterexample)
                    {
                        has_failed_falsify = true;
                    }
                } else {
                    has_any_passed_check = true;
                    match ch.kind {
                        CheckKind::Falsification => has_passed_falsification = true,
                        CheckKind::FormalProof => has_passed_formal = true,
                        CheckKind::Sanity => has_passed_sanity = true, // explicitly non-proving for Claim cards!
                    }
                }
            }
        }
    }

    let referee = ev.and_then(|e| e.referee.as_ref());
    let referee_current = referee.is_some_and(|r| matches_receipt(&r.claim_hash));
    let referee_stale = referee.is_some_and(|r| !matches_receipt(&r.claim_hash));
    let referee_verdict = referee.and_then(|r| {
        if r.is_precheck() && r.verdict == RefereeVerdict::Pass {
            None
        } else {
            Some(r.verdict)
        }
    });

    let check_modified_since_referee = referee_current
        && ev.is_some_and(|e| {
            let current_passes: Vec<&RefereeRecord> = e
                .all_referee_passes()
                .into_iter()
                .filter(|p| !p.is_precheck() && matches_receipt(&p.claim_hash))
                .collect();
            // If any current non-precheck PASS explicitly audited the exact current check hashes,
            // do not let a stale sibling pass spuriously poison it.
            if !cur_check_hashes.is_empty()
                && current_passes.iter().any(|p| {
                    p.verdict == RefereeVerdict::Pass && p.check_file_hashes == cur_check_hashes
                })
            {
                return false;
            }
            referee.is_some_and(|rr| {
                if rr.check_file_hashes.is_empty() {
                    let has_known_mismatch = current_passes.iter().any(|p| {
                        !p.check_file_hashes.is_empty() && p.check_file_hashes != cur_check_hashes
                    });
                    has_known_mismatch
                        || (has_passed_formal
                            && claim
                                .frontmatter
                                .checks
                                .iter()
                                .any(|c| c.kind == CheckKind::FormalProof))
                } else {
                    cur_check_hashes != rr.check_file_hashes
                }
            })
        });

    let human = ev.and_then(|e| e.human_signoff.as_ref());
    let human_current = human.is_some_and(|h| matches_receipt(&h.claim_hash));
    let human_stale = human.is_some_and(|h| !matches_receipt(&h.claim_hash));

    let is_formal_thread = thread.config.mode == VerificationMode::Formal;
    if kind == CardKind::Claim
        && is_formal_thread
        && claim.frontmatter.lifecycle == Lifecycle::Active
        && !has_passed_formal
        && (human_current || (referee_current && referee_verdict == Some(RefereeVerdict::Pass)))
    {
        acc.push_taint(TaintEntry {
            category: TaintCategory::Structural,
            kind: TaintKind::MissingFormalCheck,
            message: "formal thread missing passing formal_proof check".into(),
            direct: true,
            origin: None,
            excerpt_ref: None,
        });
    }
    if kind == CardKind::Claim && check_modified_since_referee {
        if has_passed_formal {
            acc.push_taint(TaintEntry {
                category: TaintCategory::Structural,
                kind: TaintKind::FormalCheckModified,
                message: "formal check added or modified since last referee pass".into(),
                direct: true,
                origin: None,
                excerpt_ref: None,
            });
        } else {
            acc.push_taint(TaintEntry {
                category: TaintCategory::Structural,
                kind: TaintKind::CheckModifiedSinceReferee,
                message: "bound check modified since last referee pass".into(),
                direct: true,
                origin: None,
                excerpt_ref: None,
            });
        }
    }
    let current_gap_passes: Vec<&RefereeRecord> = ev
        .map(|e| {
            e.all_referee_passes()
                .into_iter()
                .filter(|p| p.verdict == RefereeVerdict::Gap && matches_receipt(&p.claim_hash))
                .collect()
        })
        .unwrap_or_default();
    let has_current_gap = !current_gap_passes.is_empty();
    let referee_gap_waived = kind == CardKind::Claim
        && human_current
        && referee_current
        && referee_verdict == Some(RefereeVerdict::Gap)
        && has_current_gap
        && human.is_some_and(|h| {
            !h.note.trim().is_empty()
                && current_gap_passes
                    .iter()
                    .all(|g| h.waives_gap_hash(&g.finding_hash()))
        });
    if kind == CardKind::Claim
        && human_current
        && referee_current
        && referee_verdict == Some(RefereeVerdict::Gap)
        && !referee_gap_waived
    {
        acc.push_taint(TaintEntry {
            category: TaintCategory::Structural,
            kind: TaintKind::OpenRefereeGap,
            message: "open referee gap on current hash".into(),
            direct: true,
            origin: None,
            excerpt_ref: None,
        });
    }
    if kind == CardKind::Claim
        && human_current
        && referee_current
        && referee_verdict == Some(RefereeVerdict::Abstain)
        && human.is_some_and(|h| h.note.trim().is_empty())
    {
        acc.push_taint(TaintEntry {
            category: TaintCategory::Structural,
            kind: TaintKind::AbstainSignoffNoteRequired,
            message: "referee abstained (sign-off note required)".into(),
            direct: true,
            origin: None,
            excerpt_ref: None,
        });
    }

    CardEvidenceSummary {
        has_failed_falsify,
        has_passed_falsification,
        has_passed_formal,
        has_passed_sanity,
        has_any_passed_check,
        has_failed_check,
        has_check_error,
        referee_current,
        referee_stale,
        referee_verdict,
        human_current,
        human_stale,
        referee_gap_waived,
        check_modified_since_referee,
        current_check_file_hashes: cur_check_hashes,
    }
}

fn failed_check_label(prefix: &str, has_check_error: bool) -> (String, BadgeTone, bool) {
    let suffix = if has_check_error {
        "check error"
    } else {
        "check failed"
    };
    let lbl = if prefix.is_empty() {
        if has_check_error {
            "Check error".to_string()
        } else {
            "Check failed".to_string()
        }
    } else {
        format!("{prefix} ({suffix})")
    };
    (lbl, BadgeTone::Error, false)
}

/// Phase 4 of `derive_card`: classify `(EpistemicState, label, tone, is_clean_green)`.
fn classify_epistemic_state(
    kind: CardKind,
    ev: &CardEvidenceSummary,
    acc: &CardTaintAcc,
    statement_lock_broken: bool,
    has_corrupt_evidence: bool,
) -> (EpistemicState, String, BadgeTone, bool) {
    let state = match kind {
        CardKind::Definition => {
            if ev.has_failed_falsify {
                EpistemicState::Falsified
            } else {
                EpistemicState::Definition
            }
        }
        CardKind::Example => {
            if ev.has_failed_check {
                EpistemicState::Falsified
            } else {
                EpistemicState::Example
            }
        }
        CardKind::DeadEnd => EpistemicState::DeadEnd,
        CardKind::Claim => {
            if ev.has_failed_falsify
                || (ev.referee_current && ev.referee_verdict == Some(RefereeVerdict::Fail))
            {
                EpistemicState::Falsified
            } else if ev.human_current {
                EpistemicState::HumanVerified
            } else if ev.has_passed_formal
                && ev.referee_current
                && ev.referee_verdict == Some(RefereeVerdict::Pass)
            {
                EpistemicState::FormalProved
            } else if ev.referee_current && ev.referee_verdict == Some(RefereeVerdict::Gap) {
                EpistemicState::RefereeGap
            } else if ev.referee_current && ev.referee_verdict == Some(RefereeVerdict::Abstain) {
                EpistemicState::RefereeAbstain
            } else if ev.referee_current && ev.referee_verdict == Some(RefereeVerdict::Pass) {
                EpistemicState::RefereedPass
            } else if ev.human_stale || ev.referee_stale {
                EpistemicState::Stale
            } else if ev.has_passed_falsification || ev.has_passed_formal {
                EpistemicState::NeedsReferee
            } else {
                EpistemicState::Untested
            }
        }
    };

    // NEVER render a green badge if any flag, failed check, structural diagnostic, or broken lock exists!
    let flagged = !acc.entries.is_empty() || ev.has_failed_check || !acc.diagnostics.is_empty();
    let (flag_reason, flag_tone) = flagged_reason_and_tone(&acc.entries, ev.has_failed_check);
    let (mut label, mut tone, mut is_clean_green) = match state {
        EpistemicState::Definition => {
            if statement_lock_broken {
                ("Definition (lock broken)".into(), BadgeTone::Error, false)
            } else if ev.has_failed_check {
                ("Definition (check failed)".into(), BadgeTone::Error, false)
            } else if flagged {
                (format!("Definition ({flag_reason})"), flag_tone, false)
            } else {
                ("Definition".into(), BadgeTone::Primary, false)
            }
        }
        EpistemicState::Example => {
            if statement_lock_broken {
                ("Example (lock broken)".into(), BadgeTone::Error, false)
            } else if flagged {
                (format!("Example ({flag_reason})"), flag_tone, false)
            } else if ev.has_any_passed_check {
                ("Example (checked)".into(), BadgeTone::Primary, false)
            } else {
                ("Example".into(), BadgeTone::Muted, false)
            }
        }
        EpistemicState::DeadEnd => {
            if ev.has_failed_check {
                failed_check_label("Dead end", ev.has_check_error)
            } else if ev.has_failed_falsify || ev.has_passed_sanity {
                ("Dead end (counterexample)".into(), BadgeTone::Muted, false)
            } else {
                ("Dead end".into(), BadgeTone::Muted, false)
            }
        }
        EpistemicState::Falsified => {
            let lbl = match kind {
                CardKind::Example => "Example (check failed)".to_string(),
                _ => "Falsified".to_string(),
            };
            (lbl, BadgeTone::Error, false)
        }
        EpistemicState::Stale if ev.has_failed_check => {
            failed_check_label("Stale", ev.has_check_error)
        }
        EpistemicState::Stale => ("Stale (edited)".into(), BadgeTone::Warning, false),
        EpistemicState::RefereeGap if ev.has_failed_check => {
            failed_check_label("Referee gap", ev.has_check_error)
        }
        EpistemicState::RefereeGap => ("Referee gap".into(), BadgeTone::Warning, false),
        EpistemicState::RefereeAbstain if ev.has_failed_check => {
            failed_check_label("Referee abstained", ev.has_check_error)
        }
        EpistemicState::RefereeAbstain => ("Referee abstained".into(), BadgeTone::Warning, false),
        EpistemicState::NeedsReferee if ev.has_failed_check => {
            failed_check_label("Needs referee", ev.has_check_error)
        }
        EpistemicState::NeedsReferee => ("Needs referee".into(), BadgeTone::Warning, false),
        EpistemicState::Untested if ev.has_failed_check => {
            failed_check_label("", ev.has_check_error)
        }
        EpistemicState::Untested => ("Untested".into(), BadgeTone::Muted, false),
        EpistemicState::Cycle => ("Dependency cycle".into(), BadgeTone::Error, false),
        EpistemicState::RefereedPass => {
            if flagged {
                (format!("Refereed ({flag_reason})"), flag_tone, false)
            } else {
                ("Refereed pass".into(), BadgeTone::Primary, false)
            }
        }
        EpistemicState::FormalProved => {
            if flagged {
                (format!("Formal ({flag_reason})"), flag_tone, false)
            } else {
                ("Formal proved".into(), BadgeTone::Success, true)
            }
        }
        EpistemicState::HumanVerified => {
            if flagged {
                (format!("Verified ({flag_reason})"), flag_tone, false)
            } else if ev.has_passed_formal && ev.referee_gap_waived {
                (
                    "Verified (formal + human, gap waived)".into(),
                    BadgeTone::Success,
                    true,
                )
            } else if ev.referee_gap_waived {
                (
                    "Verified (human, gap waived)".into(),
                    BadgeTone::Success,
                    true,
                )
            } else if ev.has_passed_formal {
                ("Verified (formal + human)".into(), BadgeTone::Success, true)
            } else {
                ("Verified (human)".into(), BadgeTone::Success, true)
            }
        }
    };

    if has_corrupt_evidence {
        tone = BadgeTone::Error;
        is_clean_green = false;
        if !label.contains("corrupt receipt") {
            label = format!("{label} (corrupt receipt)");
        }
    }

    if statement_lock_broken
        && !matches!(
            state,
            EpistemicState::Definition
                | EpistemicState::Example
                | EpistemicState::Falsified
                | EpistemicState::Cycle
        )
    {
        tone = BadgeTone::Error;
        is_clean_green = false;
        if !label.contains("lock broken") {
            label = format!("{label} [lock broken]");
        }
    }

    (state, label, tone, is_clean_green)
}

pub(crate) use crate::model::lean_sig_lock_status;

/// Collect only fresh, valid passing `formal_proof` check Lean theorem signatures for a card
/// (matching current Merkle hash, check spec, and file+imports hash).
pub(crate) fn fresh_formal_lean_signatures_for(
    ws: &Workspace,
    thread: &str,
    doc: &ClaimDoc,
    ev: &EvidenceFile,
    st: &DerivedClaimState,
) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    let Some(td) = ws.threads.get(thread) else {
        return out;
    };
    let mut seen_ids: BTreeSet<&str> = BTreeSet::new();
    let mut dup_ids: BTreeSet<&str> = BTreeSet::new();
    for ch in &doc.frontmatter.checks {
        if !seen_ids.insert(ch.id.as_str()) {
            dup_ids.insert(ch.id.as_str());
        }
    }
    let mut lean_cache = crate::lean::LeanEvalCache::default();
    let cur_check_hashes = current_check_file_hashes_cached(td, doc, &mut lean_cache);
    let matches_receipt = |rec_hash: &str| -> bool {
        rec_hash == st.merkle_hash
            || st
                .legacy_merkle_hash
                .as_deref()
                .is_some_and(|h| h == rec_hash)
            || st.extra_legacy_hashes.iter().any(|h| h == rec_hash)
    };
    for ch in &doc.frontmatter.checks {
        if ch.kind != CheckKind::FormalProof || dup_ids.contains(ch.id.as_str()) {
            continue;
        }
        if let Some(rec) = ev.checks.get(&ch.id)
            && rec.kind == CheckKind::FormalProof
            && rec.passed
            && matches_receipt(&rec.claim_hash)
            && is_check_receipt_valid_for_spec(ch, rec)
            && cur_check_hashes
                .get(&ch.id)
                .filter(|h| h.as_str() != "MISSING_FILE")
                .map(String::as_str)
                == Some(rec.file_hash.as_str())
            && let Some(sig) = rec
                .lean_signature
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        {
            out.insert(ch.id.clone(), sig.to_string());
        }
    }
    out
}

/// Evaluate `ws` and collect fresh, valid passing `formal_proof` Lean theorem signatures for a card.
pub(crate) fn fresh_formal_lean_signatures(
    ws: &Workspace,
    thread: &str,
    card_id: &str,
) -> BTreeMap<String, String> {
    let Some(td) = ws.threads.get(thread) else {
        return BTreeMap::new();
    };
    let Some(doc) = td.claims.get(card_id) else {
        return BTreeMap::new();
    };
    let Some(ev) = td.evidence.get(card_id) else {
        return BTreeMap::new();
    };
    if !doc
        .frontmatter
        .checks
        .iter()
        .any(|c| c.kind == CheckKind::FormalProof)
    {
        return BTreeMap::new();
    }
    let eval = evaluate_workspace(ws);
    let Some(st) = eval.card(thread, card_id) else {
        return BTreeMap::new();
    };
    fresh_formal_lean_signatures_for(ws, thread, doc, ev, st)
}

fn derive_card(
    ctx: &DeriveContext<'_>,
    root_key: &CardKey,
    states: &mut BTreeMap<CardKey, DerivedClaimState>,
) {
    if states.contains_key(root_key) {
        return;
    }
    let mut stack: Vec<(CardKey, bool)> = vec![(root_key.clone(), false)];
    let mut visiting: BTreeSet<CardKey> = BTreeSet::new();

    while let Some((key, expanded)) = stack.pop() {
        if states.contains_key(&key) {
            if expanded {
                visiting.remove(&key);
            }
            continue;
        }
        if !expanded {
            if ctx.cycles.contains(&key) || !visiting.insert(key.clone()) {
                derive_card_single(ctx, &key, true, states);
                continue;
            }
            stack.push((key.clone(), true));
            if let Some(claim) = ctx.ws.card(&key.thread, &key.card)
                && claim.frontmatter.kind != CardKind::DeadEnd
            {
                for raw_dep in claim.frontmatter.deps.iter().rev() {
                    if crate::identifiers::parse_spool_ref(raw_dep).is_some() {
                        continue;
                    }
                    let (dep_t, dep_c) = parse_card_ref(&key.thread, raw_dep);
                    if ctx
                        .ws
                        .threads
                        .get(dep_t)
                        .is_none_or(|td| !td.claims.contains_key(dep_c))
                    {
                        continue;
                    }
                    let dk = CardKey::new(dep_t, dep_c);
                    if states.contains_key(&dk) {
                        continue;
                    }
                    if ctx.cycles.contains(&dk) || visiting.contains(&dk) {
                        derive_card_single(ctx, &dk, true, states);
                    } else {
                        stack.push((dk, false));
                    }
                }
            }
        } else {
            visiting.remove(&key);
            derive_card_single(ctx, &key, false, states);
        }
    }
}

fn derive_card_single(
    ctx: &DeriveContext<'_>,
    key: &CardKey,
    is_cycle: bool,
    states: &mut BTreeMap<CardKey, DerivedClaimState>,
) {
    if states.contains_key(key) {
        return;
    }

    let thread = &ctx.ws.threads[&key.thread];
    let claim = &thread.claims[&key.card];
    let kind = claim.frontmatter.kind;
    let statement_hash = compute_card_statement_hash(kind, &claim.statement_section);
    let interface_hash = ctx
        .interface_hashes
        .get(key)
        .cloned()
        .unwrap_or_else(|| "0000000".into());
    let merkle_hash = ctx
        .hashes
        .get(key)
        .cloned()
        .unwrap_or_else(|| "0000000".into());
    let mut legacy_candidates: Vec<String> = [
        ctx.legacy_v1_canon_hashes,
        ctx.legacy_excerpt_hashes,
        ctx.legacy_dep_hashes,
    ]
    .into_iter()
    .filter_map(|m| m.get(key))
    .filter(|lh| *lh != &merkle_hash)
    .cloned()
    .collect();
    legacy_candidates.dedup();
    let legacy_merkle_hash = (!legacy_candidates.is_empty()).then(|| legacy_candidates.remove(0));
    let extra_legacy_hashes = legacy_candidates;
    let short_hash = merkle_hash.chars().take(7).collect::<String>();

    let ev = thread.evidence.get(&key.card);
    let statement_locked = ev.is_some_and(|e| {
        e.locked_statement_hash.is_some()
            || e.locked_interface_hash.is_some()
            || !e.locked_lean_signatures.is_empty()
    });
    let stmt_lock_broken = ev
        .and_then(|e| e.locked_statement_hash.as_deref())
        .is_some_and(|lh| lh != statement_hash);
    let iface_lock_broken = ev
        .and_then(|e| e.locked_interface_hash.as_deref())
        .is_some_and(|lih| lih != interface_hash);
    let lean_sig_lock_broken = ev.is_some_and(|e| lean_sig_lock_status(claim, e).0);
    let lock_break = if stmt_lock_broken {
        LockBreakKind::StatementChanged
    } else if iface_lock_broken {
        LockBreakKind::InterfaceChanged
    } else if lean_sig_lock_broken {
        LockBreakKind::LeanSignatureChanged
    } else {
        LockBreakKind::None
    };
    let statement_lock_broken = lock_break != LockBreakKind::None;

    if is_cycle {
        let cyc_entry = TaintEntry {
            category: TaintCategory::Structural,
            kind: TaintKind::DependencyCycle,
            message: "dependency cycle".into(),
            direct: true,
            origin: None,
            excerpt_ref: None,
        };
        let st = DerivedClaimState {
            merkle_hash,
            legacy_merkle_hash,
            extra_legacy_hashes,
            short_hash,
            statement_hash,
            interface_hash,
            kind,
            state: EpistemicState::Cycle,
            label: "Dependency cycle".into(),
            tone: BadgeTone::Error,
            is_clean_green: false,
            taints: vec![cyc_entry.message.clone()],
            taint_entries: vec![cyc_entry],
            diagnostics: vec!["circular dependency detected".into()],
            referee_current: false,
            referee_stale: false,
            human_current: false,
            human_stale: false,
            referee_gap_waived: false,
            has_passed_falsification: false,
            has_passed_formal: false,
            has_any_passed_check: false,
            has_cx_witness: false,
            has_failed_check: false,
            statement_locked,
            statement_lock_broken,
            check_modified_since_referee: false,
            current_check_file_hashes: None,
        };
        states.insert(key.clone(), st);
        return;
    }

    let mut acc = CardTaintAcc::default();
    validate_card_references(ctx, key, thread, claim, lock_break, &mut acc);
    propagate_upstream_taints(ctx, key, claim, states, &mut acc);
    let legacy_refs: Vec<&str> = legacy_merkle_hash
        .as_deref()
        .into_iter()
        .chain(extra_legacy_hashes.iter().map(String::as_str))
        .collect();
    let ev_summary = evaluate_card_evidence(
        thread,
        claim,
        ev,
        &merkle_hash,
        &legacy_refs,
        &mut ctx.lean_cache.borrow_mut(),
        &mut acc,
    );
    acc.entries.sort_by_key(|e| e.display_priority());
    let (state, label, tone, is_clean_green) = classify_epistemic_state(
        kind,
        &ev_summary,
        &acc,
        statement_lock_broken,
        thread.invalid_evidence.contains_key(&key.card),
    );
    let taints: Vec<String> = acc.entries.iter().map(|e| e.message.clone()).collect();

    let st = DerivedClaimState {
        merkle_hash,
        legacy_merkle_hash,
        extra_legacy_hashes,
        short_hash,
        statement_hash,
        interface_hash,
        kind,
        state,
        label,
        tone,
        is_clean_green,
        taints,
        taint_entries: acc.entries,
        diagnostics: acc.diagnostics,
        referee_current: ev_summary.referee_current,
        referee_stale: ev_summary.referee_stale,
        human_current: ev_summary.human_current,
        human_stale: ev_summary.human_stale,
        referee_gap_waived: ev_summary.referee_gap_waived,
        has_passed_falsification: ev_summary.has_passed_falsification,
        has_passed_formal: ev_summary.has_passed_formal,
        has_any_passed_check: ev_summary.has_any_passed_check,
        has_cx_witness: kind == CardKind::DeadEnd
            && !ev_summary.has_failed_check
            && (ev_summary.has_failed_falsify || ev_summary.has_passed_sanity),
        has_failed_check: ev_summary.has_failed_check,
        statement_locked,
        statement_lock_broken,
        check_modified_since_referee: ev_summary.check_modified_since_referee,
        current_check_file_hashes: Some(ev_summary.current_check_file_hashes),
    };
    states.insert(key.clone(), st);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::frontier::*;
    use crate::workspace::{
        Workspace, add_convention, add_shared_convention, create_card, create_thread,
        init_workspace,
    };
    use crate::workspace_ops::lock_card_statement;
    use chrono::Utc;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn notes_edit_preserves_hash_but_statement_edit_invalidates_downstream() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "test", "ko", VerificationMode::Hybrid).unwrap();
        create_card(dir.path(), "ko", "lemma-a", "Lemma A", CardKind::Claim).unwrap();
        create_card(dir.path(), "ko", "lemma-b", "Lemma B", CardKind::Claim).unwrap();

        // Wire lemma-b -> lemma-a
        let b_path = dir.path().join("threads/ko/cards/lemma-b.md");
        let b_raw = fs::read_to_string(&b_path)
            .unwrap()
            .replace("deps = []", "deps = [\"lemma-a\"]");
        fs::write(&b_path, b_raw).unwrap();

        let ws = Workspace::load(dir.path()).unwrap();
        let ev1 = evaluate_workspace(&ws);
        let ha1 = ev1.card("ko", "lemma-a").unwrap().merkle_hash.clone();
        let hb1 = ev1.card("ko", "lemma-b").unwrap().merkle_hash.clone();

        // Record human signoff on both
        for (id, h) in [("lemma-a", &ha1), ("lemma-b", &hb1)] {
            ws.save_evidence(
                "ko",
                id,
                &EvidenceFile {
                    human_signoff: Some(HumanSignoff {
                        claim_hash: h.clone(),
                        note: "checked".into(),
                        signed_at: Utc::now(),
                        signed_by: None,
                        had_override_warnings: vec![],
                        waived_referee_gap_hash: None,
                        waived_referee_gap_hashes: Vec::new(),
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        }

        // Verify both are clean green
        let ws = Workspace::load(dir.path()).unwrap();
        let ev2 = evaluate_workspace(&ws);
        assert!(ev2.card("ko", "lemma-a").unwrap().is_clean_green);
        assert!(ev2.card("ko", "lemma-b").unwrap().is_clean_green);

        // Edit ONLY `## Notes` in lemma-a -> hashes must NOT change!
        let a_path = dir.path().join("threads/ko/cards/lemma-a.md");
        let a_notes_edit = fs::read_to_string(&a_path).unwrap() + "\nExtra note about a typo.\n";
        fs::write(&a_path, a_notes_edit).unwrap();
        let ws = Workspace::load(dir.path()).unwrap();
        let ev3 = evaluate_workspace(&ws);
        assert_eq!(ev3.card("ko", "lemma-a").unwrap().merkle_hash, ha1);
        assert_eq!(ev3.card("ko", "lemma-b").unwrap().merkle_hash, hb1);
        assert!(ev3.card("ko", "lemma-b").unwrap().is_clean_green);

        // Now edit `## Statement` in lemma-a -> BOTH lemma-a and downstream lemma-b become Stale!
        let a_stmt_edit = fs::read_to_string(&a_path)
            .unwrap()
            .replace("State the precise claim", "Changed mathematical statement");
        fs::write(&a_path, a_stmt_edit).unwrap();
        let ws = Workspace::load(dir.path()).unwrap();
        let ev4 = evaluate_workspace(&ws);
        assert_ne!(ev4.card("ko", "lemma-a").unwrap().merkle_hash, ha1);
        assert_ne!(ev4.card("ko", "lemma-b").unwrap().merkle_hash, hb1);
        assert_eq!(
            ev4.card("ko", "lemma-a").unwrap().state,
            EpistemicState::Stale
        );
        assert_eq!(
            ev4.card("ko", "lemma-b").unwrap().state,
            EpistemicState::Stale
        );
        assert!(!ev4.card("ko", "lemma-b").unwrap().is_clean_green);
    }

    #[test]
    fn tainted_upstream_prevents_green_verified_badge() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "test", "t1", VerificationMode::Informal).unwrap();
        // Add an unverified source
        fs::write(
            dir.path().join("threads/t1/sources.toml"),
            "[sources.sketchy]\ncitation = \"Unrefereed LLM preprint\"\nprovenance = \"unrefereed_preprint\"\n",
        )
        .unwrap();
        create_card(dir.path(), "t1", "base", "Base", CardKind::Claim).unwrap();
        let p = dir.path().join("threads/t1/cards/base.md");
        fs::write(
            &p,
            fs::read_to_string(&p)
                .unwrap()
                .replace("sources = []", "sources = [\"sketchy\"]"),
        )
        .unwrap();

        let ws = Workspace::load(dir.path()).unwrap();
        let h = evaluate_workspace(&ws)
            .card("t1", "base")
            .unwrap()
            .merkle_hash
            .clone();
        ws.save_evidence(
            "t1",
            "base",
            &EvidenceFile {
                human_signoff: Some(HumanSignoff {
                    claim_hash: h,
                    note: "override".into(),
                    signed_at: Utc::now(),
                    signed_by: None,
                    had_override_warnings: vec![],
                    waived_referee_gap_hash: None,
                    waived_referee_gap_hashes: Vec::new(),
                }),
                ..Default::default()
            },
        )
        .unwrap();

        let ws = Workspace::load(dir.path()).unwrap();
        let ev = evaluate_workspace(&ws);
        let st = ev.card("t1", "base").unwrap();
        assert_eq!(st.state, EpistemicState::HumanVerified);
        assert!(!st.is_clean_green);
        assert_eq!(st.tone, BadgeTone::Warning);
        assert_eq!(st.label, "Verified (source caveat)");
    }

    #[test]
    fn editing_check_script_stales_only_check_and_flags_referee_warning() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "test", "t1", VerificationMode::Hybrid).unwrap();
        let script_path = dir.path().join("threads/t1/checks/c1.sh");
        fs::write(&script_path, "#!/bin/sh\necho ok\n").unwrap();
        let fhash1 = sha256_file(&script_path).unwrap();

        fs::write(
            dir.path().join("threads/t1/cards/base.md"),
            "+++\ntitle = \"Base\"\n[[checks]]\nid = \"c1\"\nkind = \"falsification\"\npath = \"checks/c1.sh\"\n+++\n\n## Statement\n\n$1 + 1 = 2$.\n\n## Proof\n\nObvious.\n",
        )
        .unwrap();

        let ws = Workspace::load(dir.path()).unwrap();
        let h1 = evaluate_workspace(&ws)
            .card("t1", "base")
            .unwrap()
            .merkle_hash
            .clone();
        let check_hashes =
            current_check_file_hashes(&ws.threads["t1"], &ws.threads["t1"].claims["base"]);
        ws.save_evidence(
            "t1",
            "base",
            &EvidenceFile {
                checks: BTreeMap::from([(
                    "c1".into(),
                    CheckReceipt {
                        check_id: "c1".into(),
                        kind: CheckKind::Falsification,
                        claim_hash: h1.clone(),
                        file_hash: fhash1,
                        passed: true,
                        exit_code: 0,
                        duration_ms: 1,
                        ran_at: Utc::now(),
                        stdout_tail: "ok".into(),
                        stderr_tail: String::new(),
                        lean_axioms: None,
                        lean_signature: None,
                        lean_import_hashes: BTreeMap::new(),
                        spec_hash: None,
                        failure_kind: None,
                    },
                )]),
                referee: Some(RefereeRecord {
                    verdict: RefereeVerdict::Pass,
                    claim_hash: h1.clone(),
                    reviewer: "blind-ref".into(),
                    driver: None,
                    model: None,
                    model_family: None,
                    effort: None,
                    notes: "ok".into(),
                    recorded_at: Utc::now(),
                    check_file_hashes: check_hashes,
                    unanchored_quote: false,
                    proof_audit: None,
                    check_audit: None,
                    excerpt_coverage: None,
                    eval_runs: Vec::new(),
                    provenance: None,
                }),
                referee_passes: Vec::new(),
                human_signoff: Some(HumanSignoff {
                    claim_hash: h1.clone(),
                    note: "verified".into(),
                    signed_at: Utc::now(),
                    signed_by: None,
                    had_override_warnings: vec![],
                    waived_referee_gap_hash: None,
                    waived_referee_gap_hashes: Vec::new(),
                }),
                locked_statement_hash: None,
                ..Default::default()
            },
        )
        .unwrap();

        // Before editing check script, warning is false.
        let ws1 = Workspace::load(dir.path()).unwrap();
        assert!(
            !evaluate_workspace(&ws1)
                .card("t1", "base")
                .unwrap()
                .check_modified_since_referee
        );

        // Edit the check script: Merkle hash & human sign-off stay intact,
        // while the check receipt becomes stale and check_modified_since_referee flips true!
        fs::write(&script_path, "#!/bin/sh\necho edited\n").unwrap();
        let ws2 = Workspace::load(dir.path()).unwrap();
        let ev2 = evaluate_workspace(&ws2);
        let st2 = ev2.card("t1", "base").unwrap();
        assert_eq!(st2.merkle_hash, h1);
        assert!(!st2.is_clean_green);
        assert!(!st2.is_ready());
        assert!(!st2.has_passed_falsification);
        assert!(st2.check_modified_since_referee);
    }

    #[test]
    fn verified_excerpt_clears_scanned_pdf_taint_and_hashes_body() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "test", "t1", VerificationMode::Informal).unwrap();
        let pdf = dir.path().join("scan.pdf");
        fs::write(&pdf, b"%PDF-1.4\nscanned").unwrap();

        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(crate::library::add_local_pdf(
            dir.path(),
            &pdf,
            Some("Old Book (1975)"),
            Some("old-book"),
            false,
        ))
        .unwrap();
        let (ex_slug, _) = crate::library::create_excerpt(
            dir.path(),
            "old-book",
            "Theorem 4",
            Some("42"),
            Some(42),
            ExcerptStatus::OcrUnverified,
        )
        .unwrap();

        fs::write(
            dir.path().join("threads/t1/cards/c1.md"),
            format!(
                "+++\ntitle = \"Uses old book\"\nsources = [\"old-book#{ex_slug}\"]\n+++\n\n## Statement\n\nFollows from Thm 4.\n"
            ),
        )
        .unwrap();

        // Unverified OCR excerpt + ScannedPdf -> tainted!
        let ws1 = Workspace::load(dir.path()).unwrap();
        let ev1 = evaluate_workspace_with_all_legacy(&ws1);
        let st1 = ev1.card("t1", "c1").unwrap();
        assert!(!st1.taints.is_empty());
        assert!(st1.has_human_signoff_taint());
        // Record a legacy receipt under the old status-included hash so we also verify non-destructive re-stamping!
        let legacy_h = st1.legacy_merkle_hash.clone().expect("legacy hash present");
        ws1.save_evidence(
            "t1",
            "c1",
            &EvidenceFile {
                referee: Some(RefereeRecord {
                    verdict: RefereeVerdict::Pass,
                    claim_hash: legacy_h,
                    reviewer: "blind-ref".into(),
                    driver: None,
                    model: None,
                    model_family: None,
                    effort: None,
                    notes: "ok".into(),
                    recorded_at: chrono::Utc::now(),
                    check_file_hashes: BTreeMap::new(),
                    unanchored_quote: false,
                    proof_audit: None,
                    check_audit: None,
                    excerpt_coverage: None,
                    eval_runs: Vec::new(),
                    provenance: None,
                }),
                ..Default::default()
            },
        )
        .unwrap();

        // Verify excerpt side-by-side -> taint clears, canonical Merkle hash stays STABLE,
        // and the legacy referee receipt is re-stamped cleanly without staling!
        crate::workspace_ops::set_excerpt_status_and_restamp(
            dir.path(),
            "old-book",
            &ex_slug,
            ExcerptStatus::Verified,
        )
        .unwrap();
        let ws2 = Workspace::load(dir.path()).unwrap();
        let ev2 = evaluate_workspace(&ws2);
        let st2 = ev2.card("t1", "c1").unwrap();
        assert!(
            st2.taints.is_empty(),
            "expected clean after verified excerpt, got {:?}",
            st2.taints
        );
        assert_eq!(st1.merkle_hash, st2.merkle_hash);
        assert_eq!(st2.state, EpistemicState::RefereedPass);
        assert!(st2.referee_current);

        // Editing the excerpt body MUST still change the Merkle hash and stale downstream evidence!
        let ex_path = dir
            .path()
            .join(format!("library/excerpts/old-book/{ex_slug}.md"));
        let raw_ex = fs::read_to_string(&ex_path).unwrap();
        fs::write(&ex_path, format!("{raw_ex}\nExtra hypothesis p > 2.\n")).unwrap();
        let ws3 = Workspace::load(dir.path()).unwrap();
        let ev3 = evaluate_workspace(&ws3);
        let st3 = ev3.card("t1", "c1").unwrap();
        assert_ne!(st2.merkle_hash, st3.merkle_hash);
        assert_eq!(st3.state, EpistemicState::Stale);
    }

    #[test]
    fn cross_thread_deps_propagate_hashes_taints_and_detect_cycles() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "test", "t1", VerificationMode::Hybrid).unwrap();
        create_thread(
            dir.path(),
            "t2",
            "Second Thread",
            "Q2",
            VerificationMode::Hybrid,
        )
        .unwrap();

        create_card(dir.path(), "t1", "base-thm", "Base Thm", CardKind::Claim).unwrap();
        create_card(
            dir.path(),
            "t2",
            "app-cor",
            "App Corollary",
            CardKind::Claim,
        )
        .unwrap();

        // Wire t2/app-cor -> t1/base-thm
        let app_p = dir.path().join("threads/t2/cards/app-cor.md");
        fs::write(
            &app_p,
            fs::read_to_string(&app_p)
                .unwrap()
                .replace("deps = []", "deps = [\"t1/base-thm\"]"),
        )
        .unwrap();

        // Untested t1/base-thm taints t2/app-cor across threads!
        let ws1 = Workspace::load(dir.path()).unwrap();
        let ev1 = evaluate_workspace(&ws1);
        let st_app1 = ev1.card("t2", "app-cor").unwrap();
        assert!(
            st_app1.taints.iter().any(|t| t.contains("t1/base-thm")),
            "expected cross-thread taint, got {:?}",
            st_app1.taints
        );
        let h_app1 = st_app1.merkle_hash.clone();

        // Verify both -> both clean green!
        let h_base1 = ev1.card("t1", "base-thm").unwrap().merkle_hash.clone();
        for (t, c, h) in [("t1", "base-thm", &h_base1), ("t2", "app-cor", &h_app1)] {
            ws1.save_evidence(
                t,
                c,
                &EvidenceFile {
                    human_signoff: Some(HumanSignoff {
                        claim_hash: h.clone(),
                        note: "ok".into(),
                        signed_at: Utc::now(),
                        signed_by: None,
                        had_override_warnings: vec![],
                        waived_referee_gap_hash: None,
                        waived_referee_gap_hashes: Vec::new(),
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        }
        let ws2 = Workspace::load(dir.path()).unwrap();
        let ev2 = evaluate_workspace(&ws2);
        assert!(ev2.card("t2", "app-cor").unwrap().is_clean_green);

        // Edit t1/base-thm -> t2/app-cor immediately stales!
        let base_p = dir.path().join("threads/t1/cards/base-thm.md");
        fs::write(
            &base_p,
            fs::read_to_string(&base_p)
                .unwrap()
                .replace("State the precise claim", "Edited base statement"),
        )
        .unwrap();
        let ws3 = Workspace::load(dir.path()).unwrap();
        let ev3 = evaluate_workspace(&ws3);
        assert_eq!(
            ev3.card("t2", "app-cor").unwrap().state,
            EpistemicState::Stale
        );
        assert_ne!(ev3.card("t2", "app-cor").unwrap().merkle_hash, h_app1);

        // Introduce cross-thread cycle: t1/base-thm -> t2/app-cor -> t1/base-thm
        fs::write(
            &base_p,
            fs::read_to_string(&base_p)
                .unwrap()
                .replace("deps = []", "deps = [\"t2/app-cor\"]"),
        )
        .unwrap();
        let ws4 = Workspace::load(dir.path()).unwrap();
        let ev4 = evaluate_workspace(&ws4);
        assert_eq!(
            ev4.card("t1", "base-thm").unwrap().state,
            EpistemicState::Cycle
        );
        assert_eq!(
            ev4.card("t2", "app-cor").unwrap().state,
            EpistemicState::Cycle
        );
    }

    #[test]
    fn shared_conventions_hash_and_thread_override_shadows() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "test", "t1", VerificationMode::Hybrid).unwrap();
        add_shared_convention(
            dir.path(),
            "g_grp",
            "$G$",
            "Reductive group over F",
            None,
            None,
        )
        .unwrap();

        create_card(dir.path(), "t1", "c1", "Claim 1", CardKind::Claim).unwrap();
        let p = dir.path().join("threads/t1/cards/c1.md");
        fs::write(
            &p,
            fs::read_to_string(&p)
                .unwrap()
                .replace("conventions = []", "conventions = [\"g_grp\"]"),
        )
        .unwrap();

        // Shared convention resolves with no undefined taint
        let ws1 = Workspace::load(dir.path()).unwrap();
        let ev1 = evaluate_workspace_with_all_legacy(&ws1);
        let st1 = ev1.card("t1", "c1").unwrap();
        assert!(st1.taints.is_empty());
        assert!(ws1.resolve_convention("t1", "g_grp").unwrap().1);

        // Thread-local override shadows shared convention and updates Merkle hash!
        add_convention(
            dir.path(),
            "t1",
            "g_grp",
            "$G$",
            "Connected reductive group over F (thread specialization)",
            None,
            None,
        )
        .unwrap();
        let ws2 = Workspace::load(dir.path()).unwrap();
        assert!(!ws2.resolve_convention("t1", "g_grp").unwrap().1);
        assert!(ws2.effective_conventions("t1")["g_grp"].2); // shadows_shared = true
        let ev2 = evaluate_workspace(&ws2);
        assert_ne!(ev2.card("t1", "c1").unwrap().merkle_hash, st1.merkle_hash);
    }

    #[test]
    fn definition_and_example_card_semantics_and_statement_lock() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "test", "t1", VerificationMode::Hybrid).unwrap();
        create_card(dir.path(), "t1", "setup-def", "Setup", CardKind::Definition).unwrap();
        create_card(dir.path(), "t1", "toy-ex", "Toy Example", CardKind::Example).unwrap();
        create_card(dir.path(), "t1", "thm", "Main Thm", CardKind::Claim).unwrap();

        // Wire thm -> setup-def
        let thm_p = dir.path().join("threads/t1/cards/thm.md");
        fs::write(
            &thm_p,
            fs::read_to_string(&thm_p)
                .unwrap()
                .replace("deps = []", "deps = [\"setup-def\"]"),
        )
        .unwrap();

        let ws1 = Workspace::load(dir.path()).unwrap();
        let ev1 = evaluate_workspace(&ws1);
        // Definition & Example are healthy without referee/proof, and Definition does NOT taint thm!
        assert_eq!(
            ev1.card("t1", "setup-def").unwrap().state,
            EpistemicState::Definition
        );
        assert_eq!(
            ev1.card("t1", "toy-ex").unwrap().state,
            EpistemicState::Example
        );
        assert!(ev1.card("t1", "thm").unwrap().taints.is_empty());

        // Frontier should include ONLY `thm` (not setup-def or toy-ex)!
        let f1 = compute_next_frontier(&ws1, &ev1, None);
        assert_eq!(f1.len(), 1);
        assert_eq!(f1[0].card, "thm");
        assert_eq!(f1[0].reason, FrontierReason::Untested);

        // Lock thm's statement -> intact until edited!
        lock_card_statement(&ws1, "t1", "thm", false).unwrap();
        let ws2 = Workspace::load(dir.path()).unwrap();
        let ev2 = evaluate_workspace(&ws2);
        assert!(ev2.card("t1", "thm").unwrap().statement_locked);
        assert!(!ev2.card("t1", "thm").unwrap().statement_lock_broken);

        // Editing Proof only keeps statement lock intact!
        fs::write(
            &thm_p,
            fs::read_to_string(&thm_p)
                .unwrap()
                .replace("Write the proof here", "Updated proof steps"),
        )
        .unwrap();
        let ws3 = Workspace::load(dir.path()).unwrap();
        let ev3 = evaluate_workspace(&ws3);
        assert!(!ev3.card("t1", "thm").unwrap().statement_lock_broken);

        // Editing Statement breaks the lock -> Error tone + Broken frontier priority!
        fs::write(
            &thm_p,
            fs::read_to_string(&thm_p)
                .unwrap()
                .replace("State the precise claim", "Silently weakened hypothesis"),
        )
        .unwrap();
        let ws4 = Workspace::load(dir.path()).unwrap();
        let ev4 = evaluate_workspace(&ws4);
        let st4 = ev4.card("t1", "thm").unwrap();
        assert!(st4.statement_lock_broken);
        assert_eq!(st4.tone, BadgeTone::Error);
        let f4 = compute_next_frontier(&ws4, &ev4, None);
        assert_eq!(f4[0].reason, FrontierReason::Broken);
    }

    #[test]
    fn formal_check_modification_and_open_referee_gap_taint_green_badges() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "soundness", "t1", VerificationMode::Hybrid).unwrap();
        let lean_path = dir.path().join("threads/t1/formal/Fake.lean");
        fs::create_dir_all(lean_path.parent().unwrap()).unwrap();
        fs::write(&lean_path, "theorem fake : True := trivial\n").unwrap();
        let fhash = sha256_file(&lean_path).unwrap();

        fs::write(
            dir.path().join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Claim 1\"\n[[checks]]\nid = \"lean1\"\nkind = \"formal_proof\"\npath = \"formal/Fake.lean\"\ntarget = \"fake\"\n+++\n\n## Statement\n\n$P$.\n\n## Proof\n\nProof.\n",
        )
        .unwrap();

        let ws1 = Workspace::load(dir.path()).unwrap();
        let h1 = evaluate_workspace(&ws1)
            .card("t1", "c1")
            .unwrap()
            .merkle_hash
            .clone();

        // 1. Referee PASS recorded before the formal check existed (empty check_file_hashes)
        //    combined with a passing formal_proof check must NOT yield clean-green FormalProved.
        let mut checks = BTreeMap::new();
        checks.insert(
            "lean1".to_string(),
            CheckReceipt {
                check_id: "lean1".into(),
                kind: CheckKind::FormalProof,
                claim_hash: h1.clone(),
                file_hash: fhash,
                passed: true,
                exit_code: 0,
                duration_ms: 10,
                ran_at: Utc::now(),
                stdout_tail: String::new(),
                stderr_tail: String::new(),
                lean_axioms: Some(vec![]),
                lean_signature: Some("fake : True".into()),
                lean_import_hashes: BTreeMap::new(),
                spec_hash: None,
                failure_kind: None,
            },
        );
        ws1.save_evidence(
            "t1",
            "c1",
            &EvidenceFile {
                checks,
                referee: Some(RefereeRecord {
                    verdict: RefereeVerdict::Pass,
                    claim_hash: h1.clone(),
                    reviewer: "blind-ref".into(),
                    driver: None,
                    model: None,
                    model_family: None,
                    effort: None,
                    notes: "ok".into(),
                    recorded_at: Utc::now(),
                    check_file_hashes: BTreeMap::new(),
                    unanchored_quote: false,
                    proof_audit: None,
                    check_audit: None,
                    excerpt_coverage: None,
                    eval_runs: Vec::new(),
                    provenance: None,
                }),
                ..Default::default()
            },
        )
        .unwrap();

        let ws2 = Workspace::load(dir.path()).unwrap();
        let st2 = evaluate_workspace(&ws2).card("t1", "c1").unwrap().clone();
        assert_eq!(st2.state, EpistemicState::FormalProved);
        assert!(!st2.is_clean_green);
        assert!(st2.check_modified_since_referee);
        assert!(st2.taints.iter().any(|t| t.contains("formal check")));

        // 2. Concurrent human_signoff + referee GAP on the same hash must taint HumanVerified.
        ws2.save_evidence(
            "t1",
            "c1",
            &EvidenceFile {
                referee: Some(RefereeRecord {
                    verdict: RefereeVerdict::Gap,
                    claim_hash: h1.clone(),
                    reviewer: "blind-ref".into(),
                    driver: None,
                    model: None,
                    model_family: None,
                    effort: None,
                    notes: "Missing lemma".into(),
                    recorded_at: Utc::now(),
                    check_file_hashes: BTreeMap::new(),
                    unanchored_quote: false,
                    proof_audit: None,
                    check_audit: None,
                    excerpt_coverage: None,
                    eval_runs: Vec::new(),
                    provenance: None,
                }),
                human_signoff: Some(HumanSignoff {
                    claim_hash: h1,
                    note: "signed earlier".into(),
                    signed_at: Utc::now(),
                    signed_by: None,
                    had_override_warnings: Vec::new(),
                    waived_referee_gap_hash: None,
                    waived_referee_gap_hashes: Vec::new(),
                }),
                ..Default::default()
            },
        )
        .unwrap();

        let ws3 = Workspace::load(dir.path()).unwrap();
        let st3 = evaluate_workspace(&ws3).card("t1", "c1").unwrap().clone();
        assert_eq!(st3.state, EpistemicState::HumanVerified);
        assert!(!st3.is_clean_green);
        assert!(!st3.referee_gap_waived);
        assert!(st3.taints.iter().any(|t| t.contains("open referee gap")));

        // 3. Explicit human sign-off waiving that exact GAP finding (with non-empty note) clears the gap taint.
        let gap_rec = RefereeRecord {
            verdict: RefereeVerdict::Gap,
            claim_hash: st3.merkle_hash.clone(),
            reviewer: "blind-ref".into(),
            driver: None,
            model: None,
            model_family: None,
            effort: None,
            notes: "Missing lemma".into(),
            recorded_at: Utc::now(),
            check_file_hashes: BTreeMap::new(),
            unanchored_quote: false,
            proof_audit: None,
            check_audit: None,
            excerpt_coverage: None,
            eval_runs: Vec::new(),
            provenance: None,
        };
        let gap_fp = gap_rec.finding_hash();
        ws3.save_evidence(
            "t1",
            "c1",
            &EvidenceFile {
                referee: Some(gap_rec),
                human_signoff: Some(HumanSignoff {
                    claim_hash: st3.merkle_hash.clone(),
                    note: "Routine step accepted as-is.".into(),
                    signed_at: Utc::now(),
                    signed_by: None,
                    had_override_warnings: vec!["waived referee gap".into()],
                    waived_referee_gap_hash: Some(gap_fp.clone()),
                    waived_referee_gap_hashes: Vec::new(),
                }),
                ..Default::default()
            },
        )
        .unwrap();
        let ws4 = Workspace::load(dir.path()).unwrap();
        let st4 = evaluate_workspace(&ws4).card("t1", "c1").unwrap().clone();
        assert_eq!(st4.state, EpistemicState::HumanVerified);
        assert!(st4.referee_gap_waived);
        assert!(st4.is_clean_green);
        assert_eq!(st4.label, "Verified (human, gap waived)");

        // 4. A newer/different GAP finding on the same hash invalidates the old waiver automatically.
        ws4.save_evidence(
            "t1",
            "c1",
            &EvidenceFile {
                referee: Some(RefereeRecord {
                    verdict: RefereeVerdict::Gap,
                    claim_hash: st4.merkle_hash.clone(),
                    reviewer: "blind-ref".into(),
                    driver: None,
                    model: None,
                    model_family: None,
                    effort: None,
                    notes: "Different deeper gap in step 2".into(),
                    recorded_at: Utc::now(),
                    check_file_hashes: BTreeMap::new(),
                    unanchored_quote: false,
                    proof_audit: None,
                    check_audit: None,
                    excerpt_coverage: None,
                    eval_runs: Vec::new(),
                    provenance: None,
                }),
                human_signoff: Some(HumanSignoff {
                    claim_hash: st4.merkle_hash.clone(),
                    note: "Routine step accepted as-is.".into(),
                    signed_at: Utc::now(),
                    signed_by: None,
                    had_override_warnings: vec!["waived referee gap".into()],
                    waived_referee_gap_hash: Some(gap_fp.clone()),
                    waived_referee_gap_hashes: Vec::new(),
                }),
                ..Default::default()
            },
        )
        .unwrap();
        let ws5 = Workspace::load(dir.path()).unwrap();
        let st5 = evaluate_workspace(&ws5).card("t1", "c1").unwrap().clone();
        assert_eq!(st5.state, EpistemicState::HumanVerified);
        assert!(!st5.referee_gap_waived);
        assert!(!st5.is_clean_green);
        assert!(st5.taints.iter().any(|t| t.contains("open referee gap")));

        // 5. FAIL verdict can NEVER be waived even if a waiver hash is set.
        let fail_rec = RefereeRecord {
            verdict: RefereeVerdict::Fail,
            claim_hash: st5.merkle_hash.clone(),
            reviewer: "blind-ref".into(),
            driver: None,
            model: None,
            model_family: None,
            effort: None,
            notes: "Counterexample at n = 2".into(),
            recorded_at: Utc::now(),
            check_file_hashes: BTreeMap::new(),
            unanchored_quote: false,
            proof_audit: None,
            check_audit: None,
            excerpt_coverage: None,
            eval_runs: Vec::new(),
            provenance: None,
        };
        let fail_fp = fail_rec.finding_hash();
        ws5.save_evidence(
            "t1",
            "c1",
            &EvidenceFile {
                referee: Some(fail_rec),
                human_signoff: Some(HumanSignoff {
                    claim_hash: st5.merkle_hash.clone(),
                    note: "Attempted waiver".into(),
                    signed_at: Utc::now(),
                    signed_by: None,
                    had_override_warnings: vec![],
                    waived_referee_gap_hash: Some(fail_fp),
                    waived_referee_gap_hashes: Vec::new(),
                }),
                ..Default::default()
            },
        )
        .unwrap();
        let ws6 = Workspace::load(dir.path()).unwrap();
        let st6 = evaluate_workspace(&ws6).card("t1", "c1").unwrap().clone();
        assert_eq!(st6.state, EpistemicState::Falsified);
        assert!(!st6.is_clean_green);
        assert!(!st6.referee_gap_waived);
    }

    #[test]
    fn unified_src_excerpts_context_conventions_suspect_and_audit_fixes() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "test", "t1", VerificationMode::Hybrid).unwrap();
        add_shared_convention(
            dir.path(),
            "q_diff",
            "$D_{a,b,c,d}(q)$",
            "Bergeron difference polynomial",
            None,
            Some("$F_{a,b}(q)$ in Zanello 2017".to_string()),
        )
        .unwrap();

        let pdf = dir.path().join("paper.pdf");
        fs::write(&pdf, b"%PDF-1.4\nscanned image").unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(crate::library::add_local_pdf(
            dir.path(),
            &pdf,
            Some("Zanello 2017"),
            Some("zanello"),
            false,
        ))
        .unwrap();

        let (ctx_slug, _) = crate::library::create_excerpt_with_meta(
            dir.path(),
            "zanello",
            "Standing Notation 1.0",
            crate::library::CreateExcerptOpts {
                pages: Some("1"),
                page_start: Some(1),
                initial_status: ExcerptStatus::Verified,
                body: Some(
                    "Throughout Section 2, $a, b, c, d$ are positive integers with $a \\le b$.",
                ),
                conventions: &["q_diff".into()],
                ..Default::default()
            },
        )
        .unwrap();
        let (ex_slug, ex_path) = crate::library::create_excerpt_with_meta(
            dir.path(),
            "zanello",
            "Theorem 1.1",
            crate::library::CreateExcerptOpts {
                pages: Some("3"),
                page_start: Some(3),
                body: Some("For $a = 3$, the polynomial $F_{3,b}(q)$ is unimodal.\n\n## Notes\n\nTranslates directly to `q_diff`."),
                context: std::slice::from_ref(&ctx_slug),
                conventions: &["q_diff".into()],
                ..Default::default()
            },
        )
        .unwrap();

        // Project claim directly cites the unified SRC excerpt (no REF wrapper!)
        create_card(
            dir.path(),
            "t1",
            "our-a4",
            "Unimodality for a = 4",
            CardKind::Claim,
        )
        .unwrap();
        fs::write(
            dir.path().join("threads/t1/cards/our-a4.md"),
            format!(
                "+++\ntitle = \"Unimodality for a = 4\"\nsources = [\"zanello#{ex_slug}\"]\n+++\n\n## Statement\n\nNew theorem for $a = 4$.\n\n## Proof\n\nApplies Theorem 1.1 of Zanello directly.\n"
            ),
        )
        .unwrap();

        // 1. Draft excerpt on ScannedPdf source produces EXACTLY 1 direct HumanSignoff taint (no double-count!),
        //    keeps `our-a4` unblocked in Frontier, and appears in Sign-off queue.
        let ws1 = Workspace::load(dir.path()).unwrap();
        let ev1 = evaluate_workspace(&ws1);
        let st1 = ev1.card("t1", "our-a4").unwrap();
        assert_eq!(st1.direct_human_signoff_count(), 1);
        let f1 = compute_next_frontier(&ws1, &ev1, Some("t1"));
        assert_eq!(f1.len(), 1);
        assert_eq!(f1[0].card, "our-a4");
        let s1 = compute_signoff_queue(&ws1, &ev1, Some("t1"));
        assert_eq!(s1.len(), 1);
        assert_eq!(s1[0].card, "our-a4");
        assert!(!s1[0].is_suspect);

        // Editing excerpt ## Notes does NOT change card's Merkle hash!
        let h_before = st1.merkle_hash.clone();
        let raw_ex = fs::read_to_string(&ex_path).unwrap();
        fs::write(&ex_path, format!("{raw_ex}\nExtra working note.\n")).unwrap();
        let ws_notes = Workspace::load(dir.path()).unwrap();
        let ev_notes = evaluate_workspace(&ws_notes);
        assert_eq!(ev_notes.card("t1", "our-a4").unwrap().merkle_hash, h_before);

        // Blind referee prompt receives verbatim_body, transitive context excerpt, and shared source_notation,
        // while EXCLUDING unhashed ## Notes!
        let prompt = crate::referee::compose_prompt(
            &ws_notes,
            "t1",
            Some("our-a4"),
            crate::referee::PromptRole::Referee,
        )
        .unwrap();
        assert!(prompt.contains("polynomial $F_{3,b}(q)$ is unimodal"));
        assert!(prompt.contains(&format!("zanello#{ctx_slug}")));
        assert!(prompt.contains("Throughout Section 2, $a, b, c, d$ are positive integers"));
        assert!(prompt.contains("$F_{a,b}(q)$ in Zanello 2017"));
        assert!(!prompt.contains("Standing Notation 1.0"));
        assert!(!prompt.contains("Unimodality for a = 4"));
        assert!(!prompt.contains("Extra working note"));

        // 2. Flagging the SRC excerpt `suspect = true` pauses `our-a4` from Frontier WITHOUT churning Merkle hash!
        crate::library::set_excerpt_suspect(dir.path(), "zanello", &ex_slug, true).unwrap();
        let ws2 = Workspace::load(dir.path()).unwrap();
        let ev2 = evaluate_workspace(&ws2);
        let st2 = ev2.card("t1", "our-a4").unwrap();
        assert_eq!(st2.merkle_hash, h_before);
        assert!(st2.has_suspect_taint());
        assert!(
            compute_next_frontier(&ws2, &ev2, Some("t1")).is_empty(),
            "suspect SRC excerpt must pause citing claim from Frontier"
        );
        let s2 = compute_signoff_queue(&ws2, &ev2, Some("t1"));
        assert_eq!(s2.len(), 1);
        assert!(s2[0].is_suspect);
        assert_eq!(
            s2[0].suspect_excerpts,
            vec![("zanello".to_string(), ex_slug.clone())]
        );

        // 3. Clearing suspect + verifying all excerpts on zanello leaves `our-a4` clean of taints & unblocked!
        crate::library::set_excerpt_suspect(dir.path(), "zanello", &ex_slug, false).unwrap();
        let (n_ver, _) = crate::library::verify_all_source_excerpts(dir.path(), "zanello").unwrap();
        assert_eq!(n_ver, 1);
        let ws3 = Workspace::load(dir.path()).unwrap();
        let ev3 = evaluate_workspace(&ws3);
        assert!(ev3.card("t1", "our-a4").unwrap().taints.is_empty());
        assert_eq!(compute_signoff_queue(&ws3, &ev3, Some("t1")).len(), 0);
        assert_eq!(compute_next_frontier(&ws3, &ev3, Some("t1")).len(), 1);

        // 4. Statement lock breaks if `kind` is mutated from `claim` to `definition`!
        lock_card_statement(&ws3, "t1", "our-a4", false).unwrap();
        let raw_card = fs::read_to_string(dir.path().join("threads/t1/cards/our-a4.md")).unwrap();
        fs::write(
            dir.path().join("threads/t1/cards/our-a4.md"),
            raw_card.replacen("+++\n", "+++\nkind = \"definition\"\n", 1),
        )
        .unwrap();
        let ws4 = Workspace::load(dir.path()).unwrap();
        let ev4 = evaluate_workspace(&ws4);
        assert!(
            ev4.card("t1", "our-a4").unwrap().statement_lock_broken,
            "mutating kind on a locked claim must break the statement lock"
        );
        // Restore card & unlock
        fs::write(dir.path().join("threads/t1/cards/our-a4.md"), raw_card).unwrap();
        lock_card_statement(&Workspace::load(dir.path()).unwrap(), "t1", "our-a4", true).unwrap();

        // 5. Broken DEF (missing excerpt) emits `FrontierReason::Broken` instead of deadlocking `next`!
        create_card(
            dir.path(),
            "t1",
            "broken-def",
            "Broken Definition",
            CardKind::Definition,
        )
        .unwrap();
        fs::write(
            dir.path().join("threads/t1/cards/broken-def.md"),
            "+++\ntitle = \"Broken Definition\"\nkind = \"definition\"\nsources = [\"zanello#does-not-exist\"]\n+++\n\n## Definition\n\nSetup.\n",
        )
        .unwrap();
        let ws5 = Workspace::load(dir.path()).unwrap();
        let ev5 = evaluate_workspace(&ws5);
        let f5 = compute_next_frontier(&ws5, &ev5, Some("t1"));
        assert!(
            f5.iter()
                .any(|i| i.card == "broken-def" && i.reason == FrontierReason::Broken),
            "broken DEF must surface in Frontier, got {f5:?}"
        );

        // 6. Legacy `kind = "reference"` card produces an actionable parse error pointing to `library/excerpts/`
        let ref_err = crate::workspace::parse_claim_file(
            "+++\ntitle = \"Old Ref\"\nkind = \"reference\"\n+++\n\n## Statement\n\nX.\n",
        )
        .unwrap_err();
        assert!(
            ref_err.to_string().contains("library/excerpts/"),
            "expected actionable migration error, got {ref_err}"
        );

        // 7. Unwaived open referee gap on HumanVerified card is `TaintCategory::Structural` (never HumanSignoff!)
        let mut ev_gap = EvidenceFile::default();
        let h_a4 = ev3.card("t1", "our-a4").unwrap().merkle_hash.clone();
        ev_gap.record_referee_pass(RefereeRecord {
            verdict: RefereeVerdict::Gap,
            claim_hash: h_a4.clone(),
            reviewer: "blind-ref".into(),
            driver: None,
            model: None,
            model_family: None,
            effort: None,
            notes: "Gaps: missing edge case.".into(),
            recorded_at: Utc::now(),
            check_file_hashes: BTreeMap::new(),
            unanchored_quote: false,
            proof_audit: None,
            check_audit: None,
            excerpt_coverage: None,
            eval_runs: Vec::new(),
            provenance: None,
        });
        ev_gap.human_signoff = Some(HumanSignoff {
            claim_hash: h_a4,
            note: "override without waiving".into(),
            signed_at: Utc::now(),
            signed_by: None,
            had_override_warnings: vec![],
            waived_referee_gap_hash: None,
            waived_referee_gap_hashes: Vec::new(),
        });
        ws3.save_evidence("t1", "our-a4", &ev_gap).unwrap();
        let ws6 = Workspace::load(dir.path()).unwrap();
        let ev6 = evaluate_workspace(&ws6);
        let st6 = ev6.card("t1", "our-a4").unwrap();
        assert!(
            st6.taint_entries
                .iter()
                .any(|t| t.category == TaintCategory::Structural
                    && t.message == "open referee gap on current hash"),
            "open referee gap must be Structural, got {:?}",
            st6.taint_entries
        );
        assert_eq!(st6.direct_human_signoff_count(), 0);
    }

    #[test]
    fn referee_abstain_excludes_frontier_surfaces_in_signoff_and_blocks_empty_human_note() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "demo", "t1", VerificationMode::Informal).unwrap();
        fs::write(
            root.join("threads/t1/cards/lem1.md"),
            "+++\ntitle = \"Hard Lemma\"\n+++\n\n## Statement\n\nStatement 1.\n\n## Proof\n\nLong proof.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/lem2.md"),
            "+++\ntitle = \"Downstream\"\ndeps = [\"lem1\"]\n+++\n\n## Statement\n\nStatement 2.\n\n## Proof\n\nUses lem1.\n",
        )
        .unwrap();

        let ws0 = Workspace::load(root).unwrap();
        let h1 = evaluate_workspace(&ws0)
            .card("t1", "lem1")
            .unwrap()
            .merkle_hash
            .clone();
        let mut ev = EvidenceFile::default();
        ev.record_referee_pass(RefereeRecord {
            verdict: RefereeVerdict::Abstain,
            claim_hash: h1.clone(),
            reviewer: "driver:claude-code".into(),
            driver: Some("claude-code".into()),
            model: None,
            model_family: Some("anthropic".into()),
            effort: None,
            notes: "Abstain reason: Requires external Magma computation.".into(),
            recorded_at: Utc::now(),
            check_file_hashes: BTreeMap::new(),
            unanchored_quote: false,
            proof_audit: None,
            check_audit: None,
            excerpt_coverage: None,
            eval_runs: Vec::new(),
            provenance: None,
        });
        ws0.save_evidence("t1", "lem1", &ev).unwrap();

        let ws1 = Workspace::load(root).unwrap();
        let eval1 = evaluate_workspace(&ws1);
        assert_eq!(
            eval1.card("t1", "lem1").unwrap().state,
            EpistemicState::RefereeAbstain
        );
        // Excluded from agent Frontier (prevents Swarm/cook churn)
        let frontier = compute_next_frontier(&ws1, &eval1, Some("t1"));
        assert!(
            frontier.is_empty(),
            "abstained root and its blocked downstream must stay out of agent frontier: {frontier:?}"
        );
        // Surfaced in human sign-off queue with dependent_count = 1
        let signoff = compute_signoff_queue(&ws1, &eval1, Some("t1"));
        assert_eq!(signoff.len(), 1);
        assert_eq!(signoff[0].card, "lem1");
        assert!(signoff[0].is_abstained);
        assert_eq!(signoff[0].dependent_count, 1);
        assert_eq!(
            signoff[0].abstain_reason.as_deref(),
            Some("Requires external Magma computation.")
        );

        // Defense-in-depth: empty-note human sign-off on ABSTAIN receives Structural taint.
        ev.human_signoff = Some(HumanSignoff {
            claim_hash: h1,
            note: String::new(),
            signed_at: Utc::now(),
            signed_by: None,
            had_override_warnings: Vec::new(),
            waived_referee_gap_hash: None,
            waived_referee_gap_hashes: Vec::new(),
        });
        ws1.save_evidence("t1", "lem1", &ev).unwrap();
        let ws2 = Workspace::load(root).unwrap();
        let st2 = evaluate_workspace(&ws2).card("t1", "lem1").unwrap().clone();
        assert!(!st2.is_clean_green);
        assert!(st2.taint_entries.iter().any(|t| {
            t.category == TaintCategory::Structural
                && t.message == "referee abstained (sign-off note required)"
        }));
    }

    #[test]
    fn scoped_proof_file_fragment_hashes_independently_and_taints_missing_label() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "pf-merkle", "t1", VerificationMode::Informal).unwrap();
        fs::create_dir_all(root.join("threads/t1/notes")).unwrap();
        let tex = concat!(
            "\\newcommand{\\Used}{\\mathbb{Q}}\n",
            "\\newcommand{\\Other}{\\mathbb{C}}\n",
            "\\begin{document}\n",
            "\\begin{theorem}\\label{thm:a}Over $\\Used$, $x=x$.\\end{theorem}\n",
            "\\begin{proof}Reflexivity over $\\Used$.\\end{proof}\n",
            "\\begin{theorem}\\label{thm:b}Over $\\Other$, $y=y$.\\end{theorem}\n",
            "\\begin{proof}Reflexivity over $\\Other$.\\end{proof}\n",
            "\\end{document}\n",
        );
        fs::write(root.join("threads/t1/notes/paper.tex"), tex).unwrap();
        fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Card A\"\nproof_file = \"notes/paper.tex#thm:a\"\n+++\n\n## Statement\n\nStatement A.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/c-missing.md"),
            "+++\ntitle = \"Missing Label\"\nproof_file = \"notes/paper.tex#thm:nope\"\n+++\n\n## Statement\n\nStatement missing.\n",
        )
        .unwrap();

        let ws1 = Workspace::load(root).unwrap();
        let eval1 = evaluate_workspace(&ws1);
        let h_a1 = eval1.card("t1", "c1").unwrap().merkle_hash.clone();
        let st_missing = eval1.card("t1", "c-missing").unwrap();
        assert!(
            st_missing
                .taint_entries
                .iter()
                .any(|t| t.category == TaintCategory::Structural
                    && t.direct
                    && t.message.contains("thm:nope")),
            "missing proof_file label must attach direct Structural taint, got: {:?}",
            st_missing.taint_entries
        );

        // Editing sibling thm:b AND unrelated macro \Other must NOT change c1's Merkle hash!
        let tex2 = tex
            .replace("\\mathbb{C}", "\\mathbb{R}")
            .replace("Reflexivity over $\\Other$.", "Rewritten sibling proof.");
        fs::write(root.join("threads/t1/notes/paper.tex"), &tex2).unwrap();
        let ws2 = Workspace::load(root).unwrap();
        let h_a2 = evaluate_workspace(&ws2)
            .card("t1", "c1")
            .unwrap()
            .merkle_hash
            .clone();
        assert_eq!(h_a1, h_a2);

        // Editing referenced macro \Used MUST change c1's Merkle hash!
        let tex3 = tex2.replace("\\mathbb{Q}", "\\mathbb{F}_p");
        fs::write(root.join("threads/t1/notes/paper.tex"), &tex3).unwrap();
        let ws3 = Workspace::load(root).unwrap();
        let h_a3 = evaluate_workspace(&ws3)
            .card("t1", "c1")
            .unwrap()
            .merkle_hash
            .clone();
        assert_ne!(h_a1, h_a3);
    }

    #[test]
    fn inactive_upstream_dep_taints_active_card_and_surfaces_in_next_frontier() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "inact-dag", "t1", VerificationMode::Informal).unwrap();
        fs::write(
            root.join("threads/t1/cards/base.md"),
            "+++\ntitle = \"Base Lemma\"\nlifecycle = \"parked\"\n+++\n\n## Statement\n\nBase statement.\n\n## Proof\n\nBase proof.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/top.md"),
            "+++\ntitle = \"Top Claim\"\ndeps = [\"base\"]\n+++\n\n## Statement\n\nTop statement.\n\n## Proof\n\nBy base.\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("threads/t1/checks")).unwrap();
        let chk_path = root.join("threads/t1/checks/s1.py");
        fs::write(&chk_path, "assert True\n").unwrap();
        fs::write(
            root.join("threads/t1/cards/standalone.md"),
            "+++\ntitle = \"Standalone Claim\"\n[[checks]]\nid = \"s1\"\nkind = \"falsification\"\npath = \"checks/s1.py\"\n+++\n\n## Statement\n\nFor all $n \\ge 1$, $n+1 > n$.\n\n## Proof\n\nSubtract $n$ from both sides to get $1 > 0$.\n",
        )
        .unwrap();

        let ws0 = Workspace::load(root).unwrap();
        let ev0 = evaluate_workspace(&ws0);
        // Put `standalone` into `NeedsReferee` via a current passing check receipt.
        let mut st_ev = EvidenceFile::default();
        let st_h = ev0.card("t1", "standalone").unwrap().merkle_hash.clone();
        let f_h = sha256_file(&chk_path).unwrap();
        st_ev.checks.insert(
            "s1".into(),
            CheckReceipt {
                check_id: "s1".into(),
                kind: CheckKind::Falsification,
                claim_hash: st_h,
                file_hash: f_h,
                passed: true,
                exit_code: 0,
                duration_ms: 1,
                ran_at: Utc::now(),
                stdout_tail: String::new(),
                stderr_tail: String::new(),
                lean_axioms: None,
                lean_signature: None,
                lean_import_hashes: BTreeMap::new(),
                spec_hash: None,
                failure_kind: None,
            },
        );
        ws0.save_evidence("t1", "standalone", &st_ev).unwrap();

        let ws = Workspace::load(root).unwrap();
        let eval = evaluate_workspace(&ws);

        // Inactive upstream dep attaches non-direct Structural taint without polluting diagnostics.
        assert!(
            eval.diagnostics.is_empty(),
            "inactive dep should not emit workspace diagnostics: {:?}",
            eval.diagnostics
        );
        let st_top = eval.card("t1", "top").unwrap();
        assert!(
            st_top.taint_entries.iter().any(|t| {
                t.category == TaintCategory::Structural
                    && !t.direct
                    && t.origin.as_deref() == Some("t1/base")
                    && t.message.contains("parked")
            }),
            "expected Structural taint for parked upstream dep, got {:?}",
            st_top.taint_entries
        );
        assert!(!st_top.is_clean_green);

        // Open upstream deps treats parked dep as unsettled.
        let open_up = compute_open_upstream_deps(&ws, &eval, "t1", "top");
        assert!(
            open_up.iter().any(|k| k == "base" || k == "t1/base"),
            "expected parked upstream dep in open_upstream_deps: {open_up:?}"
        );

        // Frontier surfaces a Broken item for `top` (no silent deadlock) and fixes `prompt referee` hint.
        let frontier = compute_next_frontier(&ws, &eval, Some("t1"));
        let broken_top = frontier
            .iter()
            .find(|item| item.card == "top")
            .expect("active card depending on parked dep must appear in next frontier");
        assert_eq!(broken_top.reason, FrontierReason::Broken);
        assert!(broken_top.detail.contains("parked"));

        let standalone_item = frontier
            .iter()
            .find(|item| item.card == "standalone")
            .expect("standalone claim should be in next frontier");
        assert!(
            standalone_item
                .suggested_action
                .contains("autocrank prompt referee"),
            "expected `autocrank prompt referee` command hint, got: {}",
            standalone_item.suggested_action
        );
        assert!(
            !standalone_item
                .suggested_action
                .contains("autocrank referee prompt")
        );
    }

    #[test]
    fn external_ref_epistemic_semantics_merkle_stability_and_source_kind_compat() {
        // 1. Forward-compatible SourceKind deserialization
        #[derive(serde::Deserialize)]
        struct KindProbe {
            kind: SourceKind,
        }
        let parsed: KindProbe = toml::from_str("kind = \"future_venue\"").unwrap();
        assert_eq!(parsed.kind, SourceKind::Reference);

        // 2. Workspace with an ExternalRef textbook + bare citer + excerpt-pinned citer
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "extref-test", "t1", VerificationMode::Informal).unwrap();

        let (book_id, _) = crate::library::add_reference_source(
            root,
            &crate::library::ManualSourceOpts {
                id: Some("hartshorne"),
                kind: SourceKind::Book,
                citation: "R. Hartshorne, Algebraic Geometry (1977)",
                doi: Some("10.1007/978-1-4757-3849-0"),
                url: None,
                identifier: None,
                ref_note: None,
                bibtex: None,
                unrefereed: false,
                transcript: None,
            },
        )
        .unwrap();
        assert_eq!(book_id, "hartshorne");

        let (ex_slug, _) = crate::library::create_excerpt_with_meta(
            root,
            "hartshorne",
            "Theorem II.5.1",
            crate::library::CreateExcerptOpts {
                pages: Some("112"),
                page_start: Some(112),
                locator: Some("§II.5, p. 112"),
                body: Some("For a Noetherian scheme $X$, $\\widetilde{M}$ is coherent."),
                ..Default::default()
            },
        )
        .unwrap();

        fs::write(
            root.join("threads/t1/cards/bare.md"),
            "+++\ntitle = \"Bare Citer\"\nsources = [\"hartshorne\"]\n+++\n\n## Statement\n\nStatement.\n\n## Proof\n\nProof.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/pinned.md"),
            format!(
                "+++\ntitle = \"Pinned Citer\"\nsources = [\"hartshorne#{ex_slug}\"]\n+++\n\n## Statement\n\nStatement.\n\n## Proof\n\nProof.\n"
            ),
        )
        .unwrap();

        // Bare citation -> HumanSignoff taint; excerpt-pinned draft -> ExternalSource taint
        let ws0 = Workspace::load(root).unwrap();
        let eval0 = evaluate_workspace(&ws0);
        let bare0 = eval0.card("t1", "bare").unwrap();
        assert!(
            bare0
                .taint_entries
                .iter()
                .any(|t| t.category == TaintCategory::HumanSignoff),
            "bare ExternalRef citation must require HumanSignoff: {:?}",
            bare0.taint_entries
        );
        let pinned0 = eval0.card("t1", "pinned").unwrap();
        assert!(
            pinned0
                .taint_entries
                .iter()
                .any(|t| t.category == TaintCategory::HumanSignoff)
        );
        assert!(!pinned0.is_clean_green);

        // Verify the excerpt -> ExternalRef clears completely (just like LocalPdf)
        let ex_verbatim = "For a Noetherian scheme $X$, $\\widetilde{M}$ is coherent.";
        crate::library::write_excerpt_verify_receipt(
            root,
            "hartshorne",
            &ex_slug,
            ex_verbatim,
            ExcerptVerifyMethod::HumanVerified,
            None,
        )
        .unwrap();
        let ex_path = root.join(format!("library/excerpts/hartshorne/{ex_slug}.md"));
        let ex_raw = fs::read_to_string(&ex_path).unwrap();
        fs::write(
            &ex_path,
            ex_raw.replace("status = \"draft\"", "status = \"verified\""),
        )
        .unwrap();

        // Record referee PASS on pinned card under ExternalRef
        let ws1 = Workspace::load(root).unwrap();
        let eval1 = evaluate_workspace(&ws1);
        let pinned1 = eval1.card("t1", "pinned").unwrap();
        let bare1_hash = eval1.card("t1", "bare").unwrap().merkle_hash.clone();
        let pinned1_hash = pinned1.merkle_hash.clone();
        assert!(
            !pinned1
                .taint_entries
                .iter()
                .any(|t| t.category == TaintCategory::Caveat
                    || t.category == TaintCategory::HumanSignoff),
            "verified excerpt on ExternalRef must clear source taint: {:?}",
            pinned1.taint_entries
        );

        let mut ev = ws1.load_evidence("t1", "pinned");
        ev.referee = Some(RefereeRecord {
            verdict: RefereeVerdict::Pass,
            claim_hash: pinned1_hash.clone(),
            reviewer: "blind-ref".into(),
            driver: None,
            model: None,
            model_family: None,
            effort: None,
            notes: "Clean.".into(),
            recorded_at: Utc::now(),
            check_file_hashes: BTreeMap::new(),
            unanchored_quote: false,
            proof_audit: None,
            check_audit: None,
            excerpt_coverage: None,
            eval_runs: Vec::new(),
            provenance: None,
        });
        ev.human_signoff = Some(HumanSignoff {
            claim_hash: pinned1_hash.clone(),
            note: "Checked against Hartshorne.".into(),
            signed_by: None,
            signed_at: Utc::now(),
            had_override_warnings: vec![],
            waived_referee_gap_hash: None,
            waived_referee_gap_hashes: Vec::new(),
        });
        ws1.save_evidence("t1", "pinned", &ev).unwrap();
        let ws1b = Workspace::load(root).unwrap();
        let st1b = evaluate_workspace(&ws1b)
            .card("t1", "pinned")
            .unwrap()
            .clone();
        assert!(st1b.is_clean_green, "expected clean green, got {st1b:?}");

        // 3. Upgrading ExternalRef -> LocalPdf (as when attaching a born-digital PDF later)
        // keeps excerpt-pinned merkle_hash identical so existing checks/referee PASS/signoff do NOT stale!
        let idx_path = root.join("library/index.toml");
        let idx_raw = fs::read_to_string(&idx_path).unwrap();
        assert!(idx_raw.contains("provenance = \"external_ref\""));
        fs::write(
            &idx_path,
            idx_raw.replace(
                "provenance = \"external_ref\"",
                "provenance = \"local_pdf\"",
            ),
        )
        .unwrap();

        let ws2 = Workspace::load(root).unwrap();
        let eval2 = evaluate_workspace(&ws2);
        let pinned2 = eval2.card("t1", "pinned").unwrap();
        assert_eq!(
            pinned2.merkle_hash, pinned1_hash,
            "upgrading ExternalRef -> LocalPdf must keep excerpt-pinned merkle_hash stable"
        );
        assert!(
            pinned2.is_clean_green,
            "existing referee PASS + human signoff must not stale on ExternalRef -> LocalPdf"
        );
        let bare2 = eval2.card("t1", "bare").unwrap();
        assert_ne!(
            bare2.merkle_hash, bare1_hash,
            "bare source citation still hashes raw provenance"
        );
    }

    #[test]
    fn corrupt_evidence_fails_closed_in_evaluation_cookability_and_strict_writes() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "corrupt-ev", "t1", VerificationMode::Hybrid).unwrap();
        create_card(root, "t1", "c1", "Claim 1", CardKind::Claim).unwrap();

        let ev_path = root.join(".evidence/t1/c1.json");
        fs::create_dir_all(ev_path.parent().unwrap()).unwrap();
        let bad_bytes = "{ \"locked_statement_hash\": CORRUPT_JSON ";
        fs::write(&ev_path, bad_bytes).unwrap();

        let ws = Workspace::load(root).unwrap();
        assert!(ws.threads["t1"].invalid_evidence.contains_key("c1"));

        let eval = evaluate_workspace(&ws);
        let st = eval.card("t1", "c1").unwrap();
        assert!(!st.is_clean_green);
        assert_eq!(st.tone, BadgeTone::Error);
        assert!(
            st.label.contains("corrupt receipt"),
            "expected corrupt receipt badge, got `{}`",
            st.label
        );
        assert!(
            st.taints
                .iter()
                .any(|t| t.starts_with("corrupt evidence receipt:")),
            "expected corrupt evidence taint, got {:?}",
            st.taints
        );
        assert!(check_card_cookable(&ws, &eval, "t1", "c1").is_err());

        // Strict write paths must refuse to overwrite corrupt JSON on disk.
        assert!(crate::workspace_ops::lock_card_statement(&ws, "t1", "c1", false).is_err());
        assert!(
            crate::referee::record_manual_referee_pass(
                &ws,
                "t1",
                "c1",
                RefereeVerdict::Pass,
                "manual".into(),
                "ok".into(),
            )
            .is_err()
        );
        assert_eq!(
            fs::read_to_string(&ev_path).unwrap(),
            bad_bytes,
            "corrupt evidence bytes must remain untouched on disk"
        );
    }

    #[test]
    fn current_receipts_take_precedence_over_stale_records() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "stale-prec", "t1", VerificationMode::Informal).unwrap();
        create_card(root, "t1", "c1", "Claim 1", CardKind::Claim).unwrap();
        let ws0 = Workspace::load(root).unwrap();
        let eval0 = evaluate_workspace(&ws0);
        let h_cur = eval0.card("t1", "c1").unwrap().merkle_hash.clone();
        let h_old = "0000000000000000000000000000000000000000000000000000000000000000".to_string();

        let mk_ref = |verdict: RefereeVerdict, hash: &str| RefereeRecord {
            verdict,
            claim_hash: hash.into(),
            reviewer: "ref".into(),
            driver: Some("d".into()),
            model: None,
            model_family: None,
            effort: None,
            recorded_at: Utc::now(),
            notes: "note".into(),
            check_file_hashes: BTreeMap::new(),
            unanchored_quote: false,
            proof_audit: None,
            check_audit: None,
            excerpt_coverage: None,
            eval_runs: Vec::new(),
            provenance: None,
        };
        let mk_human = |hash: &str| HumanSignoff {
            claim_hash: hash.into(),
            note: "checked".into(),
            signed_at: Utc::now(),
            signed_by: None,
            had_override_warnings: Vec::new(),
            waived_referee_gap_hash: None,
            waived_referee_gap_hashes: Vec::new(),
        };

        // 1. Stale human_signoff + current referee PASS -> RefereedPass (human_stale stays true)
        ws0.save_evidence(
            "t1",
            "c1",
            &EvidenceFile {
                human_signoff: Some(mk_human(&h_old)),
                referee: Some(mk_ref(RefereeVerdict::Pass, &h_cur)),
                ..Default::default()
            },
        )
        .unwrap();
        let ws1 = Workspace::load(root).unwrap();
        let eval1 = evaluate_workspace(&ws1);
        let st1 = eval1.card("t1", "c1").unwrap();
        assert_eq!(st1.state, EpistemicState::RefereedPass);
        assert!(st1.human_stale);

        // 2. Stale human_signoff + current referee GAP -> RefereeGap
        ws0.save_evidence(
            "t1",
            "c1",
            &EvidenceFile {
                human_signoff: Some(mk_human(&h_old)),
                referee: Some(mk_ref(RefereeVerdict::Gap, &h_cur)),
                ..Default::default()
            },
        )
        .unwrap();
        let ws2 = Workspace::load(root).unwrap();
        let st2 = evaluate_workspace(&ws2).card("t1", "c1").unwrap().clone();
        assert_eq!(st2.state, EpistemicState::RefereeGap);

        // 3. Stale human_signoff + current referee ABSTAIN -> RefereeAbstain
        ws0.save_evidence(
            "t1",
            "c1",
            &EvidenceFile {
                human_signoff: Some(mk_human(&h_old)),
                referee: Some(mk_ref(RefereeVerdict::Abstain, &h_cur)),
                ..Default::default()
            },
        )
        .unwrap();
        let ws3 = Workspace::load(root).unwrap();
        let st3 = evaluate_workspace(&ws3).card("t1", "c1").unwrap().clone();
        assert_eq!(st3.state, EpistemicState::RefereeAbstain);

        // 4. Stale referee + current human_signoff -> HumanVerified
        ws0.save_evidence(
            "t1",
            "c1",
            &EvidenceFile {
                human_signoff: Some(mk_human(&h_cur)),
                referee: Some(mk_ref(RefereeVerdict::Pass, &h_old)),
                ..Default::default()
            },
        )
        .unwrap();
        let ws4 = Workspace::load(root).unwrap();
        let st4 = evaluate_workspace(&ws4).card("t1", "c1").unwrap().clone();
        assert_eq!(st4.state, EpistemicState::HumanVerified);
        assert!(st4.referee_stale);

        // 5. Stale human_signoff + passing check only (no current referee) -> Stale
        let mut checks = BTreeMap::new();
        checks.insert(
            "chk".into(),
            CheckReceipt {
                check_id: "chk".into(),
                kind: CheckKind::Falsification,
                claim_hash: h_cur.clone(),
                file_hash: "f".into(),
                passed: true,
                exit_code: 0,
                duration_ms: 1,
                stdout_tail: String::new(),
                stderr_tail: String::new(),
                lean_axioms: None,
                lean_signature: None,
                ran_at: Utc::now(),
                lean_import_hashes: BTreeMap::new(),
                spec_hash: None,
                failure_kind: None,
            },
        );
        ws0.save_evidence(
            "t1",
            "c1",
            &EvidenceFile {
                human_signoff: Some(mk_human(&h_old)),
                checks,
                ..Default::default()
            },
        )
        .unwrap();
        let ws5 = Workspace::load(root).unwrap();
        let st5 = evaluate_workspace(&ws5).card("t1", "c1").unwrap().clone();
        assert_eq!(st5.state, EpistemicState::Stale);
    }

    #[test]
    fn check_receipt_validation_blocks_kind_forgery_spec_drift_and_duplicate_ids() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "chk-bind", "t1", VerificationMode::Formal).unwrap();
        fs::create_dir_all(root.join("threads/t1/formal")).unwrap();
        fs::write(
            root.join("threads/t1/formal/Thm.lean"),
            "theorem Thm.main : True := trivial\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/c1.md"),
            r#"+++
title = "Formal Claim"

[[checks]]
id = "lean_thm"
kind = "formal_proof"
path = "formal/Thm.lean"
target = "Thm.main"
+++

## Statement

True holds.

## Proof

Formal.
"#,
        )
        .unwrap();

        let ws0 = Workspace::load(root).unwrap();
        let eval0 = evaluate_workspace(&ws0);
        let h0 = eval0.card("t1", "c1").unwrap().merkle_hash.clone();
        let spec0 = ws0.threads["t1"].claims["c1"].frontmatter.checks[0].clone();
        let fhash =
            crate::lean::compute_check_file_hash(root, &ws0.threads["t1"].dir, &spec0).unwrap();

        // 1. A passing Sanity receipt sharing check_id/file_hash MUST NOT forge FormalProved!
        let mut checks = BTreeMap::new();
        checks.insert(
            "lean_thm".into(),
            CheckReceipt {
                check_id: "lean_thm".into(),
                kind: CheckKind::Sanity,
                claim_hash: h0.clone(),
                file_hash: fhash.clone(),
                passed: true,
                exit_code: 0,
                duration_ms: 1,
                stdout_tail: String::new(),
                stderr_tail: String::new(),
                lean_axioms: None,
                lean_signature: None,
                ran_at: Utc::now(),
                lean_import_hashes: BTreeMap::new(),
                spec_hash: None,
                failure_kind: None,
            },
        );
        ws0.save_evidence(
            "t1",
            "c1",
            &EvidenceFile {
                checks,
                referee: Some(RefereeRecord {
                    verdict: RefereeVerdict::Pass,
                    claim_hash: h0.clone(),
                    reviewer: "ref".into(),
                    driver: Some("d".into()),
                    model: None,
                    model_family: None,
                    effort: None,
                    recorded_at: Utc::now(),
                    notes: "ok".into(),
                    check_file_hashes: BTreeMap::new(),
                    unanchored_quote: false,
                    proof_audit: None,
                    check_audit: None,
                    excerpt_coverage: None,
                    eval_runs: Vec::new(),
                    provenance: None,
                }),
                ..Default::default()
            },
        )
        .unwrap();
        let ws1 = Workspace::load(root).unwrap();
        let st1 = evaluate_workspace(&ws1).card("t1", "c1").unwrap().clone();
        assert!(!st1.has_passed_formal);
        assert_ne!(st1.state, EpistemicState::FormalProved);

        // 2. A FormalProof receipt with matching spec_hash + standard axioms passes; changing target stales it!
        let mut checks_ok = BTreeMap::new();
        checks_ok.insert(
            "lean_thm".into(),
            CheckReceipt {
                check_id: "lean_thm".into(),
                kind: CheckKind::FormalProof,
                claim_hash: h0.clone(),
                file_hash: fhash,
                passed: true,
                exit_code: 0,
                duration_ms: 1,
                stdout_tail: String::new(),
                stderr_tail: String::new(),
                lean_axioms: Some(vec!["propext".into()]),
                lean_signature: Some("@Thm.main : True".into()),
                ran_at: Utc::now(),
                lean_import_hashes: BTreeMap::new(),
                spec_hash: Some(spec0.spec_hash()),
                failure_kind: None,
            },
        );
        ws0.save_evidence(
            "t1",
            "c1",
            &EvidenceFile {
                checks: checks_ok,
                referee: Some(RefereeRecord {
                    verdict: RefereeVerdict::Pass,
                    claim_hash: h0,
                    reviewer: "ref".into(),
                    driver: Some("d".into()),
                    model: None,
                    model_family: None,
                    effort: None,
                    recorded_at: Utc::now(),
                    notes: "ok".into(),
                    check_file_hashes: BTreeMap::new(),
                    unanchored_quote: false,
                    proof_audit: None,
                    check_audit: None,
                    excerpt_coverage: None,
                    eval_runs: Vec::new(),
                    provenance: None,
                }),
                ..Default::default()
            },
        )
        .unwrap();
        let ws2 = Workspace::load(root).unwrap();
        let st2 = evaluate_workspace(&ws2).card("t1", "c1").unwrap().clone();
        assert!(st2.has_passed_formal);
        assert_eq!(st2.state, EpistemicState::FormalProved);

        // Changing `fresh_checker = true` changes `spec_hash` and stales the receipt.
        let mut modified_spec = spec0.clone();
        modified_spec.fresh_checker = true;
        assert!(!is_check_receipt_valid_for_spec(
            &modified_spec,
            &ws2.threads["t1"].evidence["c1"].checks["lean_thm"]
        ));

        // 3. Duplicate check IDs taint the card and never credit passing formal_proof.
        fs::write(
            root.join("threads/t1/cards/c1.md"),
            r#"+++
title = "Formal Claim"

[[checks]]
id = "lean_thm"
kind = "formal_proof"
path = "formal/Thm.lean"
target = "Thm.main"

[[checks]]
id = "lean_thm"
kind = "sanity"
path = "formal/Thm.lean"
+++

## Statement

True holds.

## Proof

Formal.
"#,
        )
        .unwrap();
        let ws3 = Workspace::load(root).unwrap();
        let st3 = evaluate_workspace(&ws3).card("t1", "c1").unwrap().clone();
        assert!(!st3.is_clean_green);
        assert!(!st3.has_passed_formal);
        assert!(st3.taints.iter().any(|t| t.contains("duplicate check id")));
    }

    #[test]
    fn formal_mode_taints_prose_refereed_pass_and_clears_on_formal_proof() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "formal-checks", "formal_t", VerificationMode::Formal).unwrap();
        crate::workspace::create_thread(
            root,
            "down_t",
            "Downstream",
            "Depends on formal_t",
            VerificationMode::Formal,
        )
        .unwrap();

        fs::create_dir_all(root.join("threads/formal_t/formal")).unwrap();
        fs::write(
            root.join("threads/formal_t/formal/Up.lean"),
            "theorem Up.main : True := trivial\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("threads/down_t/formal")).unwrap();
        fs::write(
            root.join("threads/down_t/formal/Down.lean"),
            "theorem Down.main : True := trivial\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/formal_t/cards/up.md"),
            "+++\ntitle = \"Upstream Formal Claim\"\n[[checks]]\nid = \"lean_up\"\nkind = \"formal_proof\"\npath = \"formal/Up.lean\"\ntarget = \"Up.main\"\n+++\n\n## Statement\n\nTrue holds.\n\n## Proof\n\nBy triviality.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/down_t/cards/down.md"),
            "+++\ntitle = \"Downstream Formal Claim\"\ndeps = [\"formal_t/up\"]\n[[checks]]\nid = \"lean_down\"\nkind = \"formal_proof\"\npath = \"formal/Down.lean\"\ntarget = \"Down.main\"\n+++\n\n## Statement\n\nTrue implies True.\n\n## Proof\n\nBy up.\n",
        )
        .unwrap();

        // 1. Prose-only RefereedPass on formal_t/up (no passing formal_proof check yet)
        let ws0 = Workspace::load(root).unwrap();
        let eval0 = evaluate_workspace(&ws0);
        let h_up = eval0.card("formal_t", "up").unwrap().merkle_hash.clone();
        let h_down = eval0.card("down_t", "down").unwrap().merkle_hash.clone();
        let up_spec = ws0.card("formal_t", "up").unwrap().frontmatter.checks[0].clone();
        let down_spec = ws0.card("down_t", "down").unwrap().frontmatter.checks[0].clone();
        let up_lean_hash = sha256_file(&root.join("threads/formal_t/formal/Up.lean")).unwrap();
        let down_lean_hash = sha256_file(&root.join("threads/down_t/formal/Down.lean")).unwrap();

        ws0.save_evidence(
            "formal_t",
            "up",
            &EvidenceFile {
                referee: Some(RefereeRecord {
                    claim_hash: h_up.clone(),
                    verdict: RefereeVerdict::Pass,
                    reviewer: "ref".into(),
                    notes: "Prose passes.".into(),
                    recorded_at: Utc::now(),
                    check_file_hashes: BTreeMap::from([("lean_up".into(), up_lean_hash.clone())]),
                    driver: None,
                    model: None,
                    model_family: None,
                    effort: None,
                    unanchored_quote: false,
                    proof_audit: None,
                    check_audit: None,
                    excerpt_coverage: None,
                    eval_runs: Vec::new(),
                    provenance: None,
                }),
                ..Default::default()
            },
        )
        .unwrap();
        let mut down_checks = BTreeMap::new();
        down_checks.insert(
            "lean_down".into(),
            CheckReceipt {
                check_id: "lean_down".into(),
                kind: CheckKind::FormalProof,
                claim_hash: h_down.clone(),
                file_hash: down_lean_hash.clone(),
                passed: true,
                exit_code: 0,
                duration_ms: 10,
                stdout_tail: String::new(),
                stderr_tail: String::new(),
                lean_axioms: Some(vec!["propext".into()]),
                lean_signature: Some("@Down.main : True".into()),
                ran_at: Utc::now(),
                lean_import_hashes: BTreeMap::new(),
                spec_hash: Some(down_spec.spec_hash()),
                failure_kind: None,
            },
        );
        ws0.save_evidence(
            "down_t",
            "down",
            &EvidenceFile {
                checks: down_checks,
                referee: Some(RefereeRecord {
                    claim_hash: h_down.clone(),
                    verdict: RefereeVerdict::Pass,
                    reviewer: "ref".into(),
                    notes: "Down passes.".into(),
                    recorded_at: Utc::now(),
                    check_file_hashes: BTreeMap::from([("lean_down".into(), down_lean_hash)]),
                    driver: None,
                    model: None,
                    model_family: None,
                    effort: None,
                    unanchored_quote: false,
                    proof_audit: None,
                    check_audit: None,
                    excerpt_coverage: None,
                    eval_runs: Vec::new(),
                    provenance: None,
                }),
                ..Default::default()
            },
        )
        .unwrap();

        let ws1 = Workspace::load(root).unwrap();
        let eval1 = evaluate_workspace(&ws1);
        let st_up = eval1.card("formal_t", "up").unwrap();
        assert_eq!(st_up.state, EpistemicState::RefereedPass);
        assert!(st_up.has_direct_missing_formal());
        assert!(!st_up.is_clean_green);
        assert!(st_up.needs_direct_cook_work());
        assert!(check_card_cookable(&ws1, &eval1, "formal_t", "up").is_ok());

        // Downstream FormalProved card MUST inherit structural taint and NOT be clean green!
        let st_down = eval1.card("down_t", "down").unwrap();
        assert_eq!(st_down.state, EpistemicState::FormalProved);
        assert!(!st_down.is_clean_green);
        assert!(st_down.has_upstream_structural_taint());

        // Frontier still surfaces formal_t/up!
        let fr = compute_next_frontier(&ws1, &eval1, Some("formal_t"));
        assert!(fr.iter().any(|i| i.card == "up"));

        // Passing formal_proof clears MissingFormalCheck and turns down_t/down clean green!
        ws1.update_evidence_strict("formal_t", "up", |ev| {
            ev.checks.insert(
                "lean_up".into(),
                CheckReceipt {
                    check_id: "lean_up".into(),
                    kind: CheckKind::FormalProof,
                    claim_hash: h_up.clone(),
                    file_hash: up_lean_hash,
                    passed: true,
                    exit_code: 0,
                    duration_ms: 10,
                    stdout_tail: String::new(),
                    stderr_tail: String::new(),
                    lean_axioms: Some(vec!["propext".into()]),
                    lean_signature: Some("@Up.main : True".into()),
                    ran_at: Utc::now(),
                    lean_import_hashes: BTreeMap::new(),
                    spec_hash: Some(up_spec.spec_hash()),
                    failure_kind: None,
                },
            );
            Ok(())
        })
        .unwrap();
        let ws2 = Workspace::load(root).unwrap();
        let eval2 = evaluate_workspace(&ws2);
        assert!(eval2.card("formal_t", "up").unwrap().is_clean_green);
        assert!(eval2.card("down_t", "down").unwrap().is_clean_green);
    }

    #[test]
    fn sanity_check_semantics_and_legacy_gap_waiver_restamp() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "sanity-waiver", "formal_t", VerificationMode::Formal).unwrap();
        // 2. CheckKind::Sanity semantics + Definition/Example failure semantics
        fs::write(
            root.join("threads/formal_t/checks/s.sh"),
            "#!/bin/sh\nexit 0\n",
        )
        .unwrap();
        let s_hash = sha256_file(&root.join("threads/formal_t/checks/s.sh")).unwrap();
        fs::write(
            root.join("threads/formal_t/cards/san-claim.md"),
            "+++\ntitle = \"Sanity Claim\"\n[[checks]]\nid = \"s\"\nkind = \"sanity\"\npath = \"checks/s.sh\"\n+++\n\n## Statement\nS.\n\n## Proof\nP.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/formal_t/cards/ex-fail.md"),
            "+++\ntitle = \"Failing Example\"\nkind = \"example\"\n[[checks]]\nid = \"s\"\nkind = \"sanity\"\npath = \"checks/s.sh\"\n+++\n\n## Example\nE.\n",
        )
        .unwrap();
        let ws_s0 = Workspace::load(root).unwrap();
        let eval_s0 = evaluate_workspace(&ws_s0);
        let h_sc = eval_s0
            .card("formal_t", "san-claim")
            .unwrap()
            .merkle_hash
            .clone();
        let h_ex = eval_s0
            .card("formal_t", "ex-fail")
            .unwrap()
            .merkle_hash
            .clone();
        let sc_spec = ws_s0
            .card("formal_t", "san-claim")
            .unwrap()
            .frontmatter
            .checks[0]
            .clone();
        let ex_spec = ws_s0
            .card("formal_t", "ex-fail")
            .unwrap()
            .frontmatter
            .checks[0]
            .clone();

        // Passing sanity leaves Claim Untested (not NeedsReferee)
        ws_s0
            .save_evidence(
                "formal_t",
                "san-claim",
                &EvidenceFile {
                    checks: BTreeMap::from([(
                        "s".into(),
                        CheckReceipt {
                            check_id: "s".into(),
                            kind: CheckKind::Sanity,
                            claim_hash: h_sc.clone(),
                            file_hash: s_hash.clone(),
                            passed: true,
                            exit_code: 0,
                            duration_ms: 1,
                            stdout_tail: String::new(),
                            stderr_tail: String::new(),
                            lean_axioms: None,
                            lean_signature: None,
                            ran_at: Utc::now(),
                            lean_import_hashes: BTreeMap::new(),
                            spec_hash: Some(sc_spec.spec_hash()),
                            failure_kind: None,
                        },
                    )]),
                    ..Default::default()
                },
            )
            .unwrap();
        let ws_s1 = Workspace::load(root).unwrap();
        let eval_s1 = evaluate_workspace(&ws_s1);
        assert_eq!(
            eval_s1.card("formal_t", "san-claim").unwrap().state,
            EpistemicState::Untested
        );

        // Failing sanity sets has_failed_check (without Falsified) & enters FrontierReason::Broken;
        // Failing Example check yields "Example (check failed)".
        ws_s1
            .update_evidence_strict("formal_t", "san-claim", |ev| {
                ev.checks.get_mut("s").unwrap().passed = false;
                ev.checks.get_mut("s").unwrap().exit_code = 1;
                Ok(())
            })
            .unwrap();
        ws_s1
            .save_evidence(
                "formal_t",
                "ex-fail",
                &EvidenceFile {
                    checks: BTreeMap::from([(
                        "s".into(),
                        CheckReceipt {
                            check_id: "s".into(),
                            kind: CheckKind::Sanity,
                            claim_hash: h_ex,
                            file_hash: s_hash,
                            passed: false,
                            exit_code: 1,
                            duration_ms: 1,
                            stdout_tail: String::new(),
                            stderr_tail: String::new(),
                            lean_axioms: None,
                            lean_signature: None,
                            ran_at: Utc::now(),
                            lean_import_hashes: BTreeMap::new(),
                            spec_hash: Some(ex_spec.spec_hash()),
                            failure_kind: None,
                        },
                    )]),
                    ..Default::default()
                },
            )
            .unwrap();
        let ws_s2 = Workspace::load(root).unwrap();
        let eval_s2 = evaluate_workspace(&ws_s2);
        let st_sc = eval_s2.card("formal_t", "san-claim").unwrap();
        assert_eq!(st_sc.state, EpistemicState::Untested);
        assert!(st_sc.has_failed_check);
        assert!(!st_sc.is_clean_green);
        assert!(
            compute_next_frontier(&ws_s2, &eval_s2, Some("formal_t"))
                .iter()
                .any(|f| f.card == "san-claim" && f.reason == FrontierReason::Broken)
        );
        assert_eq!(
            eval_s2.card("formal_t", "ex-fail").unwrap().label,
            "Example (check failed)"
        );

        // 3. restamp_legacy_receipts preserves human GAP waiver when human_signoff already holds canonical hash
        crate::workspace::create_thread(
            root,
            "inf_t",
            "Informal",
            "Legacy waiver",
            VerificationMode::Informal,
        )
        .unwrap();
        fs::write(
            root.join("library/index.toml"),
            "[sources.p1]\ncitation = \"Paper 1\"\nprovenance = \"local_pdf\"\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("library/excerpts/p1")).unwrap();
        fs::write(
            root.join("library/excerpts/p1/e1.md"),
            "+++\ntitle = \"E1\"\nstatus = \"draft\"\n+++\n\nLemma body.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/inf_t/cards/waived.md"),
            "+++\ntitle = \"Waived Claim\"\nsources = [\"p1#e1\"]\n+++\n\n## Statement\nStmt.\n\n## Proof\nProof.\n",
        )
        .unwrap();
        let ws_w0 = Workspace::load(root).unwrap();
        let eval_w0 = evaluate_workspace_with_all_legacy(&ws_w0);
        let st_w0 = eval_w0.card("inf_t", "waived").unwrap();
        let legacy_h = st_w0
            .legacy_merkle_hash
            .clone()
            .expect("draft excerpt produces legacy hash");
        let canon_h = st_w0.merkle_hash.clone();
        let leg_ref = RefereeRecord {
            claim_hash: legacy_h,
            verdict: RefereeVerdict::Gap,
            reviewer: "ref".into(),
            notes: "Minor gap.".into(),
            recorded_at: Utc::now(),
            check_file_hashes: BTreeMap::new(),
            driver: None,
            model: None,
            model_family: None,
            effort: None,
            unanchored_quote: false,
            proof_audit: None,
            check_audit: None,
            excerpt_coverage: None,
            eval_runs: Vec::new(),
            provenance: None,
        };
        let old_fh = leg_ref.finding_hash();
        ws_w0
            .save_evidence(
                "inf_t",
                "waived",
                &EvidenceFile {
                    referee: Some(leg_ref),
                    human_signoff: Some(HumanSignoff {
                        claim_hash: canon_h,
                        note: "Checked gap by hand.".into(),
                        signed_at: Utc::now(),
                        signed_by: None,
                        had_override_warnings: vec!["waived referee gap".into()],
                        waived_referee_gap_hash: Some(old_fh),
                        waived_referee_gap_hashes: Vec::new(),
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        // Verify the excerpt (which calls restamp_legacy_receipts!)
        crate::workspace_ops::set_excerpt_status_and_restamp(
            root,
            "p1",
            "e1",
            ExcerptStatus::Verified,
        )
        .unwrap();
        let ws_w1 = Workspace::load(root).unwrap();
        let eval_w1 = evaluate_workspace(&ws_w1);
        let st_w1 = eval_w1.card("inf_t", "waived").unwrap();
        assert!(
            st_w1.referee_gap_waived,
            "restamp_legacy_receipts must preserve canonical HumanSignoff GAP waiver"
        );
        assert!(st_w1.is_clean_green);
    }

    #[test]
    fn broken_check_lean_audited_excerpt_and_source_path_emit_taints_and_block_green() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "BrokenRefsTest", "t1", VerificationMode::Informal)
            .unwrap();

        fs::write(
            root.join("threads/t1/sources.toml"),
            "[sources.local_missing]\ncitation = \"Local PDF\"\nprovenance = \"local_pdf\"\npath = \"notes/missing.pdf\"\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/checks/ok.lean"),
            "theorem t : True := trivial\n",
        )
        .unwrap();

        let cards = [
            (
                "missing-check",
                "+++\ntitle = \"Missing Check\"\n\n[[checks]]\nid = \"c1\"\nkind = \"falsification\"\nrunner = \"python3\"\npath = \"checks/nope.py\"\n+++\n\n## Statement\nS.\n\n## Proof\nP.\n",
            ),
            (
                "missing-target",
                "+++\ntitle = \"Missing Target\"\n\n[[checks]]\nid = \"lean1\"\nkind = \"formal_proof\"\nrunner = \"lean\"\npath = \"checks/ok.lean\"\n+++\n\n## Statement\nS.\n\n## Proof\nP.\n",
            ),
            (
                "missing-lean-file",
                "+++\ntitle = \"Missing Lean File\"\nlean_file = \"formal/Absent.lean\"\n+++\n\n## Statement\nS.\n\n## Proof\nP.\n",
            ),
            (
                "missing-audited",
                "+++\ntitle = \"Missing Audited\"\naudited_excerpt = \"ghost#thm1\"\n+++\n\n## Statement\nS.\n\n## Proof\nP.\n",
            ),
            (
                "missing-src-path",
                "+++\ntitle = \"Missing Source Path\"\nsources = [\"local_missing\"]\n+++\n\n## Statement\nS.\n\n## Proof\nP.\n",
            ),
            (
                "downstream",
                "+++\ntitle = \"Downstream\"\ndeps = [\"missing-check\"]\n+++\n\n## Statement\nS.\n\n## Proof\nP.\n",
            ),
        ];
        for (slug, body) in &cards {
            fs::write(root.join(format!("threads/t1/cards/{slug}.md")), body).unwrap();
        }

        let ws0 = Workspace::load(root).unwrap();
        let eval0 = evaluate_workspace(&ws0);
        for (slug, _) in &cards {
            let st = eval0.card("t1", slug).unwrap();
            ws0.save_evidence(
                "t1",
                slug,
                &EvidenceFile {
                    human_signoff: Some(HumanSignoff {
                        claim_hash: st.merkle_hash.clone(),
                        note: "signoff".into(),
                        signed_at: Utc::now(),
                        signed_by: None,
                        had_override_warnings: vec![],
                        waived_referee_gap_hash: None,
                        waived_referee_gap_hashes: Vec::new(),
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        }

        let ws = Workspace::load(root).unwrap();
        let eval = evaluate_workspace(&ws);

        for slug in [
            "missing-check",
            "missing-target",
            "missing-lean-file",
            "missing-audited",
            "missing-src-path",
        ] {
            let st = eval.card("t1", slug).unwrap();
            assert!(
                !st.is_clean_green,
                "{slug} with structural diagnostic must never be clean green"
            );
            assert!(
                st.has_direct_broken_ref(),
                "{slug} must carry direct BrokenReference taint; got {:?}",
                st.taint_entries
            );
            assert!(!st.diagnostics.is_empty(), "{slug} must record diagnostic");
        }

        let down = eval.card("t1", "downstream").unwrap();
        assert!(
            !down.is_clean_green,
            "downstream of broken-check card must inherit taint and not be clean green"
        );
        assert!(
            down.taint_entries
                .iter()
                .any(|t| !t.direct && t.category == TaintCategory::Structural),
            "downstream must receive transitive structural taint: {:?}",
            down.taint_entries
        );

        let frontier = compute_next_frontier(&ws, &eval, None);
        assert!(
            frontier
                .iter()
                .any(|f| f.card == "missing-check" && f.reason == FrontierReason::Broken),
            "broken check card must surface in frontier as Broken: {frontier:?}"
        );
    }

    #[test]
    fn tarjan_scc_cycles_dead_end_symmetry_signoff_exclusion_and_modified_check_frontier() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "SccDeadEndTest", "t1", VerificationMode::Informal)
            .unwrap();

        // 1. 15-node cyclic clique completes instantaneously in O(V+E)
        for i in 0..15 {
            let deps: Vec<String> = (0..15)
                .filter(|&j| j != i)
                .map(|j| format!("\"k{j:02}\""))
                .collect();
            fs::write(
                root.join(format!("threads/t1/cards/k{i:02}.md")),
                format!(
                    "+++\ntitle = \"Clique {i}\"\ndeps = [{}]\n+++\n\n## Statement\nS.\n\n## Proof\nP.\n",
                    deps.join(", ")
                ),
            )
            .unwrap();
        }

        // 2. Intersecting cycles: b -> c -> b and b -> a -> c, plus non-cyclic downstream d -> a
        fs::write(
            root.join("threads/t1/cards/a.md"),
            "+++\ntitle = \"A\"\ndeps = [\"c\"]\n+++\n\n## Statement\nA.\n\n## Proof\nP.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/b.md"),
            "+++\ntitle = \"B\"\ndeps = [\"a\", \"c\"]\n+++\n\n## Statement\nB.\n\n## Proof\nP.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/c.md"),
            "+++\ntitle = \"C\"\ndeps = [\"b\"]\n+++\n\n## Statement\nC.\n\n## Proof\nP.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/d.md"),
            "+++\ntitle = \"D\"\ndeps = [\"a\"]\n+++\n\n## Statement\nD.\n\n## Proof\nP.\n",
        )
        .unwrap();

        // 3. Alphabetically symmetric Claim <-> DeadEnd pairs + draft excerpt cited only by DeadEnd
        fs::write(
            root.join("library/index.toml"),
            "[sources.p1]\ncitation = \"Paper 1\"\nprovenance = \"local_pdf\"\n",
        )
        .unwrap();
        fs::create_dir_all(root.join("library/excerpts/p1")).unwrap();
        fs::write(
            root.join("library/excerpts/p1/e1.md"),
            "+++\ntitle = \"E1\"\nstatus = \"draft\"\n+++\n\nTheorem statement.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/a-claim.md"),
            "+++\ntitle = \"A Claim\"\ndeps = [\"d-dead\"]\n+++\n\n## Statement\nS.\n\n## Proof\nP.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/d-dead.md"),
            "+++\ntitle = \"D Dead\"\nkind = \"dead_end\"\ndeps = [\"a-claim\"]\nsources = [\"p1#e1\"]\naudited_excerpt = \"p1#e1\"\n+++\n\n## Approach\nFailed.\n\n## Obstruction\nCounterexample.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/a-dead.md"),
            "+++\ntitle = \"A Dead\"\nkind = \"dead_end\"\ndeps = [\"z-claim\"]\n+++\n\n## Approach\nFailed.\n\n## Obstruction\nCounterexample.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/z-claim.md"),
            "+++\ntitle = \"Z Claim\"\ndeps = [\"a-dead\"]\n+++\n\n## Statement\nS.\n\n## Proof\nP.\n",
        )
        .unwrap();

        // 4. Non-formal check edited after HumanVerified -> stays clean green, enters Frontier as Stale
        fs::write(root.join("threads/t1/checks/c1.sh"), "#!/bin/sh\nexit 0\n").unwrap();
        fs::write(
            root.join("threads/t1/cards/mod-check.md"),
            "+++\ntitle = \"Modified Check\"\n\n[[checks]]\nid = \"c1\"\nkind = \"falsification\"\nrunner = \"sh\"\npath = \"checks/c1.sh\"\n+++\n\n## Statement\nS.\n\n## Proof\nP.\n",
        )
        .unwrap();

        let ws0 = Workspace::load(root).unwrap();
        let eval0 = evaluate_workspace(&ws0);
        let h_mod = eval0.card("t1", "mod-check").unwrap().merkle_hash.clone();
        let old_chk_hash = sha256_file(&root.join("threads/t1/checks/c1.sh")).unwrap();
        let mut ref_hashes = BTreeMap::new();
        ref_hashes.insert("c1".into(), old_chk_hash.clone());
        ws0.save_evidence(
            "t1",
            "mod-check",
            &EvidenceFile {
                checks: BTreeMap::from([(
                    "c1".into(),
                    CheckReceipt {
                        check_id: "c1".into(),
                        kind: CheckKind::Falsification,
                        claim_hash: h_mod.clone(),
                        file_hash: old_chk_hash,
                        passed: true,
                        exit_code: 0,
                        duration_ms: 1,
                        stdout_tail: String::new(),
                        stderr_tail: String::new(),
                        lean_axioms: None,
                        lean_signature: None,
                        ran_at: Utc::now(),
                        lean_import_hashes: BTreeMap::new(),
                        spec_hash: None,
                        failure_kind: None,
                    },
                )]),
                referee: Some(RefereeRecord {
                    claim_hash: h_mod.clone(),
                    verdict: RefereeVerdict::Pass,
                    reviewer: "ref".into(),
                    notes: "ok".into(),
                    recorded_at: Utc::now(),
                    check_file_hashes: ref_hashes,
                    driver: None,
                    model: None,
                    model_family: None,
                    effort: None,
                    unanchored_quote: false,
                    proof_audit: None,
                    check_audit: None,
                    excerpt_coverage: None,
                    eval_runs: Vec::new(),
                    provenance: None,
                }),
                human_signoff: Some(HumanSignoff {
                    claim_hash: h_mod,
                    note: "signed".into(),
                    signed_at: Utc::now(),
                    signed_by: None,
                    had_override_warnings: vec![],
                    waived_referee_gap_hash: None,
                    waived_referee_gap_hashes: Vec::new(),
                }),
                ..Default::default()
            },
        )
        .unwrap();
        // Edit the non-formal check script after referee pass
        fs::write(
            root.join("threads/t1/checks/c1.sh"),
            "#!/bin/sh\n# tweaked\nexit 0\n",
        )
        .unwrap();

        let ws = Workspace::load(root).unwrap();
        let eval = evaluate_workspace(&ws);

        for i in 0..15 {
            let st = eval.card("t1", &format!("k{i:02}")).unwrap();
            assert_eq!(st.state, EpistemicState::Cycle);
            assert_eq!(st.merkle_hash, "0000000");
        }
        for id in ["a", "b", "c"] {
            assert_eq!(
                eval.card("t1", id).unwrap().state,
                EpistemicState::Cycle,
                "intersecting cycle member `{id}` must be Cycle"
            );
        }
        let st_d = eval.card("t1", "d").unwrap();
        assert_ne!(st_d.state, EpistemicState::Cycle);
        assert_ne!(st_d.merkle_hash, "0000000");

        for claim_id in ["a-claim", "z-claim"] {
            let st = eval.card("t1", claim_id).unwrap();
            assert_ne!(st.state, EpistemicState::Cycle);
            assert!(
                st.taint_entries
                    .iter()
                    .any(|t| t.direct && t.kind == TaintKind::DeadDep),
                "{claim_id} must have DeadDep taint symmetrically: {:?}",
                st.taint_entries
            );
            assert!(
                !st.taint_entries
                    .iter()
                    .any(|t| t.kind == TaintKind::DependencyCycle),
                "{claim_id} must NOT have cycle taint: {:?}",
                st.taint_entries
            );
        }
        for dead_id in ["d-dead", "a-dead"] {
            assert_eq!(
                eval.card("t1", dead_id).unwrap().state,
                EpistemicState::DeadEnd
            );
        }

        // DeadEnd citing draft excerpt must NOT appear in human sign-off queue
        let signoff = compute_signoff_queue(&ws, &eval, None);
        assert!(
            !signoff.iter().any(|s| s.card == "d-dead"),
            "DeadEnd card must be excluded from sign-off queue: {signoff:?}"
        );

        // DeadEnd with audited_excerpt must NOT block creating a real audit card without --force
        let from_ex = crate::workspace_ops::create_card_from_excerpt(
            root,
            "t1",
            "p1#e1",
            crate::workspace_ops::FromExcerptOptions {
                explicit_slug: Some("real-audit"),
                ..Default::default()
            },
        );
        assert!(
            from_ex.is_ok(),
            "DeadEnd card must not block creating a real audit card: {from_ex:?}"
        );

        // Modified non-formal check taints HumanVerified (`!is_clean_green`, `!is_ready()`) AND surfaces in Frontier as Stale.
        let st_mod = eval.card("t1", "mod-check").unwrap();
        assert!(st_mod.check_modified_since_referee);
        assert!(!st_mod.is_clean_green);
        assert!(!st_mod.is_ready());
        let frontier = compute_next_frontier(&ws, &eval, Some("t1"));
        assert!(
            frontier
                .iter()
                .any(|f| f.card == "mod-check" && f.reason == FrontierReason::Stale),
            "modified non-formal check must surface in Frontier as Stale: {frontier:?}"
        );
    }

    #[tokio::test]
    async fn dead_end_cx_witness_stays_current_and_blocks_dependents() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "dead-merkle", "t1", VerificationMode::Hybrid)
            .unwrap();
        crate::workspace::create_card(root, "t1", "base-lem", "Base Lemma", CardKind::Claim)
            .unwrap();
        crate::workspace::create_card(root, "t1", "main-thm", "Main Theorem", CardKind::Claim)
            .unwrap();
        std::fs::create_dir_all(root.join("threads/t1/checks")).unwrap();
        std::fs::write(
            root.join("threads/t1/checks/cx_witness.sh"),
            "echo 'counterexample n=2'\nexit 1\n",
        )
        .unwrap();
        crate::workspace::create_dead_end_card(
            root,
            "t1",
            crate::workspace::DeadEndCardSpec {
                title: "Branching Naive Bound",
                approach: "Branch off base-lem directly.",
                obstruction: "Counterexample at n=2.",
                revisit_when: Some("Only for abelian case"),
                deps: vec!["base-lem".into()],
                targets: vec!["main-thm".into()],
                explicit_slug: Some("dead-branch"),
                ..Default::default()
            },
        )
        .unwrap();
        let db_path = root.join("threads/t1/cards/dead-branch.md");
        let db_raw = std::fs::read_to_string(&db_path).unwrap();
        std::fs::write(
            &db_path,
            db_raw.replacen(
                "checks = []\n+++\n",
                "\n[[checks]]\nid = \"cx\"\nrunner = \"sh\"\npath = \"checks/cx_witness.sh\"\nkind = \"falsification\"\n+++\n",
                1,
            ),
        )
        .unwrap();
        let ws0 = Workspace::load(root).unwrap();
        let _rec = crate::runners::run_bound_check(&ws0, "t1", "dead-branch", "cx")
            .await
            .unwrap();

        // Editing upstream live card `base-lem` must NOT stale `dead-branch`'s cx witness receipt.
        let base_path = root.join("threads/t1/cards/base-lem.md");
        let base_orig = std::fs::read_to_string(&base_path).unwrap();
        std::fs::write(&base_path, format!("{base_orig}\nExtra proof detail.\n")).unwrap();

        let ws = Workspace::load(root).unwrap();
        let ws_eval = evaluate_workspace(&ws);
        let db_st = ws_eval.card("t1", "dead-branch").unwrap();
        assert_eq!(db_st.state, EpistemicState::DeadEnd);
        assert_eq!(db_st.label, "Dead end (counterexample)");
        assert!(!db_st.has_failed_check);
        assert_eq!(crate::graph::card_status_glyph(db_st).quiet_code, "cx");
        assert_eq!(
            crate::graph::count_direct_card_uses(&ws, "t1", "base-lem"),
            0
        );
        let frontier = compute_next_frontier(&ws, &ws_eval, Some("t1"));
        assert!(frontier.iter().all(|f| f.card != "dead-branch"));
        assert!(check_card_cookable(&ws, &ws_eval, "t1", "dead-branch").is_err());

        // Active card depending on a DEAD card raises a Structural blocker and blocks cook.
        crate::workspace::update_claim_link(
            root,
            "t1",
            "main-thm",
            crate::workspace::CardLinkField::Deps,
            "dead-branch",
            true,
        )
        .unwrap();
        let ws2 = Workspace::load(root).unwrap();
        let eval2 = evaluate_workspace(&ws2);
        let main_st = eval2.card("t1", "main-thm").unwrap();
        assert!(
            main_st
                .taint_entries
                .iter()
                .any(|t| t.message.contains("depends on DEAD card: dead-branch"))
        );
        assert!(check_card_cookable(&ws2, &eval2, "t1", "main-thm").is_err());
        let fr2 = compute_next_frontier(&ws2, &eval2, Some("t1"));
        assert!(
            fr2.iter()
                .any(|f| f.card == "main-thm" && f.reason == FrontierReason::Broken)
        );
    }

    #[test]
    fn extra_legacy_hashes_lazy_eval_fail_preservation_merge_and_restamp() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "legacy-demo", "base", VerificationMode::Informal).unwrap();
        crate::workspace::create_thread(root, "app", "App", "Q", VerificationMode::Informal)
            .unwrap();

        // Register a source with a draft excerpt so `app/thm` has BOTH an unverified excerpt AND
        // a cross-thread dependency `base/lem`, exercising `legacy_merkle_hash` + `extra_legacy_hashes`.
        let pdf = root.join("paper.pdf");
        fs::write(&pdf, b"%PDF-1.4\nbody").unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(crate::library::add_local_pdf(
            root,
            &pdf,
            Some("Paper 2026"),
            Some("p26"),
            false,
        ))
        .unwrap();
        let (ex_slug, _) = crate::library::create_excerpt_with_meta(
            root,
            "p26",
            "Lemma A",
            crate::library::CreateExcerptOpts {
                pages: Some("1"),
                page_start: Some(1),
                body: Some("External fact."),
                ..Default::default()
            },
        )
        .unwrap();

        create_card(root, "base", "lem", "Base lemma", CardKind::Claim).unwrap();
        fs::write(
            root.join("threads/base/cards/lem.md"),
            "+++\ntitle = \"Base lemma\"\n+++\n\n## Statement\n\n$1 = 1$.\n\n## Proof\n\nReflexivity.\n",
        )
        .unwrap();
        create_card(root, "app", "thm", "App theorem", CardKind::Claim).unwrap();
        fs::write(
            root.join("threads/app/cards/thm.md"),
            format!(
                "+++\ntitle = \"App theorem\"\ndeps = [\"base/lem\"]\nsources = [\"p26#{ex_slug}\"]\n+++\n\n## Statement\n\n$2 = 2$.\n\n## Proof\n\nBy base/lem and p26.\n"
            ),
        )
        .unwrap();

        let ws0 = Workspace::load(root).unwrap();
        // Steady state with no mismatching receipts: lazy eval skips computing legacy hashes.
        let ev_lazy = evaluate_workspace(&ws0);
        let st_lazy = ev_lazy.card("app", "thm").unwrap();
        assert!(
            st_lazy.legacy_merkle_hash.is_none() && st_lazy.extra_legacy_hashes.is_empty(),
            "lazy evaluation should skip legacy hashes when no on-disk receipt mismatches"
        );

        // Full legacy evaluation populates both primary and extra legacy variants.
        let ev_full = evaluate_workspace_with_all_legacy(&ws0);
        let st_full = ev_full.card("app", "thm").unwrap();
        let all_legacy = st_full.all_legacy_hashes();
        assert!(
            st_full.legacy_merkle_hash.is_some() && !st_full.extra_legacy_hashes.is_empty(),
            "expected both legacy_merkle_hash and extra_legacy_hashes for cross-thread + excerpt card"
        );
        let extra_h = st_full.extra_legacy_hashes[0].clone();
        let canonical_h = st_full.merkle_hash.clone();
        assert_ne!(extra_h, canonical_h);

        let mk_ref =
            |verdict: RefereeVerdict, hash: &str, reviewer: &str, notes: &str| RefereeRecord {
                verdict,
                claim_hash: hash.to_string(),
                reviewer: reviewer.to_string(),
                driver: None,
                model: None,
                model_family: None,
                effort: None,
                notes: notes.to_string(),
                recorded_at: chrono::Utc::now(),
                check_file_hashes: BTreeMap::new(),
                unanchored_quote: false,
                proof_audit: None,
                check_audit: None,
                excerpt_coverage: None,
                eval_runs: Vec::new(),
                provenance: None,
            };

        // Stamp a FAIL verdict under `extra_legacy_hashes[0]`.
        let mut ev_fail = EvidenceFile::default();
        ev_fail.record_referee_pass_with_context(
            mk_ref(RefereeVerdict::Fail, &extra_h, "ref-old", "found bug"),
            &all_legacy,
            None,
            None,
        );
        ws0.save_evidence("app", "thm", &ev_fail).unwrap();

        // Reload: lazy evaluation detects mismatching receipt and recognizes FAIL (Falsified)!
        let ws1 = Workspace::load(root).unwrap();
        let ev1 = evaluate_workspace(&ws1);
        let st1 = ev1.card("app", "thm").unwrap();
        assert_eq!(st1.state, EpistemicState::Falsified);

        // Recording a subsequent PASS under canonical hash MUST preserve the FAIL on the same logical hash.
        let mut ev_with_pass = ev_fail.clone();
        ev_with_pass.record_referee_pass_with_context(
            mk_ref(RefereeVerdict::Pass, &canonical_h, "ref-new", "looks ok"),
            &all_legacy,
            None,
            None,
        );
        assert_eq!(
            ev_with_pass.referee.as_ref().unwrap().verdict,
            RefereeVerdict::Fail,
            "PASS on canonical hash must not overwrite pre-existing FAIL stamped on extra legacy hash"
        );
        assert_eq!(ev_with_pass.referee_history.len(), 2);

        // 3-way merge of FAIL (on extra_h) vs PASS (on canonical_h) MUST stay conservative (FAIL).
        let mut ev_only_pass = EvidenceFile::default();
        ev_only_pass.record_referee_pass_with_context(
            mk_ref(RefereeVerdict::Pass, &canonical_h, "ref-other", "looks ok"),
            &all_legacy,
            None,
            None,
        );
        let crate::merge::MergeOutcome::Clean(merged) = crate::merge::merge_evidence_3way(
            None,
            Some(&ev_fail),
            Some(&ev_only_pass),
            &crate::merge::EvidenceMergeCtx {
                current_merkle_hash: Some(&canonical_h),
                legacy_merkle_hashes: &all_legacy,
                card_kind: Some(CardKind::Claim),
                ..Default::default()
            },
        ) else {
            panic!("expected clean evidence merge");
        };
        assert_eq!(
            merged.referee.as_ref().unwrap().verdict,
            RefereeVerdict::Fail,
            "3-way merge must not drop FAIL under extra_legacy_hashes"
        );

        // Re-stamping upgrades the legacy receipt on disk to canonical_h while preserving FAIL.
        let restamped = restamp_legacy_receipts(&ws1, &ev1, &ev1).unwrap();
        assert_eq!(restamped, 1);
        let ws2 = Workspace::load(root).unwrap();
        let disk_ev = &ws2.threads["app"].evidence["thm"];
        assert_eq!(disk_ev.referee.as_ref().unwrap().claim_hash, canonical_h);
        assert_eq!(
            disk_ev.referee.as_ref().unwrap().verdict,
            RefereeVerdict::Fail
        );
        let ev2 = evaluate_workspace(&ws2);
        let st2 = ev2.card("app", "thm").unwrap();
        assert_eq!(st2.state, EpistemicState::Falsified);
        assert!(
            st2.legacy_merkle_hash.is_none(),
            "after restamping, steady-state lazy evaluation should compute zero legacy hashes"
        );
    }

    #[test]
    fn frozen_v1_receipts_and_slot_audits_stay_compatible_and_restamp() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "frozen-v1", "t1", VerificationMode::Hybrid).unwrap();
        add_shared_convention(
            root,
            "frob",
            "$F$",
            "Geometric Frobenius",
            None,
            Some("$\\mathrm{Fr}$ in Deligne 1974".to_string()),
        )
        .unwrap();

        create_card(root, "t1", "def-x", "Base setup", CardKind::Definition).unwrap();
        fs::write(
            root.join("threads/t1/cards/def-x.md"),
            "+++\ntitle = \"Base setup\"\nkind = \"definition\"\nconventions = [\"frob\"]\n+++\n\n## Definition\n\nLet $X$ be a smooth projective curve with Frobenius $F$.\n",
        )
        .unwrap();

        create_card(root, "t1", "lem-a", "Helper lemma", CardKind::Claim).unwrap();
        fs::write(
            root.join("threads/t1/cards/lem-a.md"),
            "+++\ntitle = \"Helper lemma\"\ndeps = [\"def-x\"]\nconventions = [\"frob\"]\n+++\n\n## Statement\n\n$F$ acts invertibly on $H^1(X)$.\n\n## Proof\n\nBy Poincare duality.\n",
        )
        .unwrap();

        create_card(root, "t1", "thm-b", "Main theorem", CardKind::Claim).unwrap();
        fs::write(
            root.join("threads/t1/cards/thm-b.md"),
            "+++\ntitle = \"Main theorem\"\ndeps = [\"lem-a\"]\nconventions = [\"frob\"]\n+++\n\n## Statement\n\nThe eigenvalues of $F$ are nonzero.\n\n## Proof\n\nImmediate from `lem-a`.\n",
        )
        .unwrap();

        let ws0 = Workspace::load(root).unwrap();
        let ev0 = evaluate_workspace(&ws0);
        // Create a minimal manuscript containing `thm-b` and `lem-a`.
        crate::manuscript::create_manuscript(
            &ws0,
            &ev0,
            "p1",
            "Frozen Paper",
            vec![],
            crate::manuscript::ManuscriptEngine::Tex,
        )
        .unwrap();
        crate::manuscript::seed_manuscript(
            &ws0,
            &ev0,
            "p1",
            crate::manuscript::SeedTarget::Thread("t1".into()),
        )
        .unwrap();
        const FROZEN_V1_LEM: &str =
            "e64c2cb17d7223875f86de6c395618badea7a22fd18974aec4062e5e41e18c93";
        const FROZEN_V1_THM: &str =
            "ab991c522165c50d78fffe44d79d48c094bd5e3e3ce6dcacf959c9892161ff1e";
        const FROZEN_V1_SH_THM: &str =
            "801bb91a9757a270bc693ee28435b942edeeaf1bfe5a75972b8e89add7f4a844";

        // Write frozen pre-v2 `.evidence/` JSON files (with v1 hashes and v1 statement lock).
        let now = Utc::now();
        for (cid, h, lock_sh) in [
            ("lem-a", FROZEN_V1_LEM, None),
            ("thm-b", FROZEN_V1_THM, Some(FROZEN_V1_SH_THM)),
        ] {
            let mut ev_file = EvidenceFile {
                locked_statement_hash: lock_sh.map(str::to_string),
                human_signoff: Some(HumanSignoff {
                    claim_hash: h.to_string(),
                    note: "pre-v2 signoff".into(),
                    signed_at: now,
                    signed_by: None,
                    had_override_warnings: vec![],
                    waived_referee_gap_hash: None,
                    waived_referee_gap_hashes: Vec::new(),
                }),
                ..Default::default()
            };
            ev_file.record_referee_pass_with_context(
                RefereeRecord {
                    verdict: RefereeVerdict::Pass,
                    claim_hash: h.to_string(),
                    reviewer: "ref-v1".into(),
                    driver: None,
                    model: None,
                    model_family: None,
                    effort: None,
                    notes: "clean v1 pass".into(),
                    recorded_at: now,
                    check_file_hashes: BTreeMap::new(),
                    unanchored_quote: false,
                    proof_audit: None,
                    check_audit: None,
                    excerpt_coverage: None,
                    eval_runs: Vec::new(),
                    provenance: None,
                },
                &[],
                None,
                None,
            );
            ws0.save_evidence("t1", cid, &ev_file).unwrap();
        }

        // Write a frozen pre-v2 manuscript slot receipt stamped with FROZEN_V1_THM.
        let insp = crate::manuscript::inspect_manuscript(&ws0, &ev0, "p1").unwrap();
        let fps = crate::manuscript::compute_all_slot_fingerprints(&ws0, &ev0, &insp);
        let (thm_slot_id, thm_fp) = fps
            .iter()
            .find(|(_, fp)| fp.card_ref == "t1/thm-b")
            .expect("expected t1/thm-b slot");
        let mut slot_file = crate::manuscript::ManuscriptSlotReceiptsFile::new("p1");
        let mut slot_ev = crate::manuscript::SlotAuditEvidence {
            card_ref: "t1/thm-b".into(),
            ..Default::default()
        };
        slot_ev.record_fidelity(crate::manuscript::SlotFidelityRecord {
            card_merkle_hash: FROZEN_V1_THM.to_string(),
            slot_stmt_sha12: thm_fp.slot_stmt_sha12.clone(),
            preceding_defs_sha12: thm_fp.preceding_defs_sha12.clone(),
            verdict: crate::manuscript::SlotFidelityVerdict::Equivalent,
            summary: "pre-v2 slot fidelity".into(),
            notes: String::new(),
            driver: "ref-v1".into(),
            model: None,
            effort: None,
            recorded_at: now,
            extra: BTreeMap::new(),
        });
        slot_ev.record_proof(crate::manuscript::SlotProofAuditRecord {
            card_merkle_hash: FROZEN_V1_THM.to_string(),
            backing_merkle_hashes: BTreeMap::new(),
            slot_stmt_sha12: thm_fp.slot_stmt_sha12.clone(),
            slot_proof_sha12: thm_fp.slot_proof_sha12.clone(),
            preceding_defs_sha12: thm_fp.preceding_defs_sha12.clone(),
            verdict: crate::manuscript::SlotProofVerdict::Pass,
            summary: "pre-v2 slot proof".into(),
            notes: String::new(),
            driver: "ref-v1".into(),
            model: None,
            effort: None,
            recorded_at: now,
            extra: BTreeMap::new(),
        });
        slot_file.slots.insert(thm_slot_id.clone(), slot_ev);
        crate::manuscript::slot_audit::save_manuscript_slot_receipts(root, "p1", &slot_file)
            .unwrap();

        // Reload and verify frozen v1 receipts stay clean green, locked, and matched.
        let ws1 = Workspace::load(root).unwrap();
        let ev1 = evaluate_workspace(&ws1);
        let st_lem = ev1.card("t1", "lem-a").unwrap();
        let st_thm = ev1.card("t1", "thm-b").unwrap();
        assert!(st_lem.is_clean_green, "frozen v1 lem-a must stay green");
        assert!(st_thm.is_clean_green, "frozen v1 thm-b must stay green");
        assert!(st_thm.statement_locked);
        assert!(!st_thm.statement_lock_broken);
        assert_eq!(st_thm.statement_hash, FROZEN_V1_SH_THM);

        let insp1 = crate::manuscript::inspect_manuscript(&ws1, &ev1, "p1").unwrap();
        let fps1 = crate::manuscript::compute_all_slot_fingerprints(&ws1, &ev1, &insp1);
        let loaded_slots = crate::manuscript::load_manuscript_slot_receipts(root, "p1");
        let rec = &loaded_slots.slots[thm_slot_id];
        assert!(
            rec.statement_fidelity
                .as_ref()
                .unwrap()
                .matches_fingerprints(&fps1[thm_slot_id])
        );
        assert!(
            rec.proof_audit
                .as_ref()
                .unwrap()
                .matches_fingerprints(&fps1[thm_slot_id])
        );
        // Verify merkle-v2 really differs from frozen v1 while matching via legacy hash.
        assert_ne!(st_lem.merkle_hash, FROZEN_V1_LEM);
        assert_ne!(st_thm.merkle_hash, FROZEN_V1_THM);
        assert!(st_lem.matches_receipt_hash(FROZEN_V1_LEM));
        assert!(st_thm.matches_receipt_hash(FROZEN_V1_THM));

        // Restamp both cards and manuscript slots onto canonical v2 hashes.
        let n_cards = restamp_legacy_receipts(&ws1, &ev1, &ev1).unwrap();
        let n_slots =
            crate::manuscript::slot_audit::restamp_legacy_slot_receipts(&ws1, &ev1).unwrap();
        assert_eq!(n_cards, 2);
        assert_eq!(n_slots, 1);
        let ws2 = Workspace::load(root).unwrap();
        let ev2 = evaluate_workspace(&ws2);
        assert!(ev2.card("t1", "lem-a").unwrap().is_clean_green);
        assert!(ev2.card("t1", "thm-b").unwrap().is_clean_green);
        assert!(
            ev2.card("t1", "thm-b")
                .unwrap()
                .legacy_merkle_hash
                .is_none(),
            "after restamping cards + manuscript slots, steady-state lazy eval skips legacy passes"
        );

        // 1. Adding another paper's alias to `source_notation` preserves merkle_hash & interface_hash.
        let h_lem_v2 = ev2.card("t1", "lem-a").unwrap().merkle_hash.clone();
        let h_thm_v2 = ev2.card("t1", "thm-b").unwrap().merkle_hash.clone();
        let ih_lem_v2 = ev2.card("t1", "lem-a").unwrap().interface_hash.clone();
        add_shared_convention(
            root,
            "frob",
            "$F$",
            "Geometric Frobenius",
            None,
            Some("$\\mathrm{Fr}$ in Deligne 1974; $\\Phi_q$ in Kottwitz 1992".to_string()),
        )
        .unwrap();
        let ws_alias = Workspace::load(root).unwrap();
        let ev_alias = evaluate_workspace(&ws_alias);
        assert_eq!(ev_alias.card("t1", "lem-a").unwrap().merkle_hash, h_lem_v2);
        assert_eq!(ev_alias.card("t1", "thm-b").unwrap().merkle_hash, h_thm_v2);
        assert_eq!(
            ev_alias.card("t1", "lem-a").unwrap().interface_hash,
            ih_lem_v2
        );
        assert!(ev_alias.card("t1", "thm-b").unwrap().is_clean_green);

        // 2. Polishing upstream `lem-a` Proof preserves `lem-a` interface_hash and `thm-b` merkle_hash,
        //    while tainting `thm-b` with UpstreamPending and blocking `thread settle` without `--allow-unrefereed`.
        let lem_path = root.join("threads/t1/cards/lem-a.md");
        let lem_orig = fs::read_to_string(&lem_path).unwrap();
        fs::write(
            &lem_path,
            lem_orig.replace(
                "By Poincare duality.",
                "By Poincare duality and smoothness.",
            ),
        )
        .unwrap();
        let ws_proof = Workspace::load(root).unwrap();
        let ev_proof = evaluate_workspace(&ws_proof);
        assert_ne!(ev_proof.card("t1", "lem-a").unwrap().merkle_hash, h_lem_v2);
        assert_eq!(
            ev_proof.card("t1", "lem-a").unwrap().interface_hash,
            ih_lem_v2
        );
        let st_thm_proof = ev_proof.card("t1", "thm-b").unwrap();
        assert_eq!(
            st_thm_proof.merkle_hash, h_thm_v2,
            "upstream proof edit must not stale downstream card merkle_hash"
        );
        assert!(!st_thm_proof.is_clean_green);
        assert!(
            st_thm_proof
                .taint_entries
                .iter()
                .any(TaintEntry::is_upstream_pending_only),
            "downstream card must inherit UpstreamPending taint until upstream proof re-passes"
        );
        assert!(
            crate::refactor::settle_thread(root, "t1", false).is_err(),
            "thread settle without --allow-unrefereed must refuse stale upstream claims"
        );

        // Restore lem-a proof so everything is clean green again.
        fs::write(&lem_path, &lem_orig).unwrap();

        // 3. Pure v1 -> v2 lock backfill on untouched locked card must NOT append a false `Relock`
        //    statement revision, AND dual-hash lock catches semantic convention flips (Geometric -> Arithmetic)
        //    even though `thm-b.md` itself was untouched.
        let ws_lock = Workspace::load(root).unwrap();
        let hist_before = ws_lock.threads["t1"].evidence["thm-b"]
            .statement_history
            .len();
        lock_card_statement(&ws_lock, "t1", "thm-b", false).unwrap();
        let ws_after_backfill = Workspace::load(root).unwrap();
        assert_eq!(
            ws_after_backfill.threads["t1"].evidence["thm-b"]
                .statement_history
                .len(),
            hist_before,
            "pure v1 -> v2 locked_interface_hash backfill on untouched statement must not record a spurious Relock"
        );
        assert!(
            ws_after_backfill.threads["t1"].evidence["thm-b"]
                .locked_interface_hash
                .is_some()
        );
        let ev_locked = evaluate_workspace(&ws_after_backfill);
        let st_locked = ev_locked.card("t1", "thm-b").unwrap();
        assert!(st_locked.statement_locked);
        assert!(!st_locked.statement_lock_broken);

        add_shared_convention(
            root,
            "frob",
            "$F$",
            "Arithmetic Frobenius (flipped!)",
            None,
            Some("$\\mathrm{Fr}$ in Deligne 1974".to_string()),
        )
        .unwrap();
        let ev_flip = evaluate_workspace(&Workspace::load(root).unwrap());
        let st_flip = ev_flip.card("t1", "thm-b").unwrap();
        assert!(
            st_flip.statement_lock_broken,
            "flipping bound convention meaning must break dual-hash statement lock"
        );
        assert!(
            st_flip
                .diagnostics
                .iter()
                .any(|d| d.contains("linked convention or upstream definition changed")),
            "expected specific interface-lock diagnostic, got: {:?}",
            st_flip.diagnostics
        );
    }

    #[test]
    fn framed_merkle_v2_blocks_delimiter_injection_and_distinguishes_ex_ctx_dags() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "framed-test", "t1", VerificationMode::Informal).unwrap();

        // 1. Statement delimiter injection cannot collide with a real convention binding.
        add_shared_convention(root, "alpha", "X", "Y", None, None).unwrap();
        std::fs::write(
            root.join("threads/t1/cards/real.md"),
            "+++\ntitle = \"Real\"\nkind = \"claim\"\nconventions = [\"alpha\"]\n+++\n\n## Statement\n\nBody\n\n## Proof\n\nOk.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/cards/injected.md"),
            "+++\ntitle = \"Injected\"\nkind = \"claim\"\n+++\n\n## Statement\n\nBody\nCONV:alpha=X|Y\n\n## Proof\n\nOk.\n",
        )
        .unwrap();
        // 2. Symbol vs definition pipe-delimiter collision is blocked.
        add_shared_convention(root, "c1", "A|B", "C", None, None).unwrap();
        add_shared_convention(root, "c2", "A", "B|C", None, None).unwrap();
        std::fs::write(
            root.join("threads/t1/cards/conv-a.md"),
            "+++\ntitle = \"A\"\nkind = \"claim\"\nconventions = [\"c1\"]\n+++\n\n## Statement\n\nSame\n\n## Proof\n\nOk.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/cards/conv-b.md"),
            "+++\ntitle = \"B\"\nkind = \"claim\"\nconventions = [\"c2\"]\n+++\n\n## Statement\n\nSame\n\n## Proof\n\nOk.\n",
        )
        .unwrap();

        // 3. Recursive EX_CTX DAG shape: A -> [B, C] vs A' -> [B -> [C]] must hash distinctly.
        std::fs::create_dir_all(root.join("library/excerpts/src1")).unwrap();
        std::fs::write(
            root.join("library/index.toml"),
            "[sources.src1]\ncitation = \"Ref 1\"\nkind = \"paper\"\nprovenance = \"external_ref\"\n",
        )
        .unwrap();
        let ex_dir = root.join("library/excerpts/src1");
        std::fs::write(
            ex_dir.join("ex-c.md"),
            "+++\ntitle = \"C\"\nlocator = \"1\"\nstatus = \"verified\"\n+++\n\nBody C\n",
        )
        .unwrap();
        std::fs::write(
            ex_dir.join("ex-b-flat.md"),
            "+++\ntitle = \"B\"\nlocator = \"2\"\nstatus = \"verified\"\n+++\n\nBody B\n",
        )
        .unwrap();
        std::fs::write(
            ex_dir.join("ex-a-flat.md"),
            "+++\ntitle = \"A\"\nlocator = \"3\"\nstatus = \"verified\"\ncontext = [\"ex-b-flat\", \"ex-c\"]\n+++\n\nBody A\n",
        )
        .unwrap();
        std::fs::write(
            ex_dir.join("ex-b-nest.md"),
            "+++\ntitle = \"B\"\nlocator = \"2\"\nstatus = \"verified\"\ncontext = [\"ex-c\"]\n+++\n\nBody B\n",
        )
        .unwrap();
        std::fs::write(
            ex_dir.join("ex-a-nest.md"),
            "+++\ntitle = \"A\"\nlocator = \"3\"\nstatus = \"verified\"\ncontext = [\"ex-b-nest\"]\n+++\n\nBody A\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/cards/dag-flat.md"),
            "+++\ntitle = \"Flat\"\nkind = \"claim\"\nsources = [\"src1#ex-a-flat\"]\n+++\n\n## Statement\n\nS\n\n## Proof\n\nP\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/cards/dag-nest.md"),
            "+++\ntitle = \"Nest\"\nkind = \"claim\"\nsources = [\"src1#ex-a-nest\"]\n+++\n\n## Statement\n\nS\n\n## Proof\n\nP\n",
        )
        .unwrap();

        let ws = Workspace::load(root).unwrap();
        let ev = evaluate_workspace(&ws);
        assert_ne!(
            ev.card("t1", "real").unwrap().interface_hash,
            ev.card("t1", "injected").unwrap().interface_hash
        );
        assert_ne!(
            ev.card("t1", "conv-a").unwrap().interface_hash,
            ev.card("t1", "conv-b").unwrap().interface_hash
        );
        assert_ne!(
            ev.card("t1", "dag-flat").unwrap().merkle_hash,
            ev.card("t1", "dag-nest").unwrap().merkle_hash
        );

        // 4. Lossless TOML `extra` round-tripping on SpoolsConfig (including empty spools map)
        // and PaperManifest / PaperSection / PaperSubsection / PaperItem.
        let spools_raw = "future_flag = true\n";
        let spools_cfg: crate::model::SpoolsConfig = toml::from_str(spools_raw).unwrap();
        assert_eq!(
            spools_cfg.extra.get("future_flag"),
            Some(&toml::Value::Boolean(true))
        );
        crate::spool::save_spools_config(root, &spools_cfg).unwrap();
        assert!(root.join("spools.toml").is_file());
        let spools_reloaded: crate::model::SpoolsConfig =
            toml::from_str(&std::fs::read_to_string(root.join("spools.toml")).unwrap()).unwrap();
        assert_eq!(spools_reloaded, spools_cfg);

        let paper_raw = r#"
title = "Future Paper"
future_top = "keep-me"

[[sections]]
id = "s1"
title = "Intro"
future_sec = 42

[[sections.items]]
prose = "p1"
future_prose = "p-extra"

[[sections.subsections]]
id = "sub1"
title = "Sub"
future_sub = "sub-extra"

[[sections.subsections.items]]
card = "t1/real"
future_card = "c-extra"
"#;
        let mut manifest: crate::manuscript::PaperManifest = toml::from_str(paper_raw).unwrap();
        manifest.normalize_headings();
        let saved = toml::to_string_pretty(&manifest).unwrap();
        assert!(saved.contains("future_top = \"keep-me\""));
        assert!(saved.contains("future_sec = 42"));
        assert!(saved.contains("future_prose = \"p-extra\""));
        assert!(saved.contains("future_sub = \"sub-extra\""));
        assert!(saved.contains("future_card = \"c-extra\""));
    }

    #[test]
    fn falsification_runner_error_does_not_mark_claim_falsified_or_dead_end_cx_witness() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "demo", "t1", VerificationMode::Informal).unwrap();
        create_card(root, "t1", "claim-a", "Claim A", CardKind::Claim).unwrap();
        create_card(root, "t1", "dead-a", "Dead A", CardKind::DeadEnd).unwrap();

        let chk_dir = root.join("threads/t1/checks");
        fs::create_dir_all(&chk_dir).unwrap();
        fs::write(chk_dir.join("crash.py"), "import missing_pkg\n").unwrap();
        let crash_hash = sha256_bytes(b"import missing_pkg\n");
        let spec = CheckSpec {
            id: "f1".into(),
            kind: CheckKind::Falsification,
            path: "checks/crash.py".into(),
            runner: Some("python".into()),
            description: String::new(),
            target: None,
            module: None,
            fresh_checker: false,
        };
        for slug in ["claim-a", "dead-a"] {
            let p = root.join(format!("threads/t1/cards/{slug}.md"));
            let raw = fs::read_to_string(&p).unwrap();
            let (mut fm, body) = crate::workspace::split_frontmatter(&raw).unwrap();
            fm.checks.push(spec.clone());
            fs::write(
                &p,
                crate::workspace::serialize_toml_frontmatter(&fm, &body).unwrap(),
            )
            .unwrap();
        }

        let ws0 = Workspace::load(root).unwrap();
        let ev0 = evaluate_workspace(&ws0);
        for (slug, kind) in [("claim-a", CardKind::Claim), ("dead-a", CardKind::DeadEnd)] {
            let mh = ev0.card("t1", slug).unwrap().merkle_hash.clone();
            let mut ev = EvidenceFile::default();
            ev.record_check_receipt(
                CheckReceipt {
                    check_id: "f1".into(),
                    kind: CheckKind::Falsification,
                    claim_hash: mh,
                    file_hash: crash_hash.clone(),
                    passed: false,
                    exit_code: 1,
                    duration_ms: 5,
                    ran_at: Utc::now(),
                    stdout_tail: String::new(),
                    stderr_tail: "ModuleNotFoundError: No module named 'missing_pkg'\n".into(),
                    lean_axioms: None,
                    lean_signature: None,
                    lean_import_hashes: BTreeMap::new(),
                    spec_hash: Some(spec.spec_hash()),
                    failure_kind: Some(CheckFailureKind::RunnerError),
                },
                kind,
                None,
                None,
            );
            let ev_dir = root.join(".evidence/t1");
            fs::create_dir_all(&ev_dir).unwrap();
            fs::write(
                ev_dir.join(format!("{slug}.json")),
                serde_json::to_string_pretty(&ev).unwrap(),
            )
            .unwrap();
        }

        let ws1 = Workspace::load(root).unwrap();
        let ev1 = evaluate_workspace(&ws1);
        let st_claim = ev1.card("t1", "claim-a").unwrap();
        assert_ne!(
            st_claim.state,
            EpistemicState::Falsified,
            "RunnerError must never mark a claim Falsified"
        );
        assert!(st_claim.has_failed_check);
        assert_eq!(st_claim.label, "Check error");
        assert_eq!(st_claim.tone, BadgeTone::Error);

        let st_dead = ev1.card("t1", "dead-a").unwrap();
        assert_eq!(st_dead.state, EpistemicState::DeadEnd);
        assert!(!st_dead.has_cx_witness);
        assert!(st_dead.has_failed_check);
        assert_eq!(st_dead.label, "Dead end (check error)");
        assert_eq!(st_dead.tone, BadgeTone::Error);
        let glyph = crate::graph::card_status_glyph(st_dead);
        assert_eq!(glyph.tone, "err");
        assert_eq!(glyph.header_code, "ERR");
    }

    #[test]
    fn transitive_upstream_pending_taints_stay_linear_on_deep_chains() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "chain-taint", "t1", VerificationMode::Informal).unwrap();
        for i in 0..120 {
            let deps = if i == 0 {
                String::new()
            } else {
                format!("\"c{}\"", i - 1)
            };
            fs::write(
                root.join(format!("threads/t1/cards/c{i}.md")),
                format!(
                    "+++\ntitle = \"Claim {i}\"\nkind = \"claim\"\ndeps = [{deps}]\n+++\n\n## Statement\nS{i}.\n"
                ),
            )
            .unwrap();
        }
        // Also verify a clean Definition wrapper still forwards its nearest pending dep.
        fs::write(
            root.join("threads/t1/cards/def-wrap.md"),
            "+++\ntitle = \"Wrap\"\nkind = \"definition\"\ndeps = [\"c0\"]\n+++\n\n## Definition\nD.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/after-wrap.md"),
            "+++\ntitle = \"After Wrap\"\nkind = \"claim\"\ndeps = [\"def-wrap\"]\n+++\n\n## Statement\nS.\n",
        )
        .unwrap();

        let ws = Workspace::load(root).unwrap();
        let ev = evaluate_workspace(&ws);
        let st_last = ev.card("t1", "c119").unwrap();
        assert!(
            st_last.taint_entries.len() <= 2,
            "deep chain tail must stay O(1) UpstreamPending entries, got {:?}",
            st_last.taints
        );
        assert!(
            st_last.taints.iter().any(|t| t.contains("c118")),
            "direct pending dep must be preserved: {:?}",
            st_last.taints
        );
        assert!(
            st_last
                .taints
                .iter()
                .any(|t| t == "upstream (further ancestors pending)"),
            "deeper pending ancestors must be summarized: {:?}",
            st_last.taints
        );
        assert!(
            st_last
                .taint_entries
                .iter()
                .all(TaintEntry::is_upstream_pending_only),
            "summary taint must preserve UpstreamPending kind"
        );

        let st_after_wrap = ev.card("t1", "after-wrap").unwrap();
        assert!(
            st_after_wrap.taints.iter().any(|t| t.contains("c0")),
            "clean Definition wrapper must still surface nearest pending dep c0: {:?}",
            st_after_wrap.taints
        );
    }

    #[test]
    fn locked_lean_signature_pins_on_lock_and_breaks_when_type_weakens() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "lean-lock", "t1", VerificationMode::Hybrid).unwrap();
        fs::create_dir_all(root.join("threads/t1/formal")).unwrap();
        let lean_path = root.join("threads/t1/formal/Main.lean");
        fs::write(
            &lean_path,
            "theorem thm_a : ∀ n : Nat, n = n := fun _ => rfl\n",
        )
        .unwrap();
        let spec = CheckSpec {
            id: "lean1".into(),
            kind: CheckKind::FormalProof,
            path: "formal/Main.lean".into(),
            target: Some("thm_a".into()),
            module: None,
            fresh_checker: false,
            runner: None,
            description: String::new(),
        };
        fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Locked Lean\"\nkind = \"claim\"\n\n[[checks]]\nid = \"lean1\"\nkind = \"formal_proof\"\npath = \"formal/Main.lean\"\ntarget = \"thm_a\"\n+++\n\n## Statement\nFor all $n$, $n = n$.\n",
        )
        .unwrap();

        let ws0 = Workspace::load(root).unwrap();
        let ev0 = evaluate_workspace(&ws0);
        let h0 = ev0.card("t1", "c1").unwrap().merkle_hash.clone();
        let fsha =
            crate::lean::compute_check_file_hash(root, &root.join("threads/t1"), &spec).unwrap();
        ws0.save_evidence(
            "t1",
            "c1",
            &EvidenceFile {
                checks: BTreeMap::from([(
                    "lean1".into(),
                    CheckReceipt {
                        check_id: "lean1".into(),
                        kind: CheckKind::FormalProof,
                        claim_hash: h0.clone(),
                        file_hash: fsha.clone(),
                        passed: true,
                        exit_code: 0,
                        duration_ms: 1,
                        stdout_tail: String::new(),
                        stderr_tail: String::new(),
                        lean_axioms: Some(vec![]),
                        lean_signature: Some("thm_a : ∀ (n : Nat), n = n".into()),
                        ran_at: Utc::now(),
                        lean_import_hashes: BTreeMap::new(),
                        spec_hash: Some(spec.spec_hash()),
                        failure_kind: None,
                    },
                )]),
                ..Default::default()
            },
        )
        .unwrap();

        let ws1 = Workspace::load(root).unwrap();
        crate::workspace_ops::lock_card_statement(&ws1, "t1", "c1", false).unwrap();
        let ws2 = Workspace::load(root).unwrap();
        assert_eq!(
            ws2.threads["t1"].evidence["c1"]
                .locked_lean_signatures
                .get("lean1")
                .map(String::as_str),
            Some("thm_a : ∀ (n : Nat), n = n")
        );
        let ev2 = evaluate_workspace(&ws2);
        assert!(ev2.card("t1", "c1").unwrap().statement_locked);
        assert!(!ev2.card("t1", "c1").unwrap().statement_lock_broken);

        // Weakening the recorded Lean theorem signature breaks the statement lock deterministically.
        ws2.update_evidence_strict("t1", "c1", |ev| {
            ev.checks.get_mut("lean1").unwrap().lean_signature = Some("thm_a : True".into());
            Ok(())
        })
        .unwrap();
        let ws3 = Workspace::load(root).unwrap();
        let ev3 = evaluate_workspace(&ws3);
        let st3 = ev3.card("t1", "c1").unwrap();
        assert!(st3.statement_lock_broken);
        assert!(
            st3.taints
                .iter()
                .any(|t| t.contains("Lean signature changed")),
            "expected Lean signature lock break taint, got {:?}",
            st3.taints
        );

        // Unlocking clears `locked_lean_signatures`.
        crate::workspace_ops::lock_card_statement(&ws3, "t1", "c1", true).unwrap();
        let ws4 = Workspace::load(root).unwrap();
        assert!(
            ws4.threads["t1"].evidence["c1"]
                .locked_lean_signatures
                .is_empty()
        );
        assert!(
            !evaluate_workspace(&ws4)
                .card("t1", "c1")
                .unwrap()
                .statement_locked
        );

        // Stale Lean receipt (statement changed since check ran) must NOT be pinned on lock.
        fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Locked Lean\"\nkind = \"claim\"\n\n[[checks]]\nid = \"lean1\"\nkind = \"formal_proof\"\npath = \"formal/Main.lean\"\ntarget = \"thm_a\"\n+++\n\n## Statement\nFor all $n$, $n + 0 = n$.\n",
        )
        .unwrap();
        let ws5 = Workspace::load(root).unwrap();
        crate::workspace_ops::lock_card_statement(&ws5, "t1", "c1", false).unwrap();
        let ws6 = Workspace::load(root).unwrap();
        assert!(
            ws6.threads["t1"].evidence["c1"]
                .locked_lean_signatures
                .is_empty(),
            "stale Lean receipt must not be pinned when locking a modified statement"
        );

        // Re-record a fresh receipt, lock, remove the check spec from frontmatter -> lock breaks,
        // and relocking clears the obsolete `locked_lean_signatures` instead of no-oping.
        let h6 = evaluate_workspace(&ws6)
            .card("t1", "c1")
            .unwrap()
            .merkle_hash
            .clone();
        ws6.update_evidence_strict("t1", "c1", |ev| {
            let rec = ev.checks.get_mut("lean1").unwrap();
            rec.claim_hash = h6.clone();
            rec.lean_signature = Some("thm_a : ∀ (n : Nat), n + 0 = n".into());
            Ok(())
        })
        .unwrap();
        let ws7 = Workspace::load(root).unwrap();
        crate::workspace_ops::lock_card_statement(&ws7, "t1", "c1", false).unwrap();
        let ws8 = Workspace::load(root).unwrap();
        assert_eq!(
            ws8.threads["t1"].evidence["c1"]
                .locked_lean_signatures
                .get("lean1")
                .map(String::as_str),
            Some("thm_a : ∀ (n : Nat), n + 0 = n")
        );
        fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Locked Lean\"\nkind = \"claim\"\n+++\n\n## Statement\nFor all $n$, $n + 0 = n$.\n",
        )
        .unwrap();
        let ws9 = Workspace::load(root).unwrap();
        assert!(
            evaluate_workspace(&ws9)
                .card("t1", "c1")
                .unwrap()
                .statement_lock_broken
        );
        crate::workspace_ops::lock_card_statement(&ws9, "t1", "c1", false).unwrap();
        let ws10 = Workspace::load(root).unwrap();
        assert!(
            ws10.threads["t1"].evidence["c1"]
                .locked_lean_signatures
                .is_empty(),
            "relocking after removing a pinned formal check must clear locked_lean_signatures"
        );
        assert!(
            !evaluate_workspace(&ws10)
                .card("t1", "c1")
                .unwrap()
                .statement_lock_broken
        );

        // Additive preservation: adding a second formal check while a pinned check is stale
        // must NOT evict the existing pinned check on `lock-statement`.
        fs::write(
            root.join("threads/t1/formal/Dummy.lean"),
            "theorem dummy : True := trivial\n",
        )
        .unwrap();
        let dummy_spec = CheckSpec {
            id: "lean_dummy".into(),
            kind: CheckKind::FormalProof,
            path: "formal/Dummy.lean".into(),
            target: Some("dummy".into()),
            module: None,
            fresh_checker: false,
            runner: None,
            description: String::new(),
        };
        fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Locked Lean\"\nkind = \"claim\"\n\n[[checks]]\nid = \"lean1\"\nkind = \"formal_proof\"\npath = \"formal/Main.lean\"\ntarget = \"thm_a\"\n\n[[checks]]\nid = \"lean_dummy\"\nkind = \"formal_proof\"\npath = \"formal/Dummy.lean\"\ntarget = \"dummy\"\n+++\n\n## Statement\nFor all $n$, $n + 0 = n$.\n",
        )
        .unwrap();
        let ws11 = Workspace::load(root).unwrap();
        let h11 = evaluate_workspace(&ws11)
            .card("t1", "c1")
            .unwrap()
            .merkle_hash
            .clone();
        let dummy_sha =
            crate::lean::compute_check_file_hash(root, &root.join("threads/t1"), &dummy_spec)
                .unwrap();
        ws11.update_evidence_strict("t1", "c1", |ev| {
            ev.locked_lean_signatures
                .insert("lean1".into(), "thm_a : ∀ (n : Nat), n + 0 = n".into());
            // `lean1` is stale (`claim_hash` differs), while `lean_dummy` is fresh.
            ev.checks.insert(
                "lean_dummy".into(),
                CheckReceipt {
                    check_id: "lean_dummy".into(),
                    kind: CheckKind::FormalProof,
                    claim_hash: h11.clone(),
                    file_hash: dummy_sha.clone(),
                    passed: true,
                    exit_code: 0,
                    duration_ms: 1,
                    stdout_tail: String::new(),
                    stderr_tail: String::new(),
                    lean_axioms: Some(vec![]),
                    lean_signature: Some("dummy : True".into()),
                    ran_at: Utc::now(),
                    lean_import_hashes: BTreeMap::new(),
                    spec_hash: Some(dummy_spec.spec_hash()),
                    failure_kind: None,
                },
            );
            Ok(())
        })
        .unwrap();
        let ws12 = Workspace::load(root).unwrap();
        crate::workspace_ops::lock_card_statement(&ws12, "t1", "c1", false).unwrap();
        let ws13 = Workspace::load(root).unwrap();
        let pinned_after = &ws13.threads["t1"].evidence["c1"].locked_lean_signatures;
        assert_eq!(
            pinned_after.get("lean1").map(String::as_str),
            Some("thm_a : ∀ (n : Nat), n + 0 = n"),
            "lock-statement must never evict an existing unbroken pinned Lean check"
        );
        assert_eq!(
            pinned_after.get("lean_dummy").map(String::as_str),
            Some("dummy : True"),
            "lock-statement should additively backfill new fresh formal checks"
        );

        // Broken Lean lock whose receipt subsequently became stale: relocking must NOT no-op.
        ws13.update_evidence_strict("t1", "c1", |ev| {
            let rec = ev.checks.get_mut("lean1").unwrap();
            rec.claim_hash = "stale-hash".into();
            rec.lean_signature = Some("thm_a : True".into());
            Ok(())
        })
        .unwrap();
        let ws14 = Workspace::load(root).unwrap();
        assert!(
            evaluate_workspace(&ws14)
                .card("t1", "c1")
                .unwrap()
                .statement_lock_broken
        );
        crate::workspace_ops::lock_card_statement(&ws14, "t1", "c1", false).unwrap();
        let ws15 = Workspace::load(root).unwrap();
        assert!(
            !evaluate_workspace(&ws15)
                .card("t1", "c1")
                .unwrap()
                .statement_lock_broken,
            "explicit relock of a broken Lean lock with a stale receipt must clear the broken lock"
        );
    }

    #[test]
    fn signoff_queue_detects_recorded_source_erratum() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "erratum-signoff", "t1", VerificationMode::Informal).unwrap();
        fs::create_dir_all(root.join("library/excerpts/s1")).unwrap();
        fs::write(
            root.join("library/index.toml"),
            "schema_version = 1\n\n[sources.s1]\nkind = \"paper\"\ncitation = \"Author (2025)\"\nprovenance = \"manual\"\n",
        )
        .unwrap();
        fs::write(
            root.join("library/excerpts/s1/thm.md"),
            "+++\ntitle = \"Thm\"\nlocator = \"Thm 1\"\nstatus = \"verified\"\nerratum = \"sign typo\"\n+++\n\n## Statement\n$x = y$.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Uses Erratum\"\nkind = \"claim\"\nsources = [\"s1#thm\"]\n+++\n\n## Statement\nBy s1#thm.\n",
        )
        .unwrap();
        let ws = Workspace::load(root).unwrap();
        let eval = evaluate_workspace(&ws);
        let q = crate::frontier::compute_signoff_queue_for(&ws, &eval, Some("t1"), None);
        assert_eq!(q.len(), 1);
        assert!(
            q[0].has_erratum,
            "expected SignoffItem.has_erratum=true for erratum source taint"
        );
    }

    #[test]
    fn lean_sig_lock_breaks_on_missing_signature_and_legacy_receipt_validates_target_and_fresh() {
        let mut spec = CheckSpec {
            id: "lean1".into(),
            kind: CheckKind::FormalProof,
            path: "formal/Main.lean".into(),
            runner: None,
            description: String::new(),
            target: Some("hard_thm".into()),
            module: Some("Main".into()),
            fresh_checker: false,
        };
        let mut rec = CheckReceipt {
            check_id: "lean1".into(),
            kind: CheckKind::FormalProof,
            claim_hash: "h".into(),
            file_hash: "f".into(),
            spec_hash: None,
            passed: true,
            exit_code: 0,
            ran_at: Utc::now(),
            duration_ms: 1,
            stdout_tail: String::new(),
            stderr_tail: String::new(),
            failure_kind: None,
            lean_axioms: Some(vec![]),
            lean_signature: Some("@trivial_thm : True".into()),
            lean_import_hashes: BTreeMap::new(),
        };
        assert!(
            !is_check_receipt_valid_for_spec(&spec, &rec),
            "legacy receipt for @trivial_thm must not validate spec target hard_thm"
        );
        // Prefix boundary: target "Foo" must not match "@Foo.bar : True", but must match "@Foo.{u} : True".
        spec.target = Some("Foo".into());
        rec.lean_signature = Some("@Foo.bar : True".into());
        assert!(!is_check_receipt_valid_for_spec(&spec, &rec));
        rec.lean_signature = Some("@Foo.{u_1} : True".into());
        assert!(is_check_receipt_valid_for_spec(&spec, &rec));
        // Legacy receipt without spec_hash must not validate fresh_checker = true.
        spec.fresh_checker = true;
        assert!(!is_check_receipt_valid_for_spec(&spec, &rec));

        // H7: Passing receipt with lean_signature: None against a pinned signature breaks lock.
        let mut fm: ClaimFrontmatter = toml::from_str("title = \"T\"\n").unwrap();
        fm.checks.push(spec);
        let mut doc = ClaimDoc {
            raw_text: String::new(),
            frontmatter: fm,
            body: String::new(),
            statement_section: "S".into(),
            proof_section: "P".into(),
        };
        let mut ev = EvidenceFile::default();
        ev.locked_lean_signatures
            .insert("lean1".into(), "@Foo : True".into());
        rec.lean_signature = None;
        ev.checks.insert("lean1".into(), rec.clone());
        assert!(
            lean_sig_lock_status(&doc, &ev).0,
            "passing formal receipt with missing lean_signature must mark lock broken"
        );
        // Non-passing receipt keeps lock unbroken (stale/failing check is not a broken statement lock).
        rec.passed = false;
        ev.checks.insert("lean1".into(), rec);
        assert!(!lean_sig_lock_status(&doc, &ev).0);
        doc.frontmatter.checks.clear();
        assert!(lean_sig_lock_status(&doc, &ev).0);
    }

    #[test]
    fn precheck_reviewer_cannot_promote_claim_to_refereed_pass() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "precheck-seal", "t1", VerificationMode::Informal).unwrap();
        create_card(root, "t1", "c1", "Claim", CardKind::Claim).unwrap();
        let ws = Workspace::load(root).unwrap();
        let hash = evaluate_workspace(&ws)
            .card("t1", "c1")
            .unwrap()
            .merkle_hash
            .clone();

        // Even a hand-crafted on-disk DeterministicPrecheck PASS receipt must never yield RefereedPass.
        let ev = EvidenceFile {
            referee: Some(RefereeRecord {
                claim_hash: hash,
                verdict: RefereeVerdict::Pass,
                reviewer: PRECHECK_REVIEWER_ID.into(),
                driver: None,
                model: None,
                effort: None,
                model_family: None,
                recorded_at: Utc::now(),
                notes: "forged".into(),
                check_file_hashes: BTreeMap::new(),
                proof_audit: None,
                check_audit: None,
                excerpt_coverage: None,
                eval_runs: Vec::new(),
                provenance: Some(RefereeProvenance::DeterministicPrecheck),
                unanchored_quote: false,
            }),
            ..Default::default()
        };
        fs::create_dir_all(root.join(".evidence/t1")).unwrap();
        fs::write(
            root.join(".evidence/t1/c1.json"),
            serde_json::to_string_pretty(&ev).unwrap(),
        )
        .unwrap();
        let ws2 = Workspace::load(root).unwrap();
        let st = evaluate_workspace(&ws2);
        let c1 = st.card("t1", "c1").unwrap();
        assert_ne!(
            c1.state,
            EpistemicState::RefereedPass,
            "DeterministicPrecheck PASS must never promote claim to RefereedPass"
        );
    }

    #[test]
    fn deep_1500_reverse_slug_dag_evaluates_and_computes_frontier_on_2mb_stack() {
        let handle = std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(|| {
                let dir = tempfile::tempdir().unwrap();
                let root = dir.path();
                crate::workspace::init_workspace(root, "deep-dag", "t1", VerificationMode::Hybrid)
                    .unwrap();
                let cards_dir = root.join("threads/t1/cards");
                for i in 0..1500 {
                    let slug = format!("c-{i:04}");
                    let deps = if i + 1 < 1500 {
                        format!("deps = [\"c-{:04}\"]\n", i + 1)
                    } else {
                        String::new()
                    };
                    let body = format!(
                        "+++\ntitle = \"Card {i}\"\nkind = \"claim\"\n{deps}+++\n\n## Statement\n\nS {i}.\n\n## Proof\n\nP {i}.\n"
                    );
                    fs::write(cards_dir.join(format!("{slug}.md")), body).unwrap();
                }
                let ws = Workspace::load(root).unwrap();
                let eval = evaluate_workspace(&ws);
                assert_eq!(eval.threads["t1"].states.len(), 1500);
                assert_eq!(
                    eval.card("t1", "c-0000").unwrap().state,
                    EpistemicState::Untested
                );
                let frontier =
                    crate::frontier::compute_next_frontier_for(&ws, &eval, None, None);
                assert_eq!(frontier.len(), 1);
                assert_eq!(frontier[0].card, "c-1499");
            })
            .unwrap();
        handle.join().unwrap();
    }

    #[test]
    fn upstream_failed_check_survives_pending_cap_and_hard_taints_sort_first() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "taint-prio", "t1", VerificationMode::Hybrid)
            .unwrap();
        crate::workspace::create_card(root, "t1", "u0", "Root failing", CardKind::Claim).unwrap();
        fs::create_dir_all(root.join("threads/t1/checks")).unwrap();
        fs::write(root.join("threads/t1/checks/s.sh"), "#!/bin/sh\nexit 1\n").unwrap();
        fs::write(
            root.join("threads/t1/cards/u0.md"),
            "+++\ntitle = \"Root failing\"\nkind = \"claim\"\n\n[[checks]]\nid = \"s1\"\nkind = \"sanity\"\npath = \"checks/s.sh\"\n+++\n\n## Statement\nS0.\n\n## Proof\nP0.\n",
        )
        .unwrap();
        // Create 6 pending siblings + a dead end + a 2-hop chain from u0.
        for i in 0..6 {
            crate::workspace::create_card(
                root,
                "t1",
                &format!("p{i}"),
                &format!("Pending {i}"),
                CardKind::Claim,
            )
            .unwrap();
        }
        crate::workspace::create_card(root, "t1", "dead1", "Dead 1", CardKind::DeadEnd).unwrap();
        fs::write(
            root.join("threads/t1/cards/u1.md"),
            "+++\ntitle = \"Mid\"\nkind = \"claim\"\ndeps = [\"u0\"]\n+++\n\n## Statement\nS1.\n\n## Proof\nP1.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/u2.md"),
            "+++\ntitle = \"Leaf\"\nkind = \"claim\"\ndeps = [\"p0\", \"p1\", \"p2\", \"p3\", \"p4\", \"p5\", \"u1\", \"dead1\"]\n+++\n\n## Statement\nS2.\n\n## Proof\nP2.\n",
        )
        .unwrap();

        let ws0 = Workspace::load(root).unwrap();
        let h_u0 = evaluate_workspace(&ws0)
            .card("t1", "u0")
            .unwrap()
            .merkle_hash
            .clone();
        ws0.save_evidence(
            "t1",
            "u0",
            &EvidenceFile {
                checks: BTreeMap::from([(
                    "s1".into(),
                    CheckReceipt {
                        check_id: "s1".into(),
                        kind: CheckKind::Sanity,
                        claim_hash: h_u0,
                        file_hash: sha256_file(&root.join("threads/t1/checks/s.sh")).unwrap(),
                        spec_hash: None,
                        passed: false,
                        exit_code: 1,
                        duration_ms: 1,
                        stdout_tail: String::new(),
                        stderr_tail: "boom".into(),
                        ran_at: Utc::now(),
                        lean_axioms: None,
                        lean_signature: None,
                        lean_import_hashes: BTreeMap::new(),
                        failure_kind: None,
                    },
                )]),
                ..Default::default()
            },
        )
        .unwrap();

        let ws = Workspace::load(root).unwrap();
        let eval = evaluate_workspace(&ws);
        let u1 = eval.card("t1", "u1").unwrap();
        assert!(
            u1.taint_entries
                .iter()
                .any(|t| t.kind == TaintKind::UpstreamStatus && t.message.contains("u0")),
            "failed check on Untested upstream must be UpstreamStatus, got {:?}",
            u1.taint_entries
        );
        let u2 = eval.card("t1", "u2").unwrap();
        assert!(
            u2.taint_entries
                .iter()
                .any(|t| t.kind == TaintKind::UpstreamStatus && t.message.contains("u0")),
            "upstream failed check must survive 2 hops & pending cap: {:?}",
            u2.taint_entries
        );
        // Hard blockers (`DeadDep`, `UpstreamStatus`) must sort ahead of `UpstreamPending`.
        let first_pending = u2
            .taint_entries
            .iter()
            .position(|t| t.kind == TaintKind::UpstreamPending)
            .unwrap();
        let dead_pos = u2
            .taint_entries
            .iter()
            .position(|t| t.kind == TaintKind::DeadDep)
            .unwrap();
        let fail_pos = u2
            .taint_entries
            .iter()
            .position(|t| t.kind == TaintKind::UpstreamStatus)
            .unwrap();
        assert!(dead_pos < first_pending && fail_pos < first_pending);
    }

    #[test]
    fn deep_mixed_taint_chain_caps_unverified_excerpts_and_upstream_status_preserving_blocks() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "scale-taints", "t1", VerificationMode::Informal)
            .unwrap();
        fs::create_dir_all(root.join("library/excerpts/s1")).unwrap();
        fs::write(
            root.join("library/index.toml"),
            "[sources.s1]\nkind = \"paper\"\ncitation = \"Paper 1\"\nprovenance = \"local_pdf\"\n",
        )
        .unwrap();

        // Build a 25-card active chain where each card cites a distinct draft excerpt and
        // c00..c23 are Falsified via referee FAIL, verifying O(1) inherited taint counts for both
        // `UnverifiedExcerpt` and `UpstreamStatus` while preserving blocking semantics.
        for i in 0..25usize {
            let ex_slug = format!("ex-{i:02}");
            fs::write(
                root.join(format!("library/excerpts/s1/{ex_slug}.md")),
                format!("+++\ntitle = \"Ex {i}\"\nstatus = \"draft\"\n+++\n\nVerbatim {i}.\n"),
            )
            .unwrap();
            let dep_line = if i == 0 {
                String::new()
            } else {
                format!("deps = [\"c{:02}\"]\n", i - 1)
            };
            fs::write(
                root.join(format!("threads/t1/cards/c{i:02}.md")),
                format!(
                    "+++\ntitle = \"Card {i}\"\nkind = \"claim\"\n{dep_line}sources = [\"s1#{ex_slug}\"]\n+++\n\n## Statement\nS{i}.\n\n## Proof\nP{i}.\n"
                ),
            )
            .unwrap();
        }
        let ws0 = Workspace::load(root).unwrap();
        let eval0 = evaluate_workspace(&ws0);
        for i in 0..24usize {
            let slug = format!("c{i:02}");
            let hash = eval0.card("t1", &slug).unwrap().merkle_hash.clone();
            ws0.save_evidence(
                "t1",
                &slug,
                &EvidenceFile {
                    referee: Some(RefereeRecord {
                        verdict: RefereeVerdict::Fail,
                        claim_hash: hash,
                        reviewer: "ref".into(),
                        driver: None,
                        model: None,
                        model_family: None,
                        effort: None,
                        notes: "fail".into(),
                        recorded_at: Utc::now(),
                        check_file_hashes: BTreeMap::new(),
                        unanchored_quote: false,
                        proof_audit: None,
                        check_audit: None,
                        excerpt_coverage: None,
                        eval_runs: Vec::new(),
                        provenance: None,
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        }
        let ws = Workspace::load(root).unwrap();
        let eval = evaluate_workspace(&ws);
        let tail = eval.card("t1", "c24").unwrap();

        let unv_ct = tail
            .taint_entries
            .iter()
            .filter(|t| t.kind == TaintKind::UnverifiedExcerpt)
            .count();
        let status_ct = tail
            .taint_entries
            .iter()
            .filter(|t| t.kind == TaintKind::UpstreamStatus)
            .count();
        assert!(
            unv_ct <= 8,
            "inherited UnverifiedExcerpt taints must be O(1) capped, got {unv_ct}: {:?}",
            tail.taint_entries
        );
        assert!(
            status_ct <= 8,
            "inherited UpstreamStatus taints must be O(1) capped, got {status_ct}: {:?}",
            tail.taint_entries
        );
        assert!(
            tail.taints
                .iter()
                .any(|m| m == "upstream (further unverified excerpts)"),
            "expected summary marker for overflow unverified excerpts: {:?}",
            tail.taints
        );
        assert!(
            tail.taints
                .iter()
                .any(|m| m == "upstream (further ancestors blocked)"),
            "expected summary marker for overflow upstream status: {:?}",
            tail.taints
        );
        assert!(tail.is_blocked(), "tail must remain blocked");
        assert!(!tail.is_ready(), "tail must not be ready");
        assert!(tail.inherited_human_signoff_count() > 0);
    }

    #[test]
    fn upstream_status_cap_preserves_taint_categories_and_never_escalates_caveats() {
        let td = tempfile::tempdir().unwrap();
        let root = td.path();
        init_workspace(root, "cat-cap-ws", "t1", VerificationMode::Informal).unwrap();

        let file_sha = "a".repeat(64);
        let content_hash = "b".repeat(64);
        fs::write(
            root.join("spools.toml"),
            format!(
                "[spools.p1]\npack_name = \"p1\"\nkind = \"autocrank\"\ntrust = \"trusted\"\nfile_sha256 = \"{file_sha}\"\ncontent_hash = \"{content_hash}\"\n"
            ),
        )
        .unwrap();

        // Pin 8 spool items: 7 unverified (Caveat UpstreamStatus) + 1 with a SuspectSource taint.
        let mut pins = BTreeMap::new();
        for i in 0..7 {
            pins.insert(
                format!("cav{i}"),
                crate::model::SpoolPinEntry {
                    kind: "claim".into(),
                    interface_hash: format!("{i:064x}"),
                    state: "unverified".into(),
                    taints: Vec::new(),
                    locator: String::new(),
                    title: format!("Caveat item {i}"),
                    waived_gap: false,
                },
            );
        }
        pins.insert(
            "susp0".into(),
            crate::model::SpoolPinEntry {
                kind: "claim".into(),
                interface_hash: "9".repeat(64),
                state: "verified".into(),
                taints: vec![crate::model::SpoolTaintEntry {
                    category: "suspect_source".into(),
                    message: "upstream suspect paper".into(),
                }],
                locator: String::new(),
                title: "Suspect item".into(),
                waived_gap: false,
            },
        );
        let pf = crate::model::SpoolPinsFile {
            pack_name: "p1".into(),
            spool_file_sha256: file_sha,
            pins,
            suspect: BTreeMap::new(),
        };
        let pin_dir = root.join(".evidence/_spools");
        fs::create_dir_all(&pin_dir).unwrap();
        fs::write(
            pin_dir.join("p1.json"),
            serde_json::to_string_pretty(&pf).unwrap(),
        )
        .unwrap();

        // Card A (clean Definition) depends on 7 caveat-only spool items -> non-blocking Caveat.
        let cav_deps: Vec<String> = (0..7).map(|i| format!("\"@p1/cav{i}\"")).collect();
        fs::write(
            root.join("threads/t1/cards/cav-def.md"),
            format!(
                "+++\ntitle = \"Caveat def\"\nkind = \"definition\"\ndeps = [{}]\n+++\n\n## Definition\nX.\n",
                cav_deps.join(", ")
            ),
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/cav-child.md"),
            "+++\ntitle = \"Caveat child\"\nkind = \"definition\"\ndeps = [\"cav-def\"]\n+++\n\n## Definition\nY.\n",
        )
        .unwrap();

        // Card B depends on 7 caveat items AND 1 SuspectSource item; child must keep SuspectSource.
        let mut mixed_deps = cav_deps;
        mixed_deps.push("\"@p1/susp0\"".into());
        fs::write(
            root.join("threads/t1/cards/susp-def.md"),
            format!(
                "+++\ntitle = \"Mixed def\"\nkind = \"definition\"\ndeps = [{}]\n+++\n\n## Definition\nM.\n",
                mixed_deps.join(", ")
            ),
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/susp-child.md"),
            "+++\ntitle = \"Mixed child\"\nkind = \"definition\"\ndeps = [\"susp-def\"]\n+++\n\n## Definition\nN.\n",
        )
        .unwrap();

        let ws = Workspace::load(root).unwrap();
        let eval = evaluate_workspace(&ws);

        let cav_child = eval.card("t1", "cav-child").unwrap();
        assert!(
            !cav_child.has_structural_taint(),
            "7 Caveat spool taints must NEVER escalate to Structural blocker: {:?}",
            cav_child.taint_entries
        );
        assert!(!cav_child.is_blocked(), "cav-child must not be blocked");
        assert!(cav_child.is_ready(), "cav-child must remain ready");
        assert!(
            cav_child
                .taints
                .iter()
                .any(|m| m == "upstream (further spool caveats)"),
            "expected Caveat summary marker: {:?}",
            cav_child.taints
        );

        let susp_child = eval.card("t1", "susp-child").unwrap();
        assert!(
            susp_child.has_suspect_taint(),
            "6+ Caveat UpstreamStatus taints must NOT erase SuspectSource UpstreamStatus taint: {:?}",
            susp_child.taint_entries
        );
    }
}
