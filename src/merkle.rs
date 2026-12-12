pub use crate::frontier::*;
use crate::library::{EffectiveExcerptStatus, parse_source_ref, resolve_excerpt_context_ref};
use crate::model::*;
use crate::workspace::{ThreadData, Workspace, safe_join};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::path::Path;

/// Canonicalize whitespace so minor line-wrap edits don't churn hashes,
/// while preserving every mathematical token and line-level structure.
pub(crate) fn canonicalize_text(s: &str) -> String {
    s.replace("\r\n", "\n")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

pub fn sha256_bytes(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex::encode(hasher.finalize())
}

pub fn sha256_file(path: &Path) -> Option<String> {
    fs::read(path).ok().map(|b| sha256_bytes(&b))
}

/// Canonical SHA-256 of a `claim` card's mathematical statement (`## Statement`),
/// used by `autocrank lock-statement` to detect unauthorized statement drift.
/// Internal helper: all callers must use `compute_card_statement_hash` so `CardKind`
/// changes always break an active lock.
fn compute_statement_hash(statement: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"autocrank-statement-v1\n");
    hasher.update(canonicalize_text(statement).as_bytes());
    hex::encode(hasher.finalize())
}

/// Kind-bound statement hash for `lock-statement`.
/// Keeps `CardKind::Claim` byte-for-byte identical to `compute_statement_hash` for backward
/// compatibility with existing locked claims while ensuring any `kind` flip (`claim ↔ definition`,
/// `claim ↔ example`, `definition ↔ example`) breaks an active statement lock.
pub fn compute_card_statement_hash(kind: CardKind, statement: &str) -> String {
    if kind == CardKind::Claim {
        return compute_statement_hash(statement);
    }
    let mut hasher = Sha256::new();
    hasher.update(b"autocrank-statement-v1\nKIND:");
    hasher.update(kind.label().as_bytes());
    hasher.update(b"\n");
    hasher.update(canonicalize_text(statement).as_bytes());
    hex::encode(hasher.finalize())
}

/// Parse a local (`card`) or cross-thread (`other-thread/card`) card reference.
pub fn parse_card_ref<'a>(default_thread: &'a str, raw: &'a str) -> (&'a str, &'a str) {
    let trimmed = raw.trim();
    if let Some((t, c)) = trimmed.split_once('/')
        && !t.is_empty()
        && !c.is_empty()
    {
        return (t, c);
    }
    (default_thread, trimmed)
}

/// Canonical workspace-wide identifier for a card (`thread/card`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct CardKey {
    pub thread: String,
    pub card: String,
}

impl CardKey {
    pub fn new(thread: impl Into<String>, card: impl Into<String>) -> Self {
        Self {
            thread: thread.into(),
            card: card.into(),
        }
    }

    pub fn display_for(&self, current_thread: &str) -> String {
        if self.thread == current_thread {
            self.card.clone()
        } else {
            format!("{}/{}", self.thread, self.card)
        }
    }
}

impl std::fmt::Display for CardKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.thread, self.card)
    }
}

/// Snapshot of on-disk SHA-256 hashes (including transitive local Lean import closures for
/// `formal_proof` checks) for every check script declared on a card.
pub fn current_check_file_hashes(thread: &ThreadData, doc: &ClaimDoc) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for ch in &doc.frontmatter.checks {
        let h = crate::lean::compute_check_file_hash(&thread.ws_root, &thread.dir, ch)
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

/// Evaluate the complete workspace-wide Merkle DAG and derived epistemic states across all threads.
/// Supports local (`lemma`) and cross-thread (`other-thread/lemma`) dependencies, two-tier conventions
/// (thread-local overriding optional workspace-root `conventions.toml`), `CardKind` (`claim`, `definition`,
/// `example`), unified `SRC` library excerpts (`context`, shared `conventions`, unhashed `## Notes`,
/// `suspect`), statement locks, non-destructive excerpt verification with legacy hash compatibility,
/// typed taint categories, and post-referee check script modification warnings.
/// Find every card participating in a directed dependency cycle (SCC of size >= 2 or self-loop)
/// over non-`DeadEnd` `deps` edges in deterministic O(V + E) time using Tarjan's SCC algorithm.
fn find_cycle_nodes(ws: &Workspace) -> BTreeSet<CardKey> {
    struct Tarjan<'a> {
        ws: &'a Workspace,
        next_index: usize,
        indices: BTreeMap<CardKey, usize>,
        lowlink: BTreeMap<CardKey, usize>,
        stack: Vec<CardKey>,
        on_stack: BTreeSet<CardKey>,
        cycles: BTreeSet<CardKey>,
    }

    impl Tarjan<'_> {
        fn strongconnect(&mut self, v: &CardKey) {
            let idx = self.next_index;
            self.next_index += 1;
            self.indices.insert(v.clone(), idx);
            self.lowlink.insert(v.clone(), idx);
            self.stack.push(v.clone());
            self.on_stack.insert(v.clone());

            let mut self_loop = false;
            if let Some(doc) = self.ws.card(&v.thread, &v.card)
                && doc.frontmatter.kind != CardKind::DeadEnd
            {
                let mut deps: Vec<CardKey> = doc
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
                for w in deps {
                    if w == *v {
                        self_loop = true;
                    }
                    if !self.indices.contains_key(&w) {
                        self.strongconnect(&w);
                        if let Some(w_low) = self.lowlink.get(&w).copied()
                            && let Some(v_low) = self.lowlink.get_mut(v)
                            && w_low < *v_low
                        {
                            *v_low = w_low;
                        }
                    } else if self.on_stack.contains(&w)
                        && let Some(w_idx) = self.indices.get(&w).copied()
                        && let Some(v_low) = self.lowlink.get_mut(v)
                        && w_idx < *v_low
                    {
                        *v_low = w_idx;
                    }
                }
            }

            if self.lowlink.get(v).copied() == Some(idx) {
                let mut scc = Vec::new();
                while let Some(w) = self.stack.pop() {
                    self.on_stack.remove(&w);
                    let done = w == *v;
                    scc.push(w);
                    if done {
                        break;
                    }
                }
                if scc.len() >= 2 || self_loop {
                    for node in scc {
                        self.cycles.insert(node);
                    }
                }
            }
        }
    }

    let mut tarjan = Tarjan {
        ws,
        next_index: 0,
        indices: BTreeMap::new(),
        lowlink: BTreeMap::new(),
        stack: Vec::new(),
        on_stack: BTreeSet::new(),
        cycles: BTreeSet::new(),
    };
    for (t_slug, td) in &ws.threads {
        for c_id in td.claims.keys() {
            let key = CardKey::new(t_slug, c_id);
            if !tarjan.indices.contains_key(&key) {
                tarjan.strongconnect(&key);
            }
        }
    }
    tarjan.cycles
}

struct CachedProofResolution {
    merkle_token: String,
    error_message: Option<String>,
}

fn resolve_proof_file_cached<'a>(
    cache: &'a mut BTreeMap<(String, String), CachedProofResolution>,
    thread_slug: &str,
    thread_dir: &Path,
    pf: &str,
) -> &'a CachedProofResolution {
    let cache_key = (thread_slug.to_string(), pf.to_string());
    cache.entry(cache_key).or_insert_with(|| {
        match crate::proof_file::resolve_proof_file(thread_dir, pf) {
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

pub fn evaluate_workspace(ws: &Workspace) -> WorkspaceEvaluation {
    let mut hashes: BTreeMap<CardKey, String> = BTreeMap::new();
    let mut legacy_hashes: BTreeMap<CardKey, String> = BTreeMap::new();
    let mut proof_cache: BTreeMap<(String, String), CachedProofResolution> = BTreeMap::new();
    let cycles = find_cycle_nodes(ws);

    // Legacy hashes can only differ from canonical hashes when the library contains an
    // `ExternalRef` source or an excerpt whose frontmatter status is not `verified`.
    let needs_legacy = ws
        .library
        .index
        .sources
        .values()
        .any(|s| s.provenance == SourceProvenance::ExternalRef)
        || ws
            .library
            .excerpts
            .values()
            .flat_map(|m| m.values())
            .any(|ex| ex.frontmatter.status != ExcerptStatus::Verified);

    // 1. Compute canonical (status-free excerpt) and optional legacy (status-included excerpt) Merkle hashes.
    for (t_slug, td) in &ws.threads {
        for c_id in td.claims.keys() {
            let key = CardKey::new(t_slug, c_id);
            compute_hash(ws, &key, false, &mut hashes, &cycles, &mut proof_cache);
            if needs_legacy {
                compute_hash(
                    ws,
                    &key,
                    true,
                    &mut legacy_hashes,
                    &cycles,
                    &mut proof_cache,
                );
            }
        }
    }

    // 2. Compute derived epistemic state and transitive typed taint propagation across threads.
    let derive_ctx = DeriveContext {
        ws,
        hashes: &hashes,
        legacy_hashes: &legacy_hashes,
        cycles: &cycles,
        proof_cache: &proof_cache,
    };
    let mut all_states: BTreeMap<CardKey, DerivedClaimState> = BTreeMap::new();
    for (t_slug, td) in &ws.threads {
        for c_id in td.claims.keys() {
            let key = CardKey::new(t_slug, c_id);
            let mut visiting = BTreeSet::new();
            derive_card(&derive_ctx, &key, &mut visiting, &mut all_states);
        }
    }

    // 3. Partition results back into per-thread evaluations + workspace diagnostics.
    let mut global_diags = ws.parse_errors.clone();
    global_diags.extend(ws.library.parse_errors.iter().cloned());

    let mut threads: BTreeMap<String, ThreadEvaluation> = BTreeMap::new();
    for (t_slug, td) in &ws.threads {
        let mut t_states = BTreeMap::new();
        let mut t_diags = ws.parse_errors.clone();
        t_diags.extend(td.parse_errors.iter().cloned());
        t_diags.extend(ws.library.parse_errors.iter().cloned());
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

fn compute_hash(
    ws: &Workspace,
    key: &CardKey,
    include_excerpt_status: bool,
    hashes: &mut BTreeMap<CardKey, String>,
    cycles: &BTreeSet<CardKey>,
    proof_cache: &mut BTreeMap<(String, String), CachedProofResolution>,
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

    // Mathematical payload ONLY: Statement/Definition/Example + Proof (Notes explicitly excluded!)
    hasher.update(b"STATEMENT:\n");
    hasher.update(canonicalize_text(&claim.statement_section).as_bytes());
    hasher.update(b"\nPROOF:\n");
    hasher.update(canonicalize_text(&claim.proof_section).as_bytes());

    // Optional external LaTeX/Typst proof file (whole file or `path#label` fragment)
    if let Some(ref pf) = claim.frontmatter.proof_file {
        hasher.update(b"\nPROOF_FILE:");
        hasher.update(pf.as_bytes());
        hasher.update(b":");
        let cached = resolve_proof_file_cached(proof_cache, &key.thread, &thread.dir, pf);
        hasher.update(cached.merkle_token.as_bytes());
    }

    // Sorted, normalized upstream dependency Merkle hashes (local or cross-thread)
    let mut dep_keys: Vec<(String, CardKey)> = claim
        .frontmatter
        .deps
        .iter()
        .map(|raw| {
            let (dt, dc) = parse_card_ref(&key.thread, raw);
            let dk = CardKey::new(dt, dc);
            let label = dk.display_for(&key.thread);
            (label, dk)
        })
        .collect();
    dep_keys.sort_by(|a, b| a.0.cmp(&b.0));
    dep_keys.dedup_by(|a, b| a.1 == b.1);

    for (dep_label, dk) in &dep_keys {
        if claim.frontmatter.kind == CardKind::DeadEnd {
            // DEAD cards record which premises they branched from, without pulling live
            // upstream proof edits into their own check-witness Merkle hash.
            hasher.update(b"\nDEAD_DEP:");
            hasher.update(dep_label.as_bytes());
        } else {
            let dh = compute_hash(ws, dk, include_excerpt_status, hashes, cycles, proof_cache);
            hasher.update(b"\nDEP:");
            hasher.update(dep_label.as_bytes());
            hasher.update(b"=");
            hasher.update(dh.as_bytes());
        }
    }

    // Referenced conventions (thread-local overriding optional workspace-root `conventions.toml`)
    let mut conv_ids = claim.frontmatter.conventions.clone();
    conv_ids.sort();
    conv_ids.dedup();
    for cid in &conv_ids {
        hasher.update(b"\nCONV:");
        hasher.update(cid.as_bytes());
        hasher.update(b"=");
        if let Some((cv, _is_shared)) = ws.resolve_convention(&key.thread, cid) {
            hasher.update(canonicalize_text(&cv.symbol).as_bytes());
            hasher.update(b"|");
            hasher.update(canonicalize_text(&cv.definition).as_bytes());
            if let Some(ref sn) = cv.source_notation
                && !sn.trim().is_empty()
            {
                hasher.update(b"|SRC:");
                hasher.update(canonicalize_text(sn).as_bytes());
            }
        } else {
            hasher.update(b"MISSING_CONV");
        }
    }

    // Cited sources (thread-local `sources.toml` OR repo-wide `library/`, plus pinned `#excerpt` text)
    let mut src_ids = claim.frontmatter.sources.clone();
    src_ids.sort();
    src_ids.dedup();
    for raw_ref in &src_ids {
        let (sid, ex_opt) = parse_source_ref(raw_ref);
        hasher.update(b"\nSRC:");
        hasher.update(raw_ref.as_bytes());
        hasher.update(b"=");
        match ws.resolve_source(&thread.slug, sid) {
            Some(crate::workspace::ResolvedSource::ThreadLocal(src)) => {
                hasher.update(src.provenance.label().as_bytes());
                hasher.update(b"|");
                hasher.update(canonicalize_text(&src.citation).as_bytes());
            }
            Some(crate::workspace::ResolvedSource::Library(lsrc)) => {
                // Normalize ExternalRef to local_pdf on canonical excerpt-pinned citations so
                // later attaching a local PDF copy never stales existing passing checks or referee PASSes.
                let prov_lbl = if !include_excerpt_status
                    && ex_opt.is_some()
                    && lsrc.provenance == SourceProvenance::ExternalRef
                {
                    SourceProvenance::LocalPdf.label()
                } else {
                    lsrc.provenance.label()
                };
                hasher.update(prov_lbl.as_bytes());
                hasher.update(b"|");
                hasher.update(canonicalize_text(&lsrc.citation).as_bytes());
            }
            None => {
                hasher.update(b"MISSING_SRC");
            }
        }
        if let Some(ex_slug) = ex_opt {
            hasher.update(b"|EX:");
            if let Some(ex_doc) = ws.library.excerpts.get(sid).and_then(|m| m.get(ex_slug)) {
                // Canonical hash uses a fixed `verified` prefix so human excerpt verification
                // on unchanged text never invalidates downstream Merkle hashes (while already-verified
                // repos keep byte-for-byte identical SHA-256 hashes). Legacy mode preserves the
                // old status-dependent hash for read-time backward compatibility.
                let status_lbl = if include_excerpt_status {
                    ex_doc.frontmatter.status.label()
                } else {
                    "verified"
                };
                hasher.update(status_lbl.as_bytes());
                hasher.update(b":");
                hasher.update(canonicalize_text(&ex_doc.verbatim_body).as_bytes());
                let mut seen_ctx = BTreeSet::new();
                if let Some(ref ae) = claim.frontmatter.audited_excerpt {
                    let (ae_sid, ae_ex) = parse_source_ref(ae);
                    if let Some(ae_slug) = ae_ex {
                        seen_ctx.insert((ae_sid.to_string(), ae_slug.to_string()));
                    }
                }
                seen_ctx.insert((sid.to_string(), ex_slug.to_string()));
                hash_excerpt_extras(
                    ws,
                    sid,
                    ex_doc,
                    include_excerpt_status,
                    &mut seen_ctx,
                    &mut hasher,
                );
            } else {
                hasher.update(b"MISSING_EXCERPT");
            }
        }
    }

    // Note: check script contents are NOT folded into the card's mathematical Merkle hash.
    // Instead, each CheckReceipt validates both `claim_hash == merkle_hash` and
    // `file_hash == current_check_file_hash` so tweaking a script only stales that check
    // (and triggers `check_modified_since_referee` warning) without invalidating downstream proofs.

    let digest = hex::encode(hasher.finalize());
    hashes.insert(key.clone(), digest.clone());
    digest
}

fn hash_excerpt_extras(
    ws: &Workspace,
    sid: &str,
    ex_doc: &ExcerptDoc,
    include_excerpt_status: bool,
    seen_ctx: &mut BTreeSet<(String, String)>,
    hasher: &mut Sha256,
) {
    // Excerpt-scoped workspace-root shared conventions (excluding `suspect` and `## Notes`).
    if !ex_doc.frontmatter.conventions.is_empty() {
        let mut cids = ex_doc.frontmatter.conventions.clone();
        cids.sort();
        cids.dedup();
        for cid in &cids {
            hasher.update(b"\nEX_CONV:");
            hasher.update(cid.as_bytes());
            hasher.update(b"=");
            if let Some(cv) = ws.conventions.symbols.get(cid) {
                hasher.update(canonicalize_text(&cv.symbol).as_bytes());
                hasher.update(b"|");
                hasher.update(canonicalize_text(&cv.definition).as_bytes());
                if let Some(ref sn) = cv.source_notation
                    && !sn.trim().is_empty()
                {
                    hasher.update(b"|SRC:");
                    hasher.update(canonicalize_text(sn).as_bytes());
                }
            } else {
                hasher.update(b"MISSING_SHARED_CONV");
            }
        }
    }

    // Transitive cycle-guarded excerpt-to-excerpt context links inside `library/`.
    if !ex_doc.frontmatter.context.is_empty() {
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
        for (csid, cex) in ctx_refs {
            hasher.update(b"\nEX_CTX:");
            hasher.update(csid.as_bytes());
            hasher.update(b"#");
            hasher.update(cex.as_bytes());
            hasher.update(b"=");
            if !seen_ctx.insert((csid.clone(), cex.clone())) {
                hasher.update(b"CYCLE");
                continue;
            }
            if let Some(c_doc) = ws.library.excerpts.get(&csid).and_then(|m| m.get(&cex)) {
                let status_lbl = if include_excerpt_status {
                    c_doc.frontmatter.status.label()
                } else {
                    "verified"
                };
                hasher.update(status_lbl.as_bytes());
                hasher.update(b":");
                hasher.update(canonicalize_text(&c_doc.verbatim_body).as_bytes());
                hash_excerpt_extras(ws, &csid, c_doc, include_excerpt_status, seen_ctx, hasher);
            } else {
                hasher.update(b"MISSING_EXCERPT");
            }
        }
    }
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

/// Re-stamp `.evidence/` receipts whose `claim_hash` cryptographically matched a card's
/// pre-flip `legacy_merkle_hash` onto its unchanged canonical `merkle_hash` after an excerpt
/// status flip (or via `autocrank migrate-hashes`). Never re-stamps if `merkle_hash` changed.
pub fn restamp_legacy_receipts(
    ws: &Workspace,
    pre_eval: &WorkspaceEvaluation,
    post_eval: &WorkspaceEvaluation,
) -> anyhow::Result<usize> {
    let mut updated_cards = 0usize;
    for (t_slug, td) in &ws.threads {
        let Some(pre_te) = pre_eval.threads.get(t_slug) else {
            continue;
        };
        let Some(post_te) = post_eval.threads.get(t_slug) else {
            continue;
        };
        for c_id in td.claims.keys() {
            let (Some(pre_st), Some(post_st)) = (pre_te.states.get(c_id), post_te.states.get(c_id))
            else {
                continue;
            };
            // Only re-stamp when the mathematical content (canonical hash) is strictly identical.
            if pre_st.merkle_hash != post_st.merkle_hash {
                continue;
            }
            let Some(ref old_legacy) = pre_st.legacy_merkle_hash else {
                continue;
            };
            let Some(_ev) = td.evidence.get(c_id) else {
                continue;
            };
            let canon = &post_st.merkle_hash;
            let did_update = ws.update_evidence_strict_if_changed(t_slug, c_id, |next_ev| {
                let mut changed = false;

                for rec in next_ev.checks.values_mut() {
                    if &rec.claim_hash == old_legacy {
                        rec.claim_hash = canon.clone();
                        changed = true;
                    }
                }
                let old_ref_finding_hash = next_ev.referee.as_ref().map(|r| r.finding_hash());
                if let Some(ref mut r) = next_ev.referee
                    && &r.claim_hash == old_legacy
                {
                    r.claim_hash = canon.clone();
                    changed = true;
                }
                for p in &mut next_ev.referee_passes {
                    if &p.claim_hash == old_legacy {
                        p.claim_hash = canon.clone();
                        changed = true;
                    }
                }
                let new_ref_finding_hash = next_ev.referee.as_ref().map(|r| r.finding_hash());
                if let Some(ref mut h) = next_ev.human_signoff {
                    if &h.claim_hash == old_legacy {
                        h.claim_hash = canon.clone();
                        changed = true;
                    }
                    if &h.claim_hash == canon
                        && let (Some(old_fh), Some(new_fh)) =
                            (&old_ref_finding_hash, &new_ref_finding_hash)
                        && old_fh != new_fh
                        && h.waived_referee_gap_hash.as_deref() == Some(old_fh.as_str())
                    {
                        h.waived_referee_gap_hash = Some(new_fh.clone());
                        changed = true;
                    }
                }

                Ok((changed, changed))
            })?;

            if did_update {
                updated_cards += 1;
            }
        }
    }
    Ok(updated_cards)
}

fn push_taint_entry(entries: &mut Vec<TaintEntry>, entry: TaintEntry) {
    if let Some(existing) = entries
        .iter_mut()
        .find(|e| e.category == entry.category && e.message == entry.message)
    {
        if entry.direct && !existing.direct {
            existing.direct = true;
            existing.origin = None;
        }
        if existing.excerpt_ref.is_none() && entry.excerpt_ref.is_some() {
            existing.excerpt_ref = entry.excerpt_ref;
        }
        return;
    }
    entries.push(entry);
}

fn collect_excerpt_taints(
    ws: &Workspace,
    sid: &str,
    ex_slug: &str,
    d: &ExcerptDoc,
    seen_ctx: &mut BTreeSet<(String, String)>,
    taint_entries: &mut Vec<TaintEntry>,
    diagnostics: &mut Vec<String>,
) {
    if d.frontmatter.suspect {
        push_taint_entry(
            taint_entries,
            TaintEntry {
                category: TaintCategory::SuspectSource,
                kind: TaintKind::SuspectSource,
                message: format!("suspect source: {sid}#{ex_slug}"),
                direct: true,
                origin: None,
                excerpt_ref: Some((sid.to_string(), ex_slug.to_string())),
            },
        );
    }

    match ws.library.effective_excerpt_status(sid, ex_slug) {
        EffectiveExcerptStatus::UnreadableReceipt => {
            diagnostics.push(format!(
                "library excerpt `{sid}#{ex_slug}` has unreadable verification receipt"
            ));
            push_taint_entry(
                taint_entries,
                TaintEntry {
                    category: TaintCategory::HumanSignoff,
                    kind: TaintKind::InvalidExcerptReceipt,
                    message: format!("unreadable receipt: {sid}#{ex_slug}"),
                    direct: true,
                    origin: None,
                    excerpt_ref: Some((sid.to_string(), ex_slug.to_string())),
                },
            );
        }
        EffectiveExcerptStatus::ModifiedAfterVerify => {
            diagnostics.push(format!(
                "library excerpt `{sid}#{ex_slug}` modified after verification"
            ));
            push_taint_entry(
                taint_entries,
                TaintEntry {
                    category: TaintCategory::HumanSignoff,
                    kind: TaintKind::ModifiedExcerpt,
                    message: format!("modified after verify: {sid}#{ex_slug}"),
                    direct: true,
                    origin: None,
                    excerpt_ref: Some((sid.to_string(), ex_slug.to_string())),
                },
            );
        }
        EffectiveExcerptStatus::MissingReceipt => {
            diagnostics.push(format!(
                "library excerpt `{sid}#{ex_slug}` is marked verified without a receipt in `.evidence/_excerpts/` (re-verify or run `autocrank migrate-hashes` in an interactive terminal)"
            ));
            push_taint_entry(
                taint_entries,
                TaintEntry {
                    category: TaintCategory::HumanSignoff,
                    kind: TaintKind::MissingExcerptReceipt,
                    message: format!("missing receipt: {sid}#{ex_slug}"),
                    direct: true,
                    origin: None,
                    excerpt_ref: Some((sid.to_string(), ex_slug.to_string())),
                },
            );
        }
        EffectiveExcerptStatus::Draft | EffectiveExcerptStatus::OcrUnverified => {
            push_taint_entry(
                taint_entries,
                TaintEntry {
                    category: TaintCategory::HumanSignoff,
                    kind: TaintKind::UnverifiedExcerpt,
                    message: format!("{} excerpt: {sid}#{ex_slug}", d.frontmatter.status.label()),
                    direct: true,
                    origin: None,
                    excerpt_ref: Some((sid.to_string(), ex_slug.to_string())),
                },
            );
        }
        EffectiveExcerptStatus::Verified | EffectiveExcerptStatus::Missing => {}
    }

    for cid in &d.frontmatter.conventions {
        if !ws.conventions.symbols.contains_key(cid) {
            diagnostics.push(format!(
                "excerpt `{sid}#{ex_slug}` references undefined shared convention `{cid}`"
            ));
            push_taint_entry(
                taint_entries,
                TaintEntry {
                    category: TaintCategory::Structural,
                    kind: TaintKind::BrokenReference,
                    message: format!("undefined convention: {cid} (on {sid}#{ex_slug})"),
                    direct: true,
                    origin: None,
                    excerpt_ref: Some((sid.to_string(), ex_slug.to_string())),
                },
            );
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
                push_taint_entry(
                    taint_entries,
                    TaintEntry {
                        category: TaintCategory::Caveat,
                        kind: TaintKind::SourceCaveat,
                        message: format!("{} source: {csid}", lsrc.provenance.label()),
                        direct: true,
                        origin: None,
                        excerpt_ref: None,
                    },
                );
            }
            collect_excerpt_taints(ws, csid, cex, c_doc, seen_ctx, taint_entries, diagnostics);
        } else {
            diagnostics.push(format!(
                "missing context excerpt `{csid}#{cex}` referenced by `{sid}#{ex_slug}`"
            ));
            push_taint_entry(
                taint_entries,
                TaintEntry {
                    category: TaintCategory::Structural,
                    kind: TaintKind::BrokenReference,
                    message: format!("missing excerpt: {csid}#{cex}"),
                    direct: true,
                    origin: None,
                    excerpt_ref: Some((csid.to_string(), cex.to_string())),
                },
            );
        }
    }
}

fn flagged_reason_and_tone(
    taint_entries: &[TaintEntry],
    has_failed_check: bool,
) -> (&'static str, BadgeTone) {
    if has_failed_check {
        return ("check failed", BadgeTone::Error);
    }
    if taint_entries
        .iter()
        .any(|t| t.category == TaintCategory::SuspectSource)
    {
        return ("suspect source", BadgeTone::Error);
    }
    if taint_entries
        .iter()
        .any(|t| t.direct && t.kind == TaintKind::CorruptEvidence)
    {
        return ("corrupt receipt", BadgeTone::Error);
    }
    if taint_entries
        .iter()
        .any(|t| t.direct && t.kind == TaintKind::StatementLockBroken)
    {
        return ("lock broken", BadgeTone::Error);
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

struct DeriveContext<'a> {
    ws: &'a Workspace,
    hashes: &'a BTreeMap<CardKey, String>,
    legacy_hashes: &'a BTreeMap<CardKey, String>,
    cycles: &'a BTreeSet<CardKey>,
    proof_cache: &'a BTreeMap<(String, String), CachedProofResolution>,
}

#[derive(Default)]
struct CardTaintAcc {
    entries: Vec<TaintEntry>,
    diagnostics: Vec<String>,
}

struct CardEvidenceSummary {
    has_failed_falsify: bool,
    has_passed_falsification: bool,
    has_passed_formal: bool,
    has_passed_sanity: bool,
    has_any_passed_check: bool,
    has_failed_check: bool,
    referee_current: bool,
    referee_stale: bool,
    referee_verdict: Option<RefereeVerdict>,
    human_current: bool,
    human_stale: bool,
    referee_gap_waived: bool,
    check_modified_since_referee: bool,
}

fn push_direct_structural_ref_error(acc: &mut CardTaintAcc, msg: String) {
    acc.diagnostics.push(msg.clone());
    push_taint_entry(
        &mut acc.entries,
        TaintEntry {
            category: TaintCategory::Structural,
            kind: TaintKind::BrokenReference,
            message: msg,
            direct: true,
            origin: None,
            excerpt_ref: None,
        },
    );
}

/// Phase 1 of `derive_card`: validate locks, corrupt evidence, proof_file, conventions,
/// cited sources/excerpts, audited_excerpt, check paths, and lean_file.
fn validate_card_references(
    ctx: &DeriveContext<'_>,
    key: &CardKey,
    thread: &ThreadData,
    claim: &ClaimDoc,
    statement_lock_broken: bool,
    acc: &mut CardTaintAcc,
) {
    let ws = ctx.ws;
    if statement_lock_broken {
        acc.diagnostics.push(
            "statement lock broken: statement changed while locked (revert edit or run `autocrank lock-statement --unlock`)".into(),
        );
        push_taint_entry(
            &mut acc.entries,
            TaintEntry {
                category: TaintCategory::Structural,
                kind: TaintKind::StatementLockBroken,
                message: "statement lock broken".into(),
                direct: true,
                origin: None,
                excerpt_ref: None,
            },
        );
    }

    if let Some(ev_err) = thread.invalid_evidence.get(&key.card) {
        acc.diagnostics.push(format!(
            "corrupt evidence receipt `.evidence/{}/{}.json`: {ev_err}",
            key.thread, key.card
        ));
        push_taint_entry(
            &mut acc.entries,
            TaintEntry {
                category: TaintCategory::Structural,
                kind: TaintKind::CorruptEvidence,
                message: format!("corrupt evidence receipt: {ev_err}"),
                direct: true,
                origin: None,
                excerpt_ref: None,
            },
        );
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
            push_taint_entry(
                &mut acc.entries,
                TaintEntry {
                    category: TaintCategory::Structural,
                    kind: TaintKind::BrokenProofFile,
                    message: msg,
                    direct: true,
                    origin: None,
                    excerpt_ref: None,
                },
            );
        }
    }
    for cid in &claim.frontmatter.conventions {
        if ws.resolve_convention(&key.thread, cid).is_none() {
            acc.diagnostics
                .push(format!("undefined convention `{cid}`"));
            push_taint_entry(
                &mut acc.entries,
                TaintEntry {
                    category: TaintCategory::Structural,
                    kind: TaintKind::BrokenReference,
                    message: format!("undefined convention: {cid}"),
                    direct: true,
                    origin: None,
                    excerpt_ref: None,
                },
            );
        }
    }
    for raw_ref in &claim.frontmatter.sources {
        let (sid, ex_opt) = parse_source_ref(raw_ref);
        let excerpt_doc =
            ex_opt.and_then(|ex| ws.library.excerpts.get(sid).and_then(|m| m.get(ex)));
        let excerpt_pinned_existing = excerpt_doc.is_some();

        if let Some(ex_slug) = ex_opt {
            match excerpt_doc {
                None => {
                    acc.diagnostics
                        .push(format!("missing library excerpt `{sid}#{ex_slug}`"));
                    push_taint_entry(
                        &mut acc.entries,
                        TaintEntry {
                            category: TaintCategory::Structural,
                            kind: TaintKind::BrokenReference,
                            message: format!("missing excerpt: {sid}#{ex_slug}"),
                            direct: true,
                            origin: None,
                            excerpt_ref: Some((sid.to_string(), ex_slug.to_string())),
                        },
                    );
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
                    collect_excerpt_taints(
                        ws,
                        sid,
                        ex_slug,
                        d,
                        &mut seen_ctx,
                        &mut acc.entries,
                        &mut acc.diagnostics,
                    );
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
                    push_taint_entry(
                        &mut acc.entries,
                        TaintEntry {
                            category: cat,
                            kind: tk,
                            message: format!("{} source: {sid}", src.provenance.label()),
                            direct: true,
                            origin: None,
                            excerpt_ref: None,
                        },
                    );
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
                    push_taint_entry(
                        &mut acc.entries,
                        TaintEntry {
                            category: cat,
                            kind: tk,
                            message: format!("{} source: {sid}", lsrc.provenance.label()),
                            direct: true,
                            origin: None,
                            excerpt_ref: None,
                        },
                    );
                }
            }
            None => {
                acc.diagnostics.push(format!("undefined source `{sid}`"));
                push_taint_entry(
                    &mut acc.entries,
                    TaintEntry {
                        category: TaintCategory::Structural,
                        kind: TaintKind::BrokenReference,
                        message: format!("missing source: {sid}"),
                        direct: true,
                        origin: None,
                        excerpt_ref: None,
                    },
                );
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

/// Phase 2 of `derive_card`: recursively derive upstream deps and propagate typed taints.
fn propagate_upstream_taints(
    ctx: &DeriveContext<'_>,
    key: &CardKey,
    claim: &ClaimDoc,
    visiting: &mut BTreeSet<CardKey>,
    states: &mut BTreeMap<CardKey, DerivedClaimState>,
    acc: &mut CardTaintAcc,
) {
    let kind = claim.frontmatter.kind;
    for raw_dep in &claim.frontmatter.deps {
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
            push_taint_entry(
                &mut acc.entries,
                TaintEntry {
                    category: TaintCategory::Structural,
                    kind: TaintKind::BrokenReference,
                    message: format!("missing upstream: {dep_disp}"),
                    direct: true,
                    origin: None,
                    excerpt_ref: None,
                },
            );
            continue;
        }
        if kind == CardKind::DeadEnd {
            continue;
        }
        let up = derive_card(ctx, &dk, visiting, states);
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
            push_taint_entry(
                &mut acc.entries,
                TaintEntry {
                    category: TaintCategory::Structural,
                    kind: TaintKind::DeadDep,
                    message: format!("depends on DEAD card: {dep_disp}"),
                    direct: true,
                    origin: Some(dk.to_string()),
                    excerpt_ref: None,
                },
            );
            continue;
        }
        if claim.frontmatter.lifecycle == Lifecycle::Active
            && let Some(dep_doc) = ctx.ws.card(dep_t, dep_c)
            && dep_doc.frontmatter.lifecycle != Lifecycle::Active
        {
            push_taint_entry(
                &mut acc.entries,
                TaintEntry {
                    category: TaintCategory::Structural,
                    kind: TaintKind::UpstreamStatus,
                    message: format!("upstream {dep_disp} ({})", dep_doc.frontmatter.lifecycle),
                    direct: false,
                    origin: Some(dk.to_string()),
                    excerpt_ref: None,
                },
            );
        } else if !up_clean_role {
            push_taint_entry(
                &mut acc.entries,
                TaintEntry {
                    category: TaintCategory::Structural,
                    kind: TaintKind::UpstreamStatus,
                    message: format!("upstream {dep_disp} ({})", up.label.to_lowercase()),
                    direct: false,
                    origin: Some(dk.to_string()),
                    excerpt_ref: None,
                },
            );
        } else if up.has_failed_check {
            push_taint_entry(
                &mut acc.entries,
                TaintEntry {
                    category: TaintCategory::Structural,
                    kind: TaintKind::UpstreamStatus,
                    message: format!("upstream {dep_disp} (check failed)"),
                    direct: false,
                    origin: Some(dk.to_string()),
                    excerpt_ref: None,
                },
            );
        }
        for ut in &up.taint_entries {
            let normalized = if dep_t != key.thread && ut.kind == TaintKind::UpstreamStatus {
                let tail = ut
                    .message
                    .find(" (")
                    .map(|idx| &ut.message[idx..])
                    .unwrap_or("");
                let disp = if let Some(ref orig) = ut.origin {
                    let (ot, oc) = parse_card_ref(dep_t, orig);
                    CardKey::new(ot, oc).display_for(&key.thread)
                } else {
                    dk.display_for(&key.thread)
                };
                format!("upstream {disp}{tail}")
            } else {
                ut.message.clone()
            };
            push_taint_entry(
                &mut acc.entries,
                TaintEntry {
                    category: ut.category,
                    kind: ut.kind,
                    message: normalized,
                    direct: false,
                    origin: ut.origin.clone().or_else(|| Some(dk.to_string())),
                    excerpt_ref: ut.excerpt_ref.clone(),
                },
            );
        }
    }
}

/// Phase 3 of `derive_card`: evaluate bound checks, referee receipt, human sign-off, and
/// evidence-level structural taints (duplicate check IDs, formal thread requirements, waivers).
fn evaluate_card_evidence(
    thread: &ThreadData,
    claim: &ClaimDoc,
    ev: Option<&EvidenceFile>,
    merkle_hash: &str,
    legacy_merkle_hash: Option<&str>,
    acc: &mut CardTaintAcc,
) -> CardEvidenceSummary {
    let kind = claim.frontmatter.kind;
    let matches_receipt = |rec_hash: &str| -> bool {
        rec_hash == merkle_hash || legacy_merkle_hash == Some(rec_hash)
    };

    let mut has_failed_falsify = false;
    let mut has_passed_falsification = false;
    let mut has_passed_formal = false;
    let mut has_passed_sanity = false;
    let mut has_any_passed_check = false;
    let mut has_failed_check = false;

    let cur_check_hashes = current_check_file_hashes(thread, claim);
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
        push_taint_entry(
            &mut acc.entries,
            TaintEntry {
                category: TaintCategory::Structural,
                kind: TaintKind::DuplicateCheckId,
                message: format!("duplicate check id `{dup_id}`"),
                direct: true,
                origin: None,
                excerpt_ref: None,
            },
        );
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
                    if !(kind == CardKind::DeadEnd && ch.kind == CheckKind::Falsification) {
                        has_failed_check = true;
                    }
                    if ch.kind == CheckKind::Falsification {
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
    let referee_verdict = referee.map(|r| r.verdict);

    let check_modified_since_referee = referee_current
        && referee.is_some_and(|rr| {
            if rr.check_file_hashes.is_empty() {
                claim
                    .frontmatter
                    .checks
                    .iter()
                    .any(|c| c.kind == CheckKind::FormalProof)
            } else {
                cur_check_hashes != rr.check_file_hashes
            }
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
        push_taint_entry(
            &mut acc.entries,
            TaintEntry {
                category: TaintCategory::Structural,
                kind: TaintKind::MissingFormalCheck,
                message: "formal thread missing passing formal_proof check".into(),
                direct: true,
                origin: None,
                excerpt_ref: None,
            },
        );
    }
    if kind == CardKind::Claim && has_passed_formal && check_modified_since_referee {
        push_taint_entry(
            &mut acc.entries,
            TaintEntry {
                category: TaintCategory::Structural,
                kind: TaintKind::FormalCheckModified,
                message: "formal check added or modified since last referee pass".into(),
                direct: true,
                origin: None,
                excerpt_ref: None,
            },
        );
    }
    let referee_gap_waived = kind == CardKind::Claim
        && human_current
        && referee_current
        && referee.is_some_and(|r| {
            r.verdict == RefereeVerdict::Gap
                && human.is_some_and(|h| {
                    !h.note.trim().is_empty()
                        && h.waived_referee_gap_hash.as_deref() == Some(r.finding_hash().as_str())
                })
        });
    if kind == CardKind::Claim
        && human_current
        && referee_current
        && referee_verdict == Some(RefereeVerdict::Gap)
        && !referee_gap_waived
    {
        push_taint_entry(
            &mut acc.entries,
            TaintEntry {
                category: TaintCategory::Structural,
                kind: TaintKind::OpenRefereeGap,
                message: "open referee gap on current hash".into(),
                direct: true,
                origin: None,
                excerpt_ref: None,
            },
        );
    }
    if kind == CardKind::Claim
        && human_current
        && referee_current
        && referee_verdict == Some(RefereeVerdict::Abstain)
        && human.is_some_and(|h| h.note.trim().is_empty())
    {
        push_taint_entry(
            &mut acc.entries,
            TaintEntry {
                category: TaintCategory::Structural,
                kind: TaintKind::AbstainSignoffNoteRequired,
                message: "referee abstained (sign-off note required)".into(),
                direct: true,
                origin: None,
                excerpt_ref: None,
            },
        );
    }

    CardEvidenceSummary {
        has_failed_falsify,
        has_passed_falsification,
        has_passed_formal,
        has_passed_sanity,
        has_any_passed_check,
        has_failed_check,
        referee_current,
        referee_stale,
        referee_verdict,
        human_current,
        human_stale,
        referee_gap_waived,
        check_modified_since_referee,
    }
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
            if ev.has_failed_falsify || ev.has_passed_sanity {
                ("Dead end (cx witness)".into(), BadgeTone::Muted, false)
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
        EpistemicState::Stale => ("Stale (edited)".into(), BadgeTone::Warning, false),
        EpistemicState::RefereeGap => ("Referee gap".into(), BadgeTone::Warning, false),
        EpistemicState::RefereeAbstain => ("Referee abstained".into(), BadgeTone::Warning, false),
        EpistemicState::NeedsReferee => ("Needs referee".into(), BadgeTone::Warning, false),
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

fn derive_card(
    ctx: &DeriveContext<'_>,
    key: &CardKey,
    visiting: &mut BTreeSet<CardKey>,
    states: &mut BTreeMap<CardKey, DerivedClaimState>,
) -> DerivedClaimState {
    if let Some(st) = states.get(key) {
        return st.clone();
    }

    let thread = &ctx.ws.threads[&key.thread];
    let claim = &thread.claims[&key.card];
    let kind = claim.frontmatter.kind;
    let statement_hash = compute_card_statement_hash(kind, &claim.statement_section);
    let merkle_hash = ctx
        .hashes
        .get(key)
        .cloned()
        .unwrap_or_else(|| "0000000".into());
    let legacy_merkle_hash = ctx
        .legacy_hashes
        .get(key)
        .filter(|lh| *lh != &merkle_hash)
        .cloned();
    let short_hash = merkle_hash.chars().take(7).collect::<String>();

    let ev = thread.evidence.get(&key.card);
    let statement_locked = ev
        .and_then(|e| e.locked_statement_hash.as_deref())
        .is_some();
    let statement_lock_broken = ev
        .and_then(|e| e.locked_statement_hash.as_deref())
        .is_some_and(|lh| lh != statement_hash);

    if ctx.cycles.contains(key) || !visiting.insert(key.clone()) {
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
            short_hash,
            statement_hash,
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
        };
        states.insert(key.clone(), st.clone());
        return st;
    }

    let mut acc = CardTaintAcc::default();
    validate_card_references(ctx, key, thread, claim, statement_lock_broken, &mut acc);
    propagate_upstream_taints(ctx, key, claim, visiting, states, &mut acc);
    let ev_summary = evaluate_card_evidence(
        thread,
        claim,
        ev,
        &merkle_hash,
        legacy_merkle_hash.as_deref(),
        &mut acc,
    );
    let (state, label, tone, is_clean_green) = classify_epistemic_state(
        kind,
        &ev_summary,
        &acc,
        statement_lock_broken,
        thread.invalid_evidence.contains_key(&key.card),
    );
    let taints: Vec<String> = acc.entries.iter().map(|e| e.message.clone()).collect();

    visiting.remove(key);
    let st = DerivedClaimState {
        merkle_hash,
        legacy_merkle_hash,
        short_hash,
        statement_hash,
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
            && (ev_summary.has_failed_falsify || ev_summary.has_passed_sanity),
        has_failed_check: ev_summary.has_failed_check,
        statement_locked,
        statement_lock_broken,
        check_modified_since_referee: ev_summary.check_modified_since_referee,
    };
    states.insert(key.clone(), st.clone());
    st
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::{
        Workspace, add_convention, add_shared_convention, create_card, create_thread,
        init_workspace, lock_card_statement,
    };
    use chrono::Utc;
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
                }),
                referee_passes: Vec::new(),
                human_signoff: Some(HumanSignoff {
                    claim_hash: h1.clone(),
                    note: "verified".into(),
                    signed_at: Utc::now(),
                    signed_by: None,
                    had_override_warnings: vec![],
                    waived_referee_gap_hash: None,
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
        assert!(st2.is_clean_green);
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
        let ev1 = evaluate_workspace(&ws1);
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
                }),
                ..Default::default()
            },
        )
        .unwrap();

        // Verify excerpt side-by-side -> taint clears, canonical Merkle hash stays STABLE,
        // and the legacy referee receipt is re-stamped cleanly without staling!
        crate::library::set_excerpt_status(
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
        let ev1 = evaluate_workspace(&ws1);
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
    fn next_frontier_orders_bottom_up_by_priority_and_unblocks_count() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "test", "t1", VerificationMode::Hybrid).unwrap();
        // leaf-big unblocks mid -> top (2 downstream)
        // leaf-small unblocks nothing (0 downstream)
        create_card(dir.path(), "t1", "leaf-big", "Big Leaf", CardKind::Claim).unwrap();
        create_card(
            dir.path(),
            "t1",
            "leaf-small",
            "Small Leaf",
            CardKind::Claim,
        )
        .unwrap();
        create_card(dir.path(), "t1", "mid", "Mid Lemma", CardKind::Claim).unwrap();
        create_card(dir.path(), "t1", "top", "Top Theorem", CardKind::Claim).unwrap();

        let mid_p = dir.path().join("threads/t1/cards/mid.md");
        fs::write(
            &mid_p,
            fs::read_to_string(&mid_p)
                .unwrap()
                .replace("deps = []", "deps = [\"leaf-big\"]"),
        )
        .unwrap();
        let top_p = dir.path().join("threads/t1/cards/top.md");
        fs::write(
            &top_p,
            fs::read_to_string(&top_p)
                .unwrap()
                .replace("deps = []", "deps = [\"mid\"]"),
        )
        .unwrap();

        let ws = Workspace::load(dir.path()).unwrap();
        let ev = evaluate_workspace(&ws);
        let f = compute_next_frontier(&ws, &ev, Some("t1"));
        // Only the two leaves should appear; mid and top are blocked!
        assert_eq!(f.len(), 2);
        // leaf-big comes first because unblocks_count = 2 > 0!
        assert_eq!(f[0].card, "leaf-big");
        assert_eq!(f[0].unblocks_count, 2);
        assert_eq!(f[1].card, "leaf-small");
        assert_eq!(f[1].unblocks_count, 0);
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
                }),
                human_signoff: Some(HumanSignoff {
                    claim_hash: h1,
                    note: "signed earlier".into(),
                    signed_at: Utc::now(),
                    signed_by: None,
                    had_override_warnings: Vec::new(),
                    waived_referee_gap_hash: None,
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
                }),
                human_signoff: Some(HumanSignoff {
                    claim_hash: st4.merkle_hash.clone(),
                    note: "Routine step accepted as-is.".into(),
                    signed_at: Utc::now(),
                    signed_by: None,
                    had_override_warnings: vec!["waived referee gap".into()],
                    waived_referee_gap_hash: Some(gap_fp.clone()),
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
        assert!(prompt.contains("Standing Notation 1.0"));
        assert!(prompt.contains("$F_{a,b}(q)$ in Zanello 2017"));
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
        });
        ev_gap.human_signoff = Some(HumanSignoff {
            claim_hash: h_a4,
            note: "override without waiving".into(),
            signed_at: Utc::now(),
            signed_by: None,
            had_override_warnings: vec![],
            waived_referee_gap_hash: None,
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
        // Surfaced in human sign-off queue with blast_radius = 1
        let signoff = compute_signoff_queue(&ws1, &eval1, Some("t1"));
        assert_eq!(signoff.len(), 1);
        assert_eq!(signoff[0].card, "lem1");
        assert!(signoff[0].is_abstained);
        assert_eq!(signoff[0].blast_radius, 1);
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
        });
        ev.human_signoff = Some(HumanSignoff {
            claim_hash: pinned1_hash.clone(),
            note: "Checked against Hartshorne.".into(),
            signed_by: None,
            signed_at: Utc::now(),
            had_override_warnings: vec![],
            waived_referee_gap_hash: None,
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
    fn cone_frontier_high_inheritance_in_cone_unblocks_and_citation_blast_radius() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "cone-prio", "t1", VerificationMode::Informal)
            .unwrap();
        crate::workspace::create_thread(
            root,
            "t2",
            "Thread Two",
            "Cone goal",
            VerificationMode::Informal,
        )
        .unwrap();

        crate::library::add_reference_source(
            root,
            &crate::library::ManualSourceOpts {
                id: Some("serre"),
                kind: SourceKind::Book,
                citation: "J.-P. Serre, FAC (1955)",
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
        crate::library::create_excerpt_with_meta(
            root,
            "serre",
            "Thm 1",
            crate::library::CreateExcerptOpts {
                locator: Some("§1"),
                body: Some("Serre statement."),
                ..Default::default()
            },
        )
        .unwrap();

        // Cross-thread cone into `t2/goal`:
        // - `t1/root-a` has 4 workspace-wide downstream active cards (mid-a, goal, side1, side2)
        //   but only 2 inside `t2/goal`'s cone (mid-a, goal).
        // - `t1/root-b` has 3 downstream active cards ALL inside `t2/goal`'s cone (mid-b1, mid-b2, goal).
        fs::write(
            root.join("threads/t1/cards/root-a.md"),
            "+++\ntitle = \"Root A\"\nsources = [\"serre#thm-1\"]\n+++\n\n## Statement\n\nRoot A.\n\n## Proof\n\nTODO.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/mid-a.md"),
            "+++\ntitle = \"Mid A\"\ndeps = [\"root-a\"]\n+++\n\n## Statement\n\nMid A.\n\n## Proof\n\nTODO.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/root-b.md"),
            "+++\ntitle = \"Root B\"\n+++\n\n## Statement\n\nRoot B.\n\n## Proof\n\nTODO.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/mid-b1.md"),
            "+++\ntitle = \"Mid B1\"\ndeps = [\"root-b\"]\n+++\n\n## Statement\n\nMid B1.\n\n## Proof\n\nTODO.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/mid-b2.md"),
            "+++\ntitle = \"Mid B2\"\ndeps = [\"root-b\"]\n+++\n\n## Statement\n\nMid B2.\n\n## Proof\n\nTODO.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t2/cards/goal.md"),
            "+++\ntitle = \"Main Goal\"\npriority = \"high\"\ndeps = [\"t1/mid-a\", \"t1/mid-b1\", \"t1/mid-b2\"]\n+++\n\n## Statement\n\nGoal.\n\n## Proof\n\nTODO.\n",
        )
        .unwrap();
        // Two off-cone cards depending on `t1/root-a` to inflate its workspace-wide unblocks count
        fs::write(
            root.join("threads/t2/cards/side1.md"),
            "+++\ntitle = \"Side 1\"\ndeps = [\"t1/root-a\"]\n+++\n\n## Statement\n\nSide 1.\n\n## Proof\n\nTODO.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t2/cards/side2.md"),
            "+++\ntitle = \"Side 2\"\ndeps = [\"t1/root-a\"]\n+++\n\n## Statement\n\nSide 2.\n\n## Proof\n\nTODO.\n",
        )
        .unwrap();
        // Off-cone high-priority card + off-cone draft-excerpt signoff card
        fs::write(
            root.join("threads/t2/cards/off-cone.md"),
            "+++\ntitle = \"Off Cone\"\npriority = \"high\"\nsources = [\"serre#thm-1\"]\n+++\n\n## Statement\n\nOff cone.\n\n## Proof\n\nTODO.\n",
        )
        .unwrap();
        // Low-priority leaf depended on ONLY by a Normal parent must STAY Low (not clobbered to Normal)
        fs::write(
            root.join("threads/t1/cards/low-leaf.md"),
            "+++\ntitle = \"Low Leaf\"\npriority = \"low\"\n+++\n\n## Statement\n\nLow leaf.\n\n## Proof\n\nTODO.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/normal-parent.md"),
            "+++\ntitle = \"Normal Parent\"\ndeps = [\"low-leaf\"]\n+++\n\n## Statement\n\nParent.\n\n## Proof\n\nTODO.\n",
        )
        .unwrap();

        let ws = Workspace::load(root).unwrap();
        let eval = evaluate_workspace(&ws);

        // 1. Workspace-wide frontier: `root-a` and `root-b` both inherit High from `t2/goal`,
        // `root-a` beats `root-b` workspace-wide (4 vs 3), and `low-leaf` stays Low (last).
        let ws_frontier = compute_next_frontier(&ws, &eval, None);
        let root_a_ws = ws_frontier.iter().find(|f| f.card == "root-a").unwrap();
        let root_b_ws = ws_frontier.iter().find(|f| f.card == "root-b").unwrap();
        let low_ws = ws_frontier.iter().find(|f| f.card == "low-leaf").unwrap();
        assert_eq!(root_a_ws.priority, CardPriority::High);
        assert_eq!(root_b_ws.priority, CardPriority::High);
        assert_eq!(root_a_ws.unblocks_count, 4);
        assert_eq!(root_b_ws.unblocks_count, 3);
        assert_eq!(
            low_ws.priority,
            CardPriority::Low,
            "Normal dependent must not erase explicit Low priority"
        );
        let pos_a_ws = ws_frontier.iter().position(|f| f.card == "root-a").unwrap();
        let pos_b_ws = ws_frontier.iter().position(|f| f.card == "root-b").unwrap();
        let pos_low_ws = ws_frontier
            .iter()
            .position(|f| f.card == "low-leaf")
            .unwrap();
        assert!(pos_a_ws < pos_b_ws && pos_b_ws < pos_low_ws);

        // 2. Cone-scoped frontier for `t2/goal` even with `thread_filter = Some("t2")` must include
        // cross-thread `t1/root-b` and `t1/root-a`, exclude `t2/off-cone` and `t1/low-leaf`, and
        // rank `t1/root-b` BEFORE `t1/root-a` by in-cone unblocks (3 > 2)!
        let target = CardKey::new("t2", "goal");
        let cone_frontier = compute_next_frontier_for(&ws, &eval, Some("t2"), Some(&target));
        let cone_ids: Vec<&str> = cone_frontier.iter().map(|f| f.card.as_str()).collect();
        assert_eq!(cone_ids, vec!["root-b", "root-a"]);
        assert_eq!(cone_frontier[0].unblocks_count, 3);
        assert_eq!(cone_frontier[1].unblocks_count, 2);

        // 3. Sign-off queue scoped to `t2/goal` includes `t1/root-a` and excludes `t2/off-cone`
        let cone_signoff = compute_signoff_queue_for(&ws, &eval, Some("t2"), Some(&target));
        assert!(cone_signoff.iter().any(|s| s.card == "root-a"));
        assert!(!cone_signoff.iter().any(|s| s.card == "off-cone"));

        // 4. Citation blast radius on `serre`: direct citers = 2 (`root-a`, `off-cone`),
        // total active affected = 6 (`root-a`, `mid-a`, `goal`, `side1`, `side2`, `off-cone`), no receipts yet.
        let (direct, total, has_receipts) = source_citation_blast_radius(&ws, "serre");
        assert_eq!((direct, total, has_receipts), (2, 6, false));

        // 5. DeadEnd card with `priority = high` must NOT boost upstream leaf, inflate unblocks_count,
        // or return upstream deps under `--for <dead_end>`; parked citers MUST still count in blast radius.
        fs::write(
            root.join("threads/t1/cards/dead-hi.md"),
            "+++\ntitle = \"Dead High\"\nkind = \"dead_end\"\npriority = \"high\"\ndeps = [\"low-leaf\"]\n+++\n\n## Approach\n\nTried.\n\n## Obstruction\n\nFailed.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/parked-citer.md"),
            "+++\ntitle = \"Parked Citer\"\nlifecycle = \"parked\"\nsources = [\"serre#thm-1\"]\n+++\n\n## Statement\n\nParked.\n\n## Proof\n\nParked.\n",
        )
        .unwrap();
        let ws2 = Workspace::load(root).unwrap();
        let ev_p = EvidenceFile {
            referee: Some(RefereeRecord {
                claim_hash: "H".into(),
                verdict: RefereeVerdict::Pass,
                reviewer: "r".into(),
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
            }),
            ..Default::default()
        };
        ws2.save_evidence("t1", "parked-citer", &ev_p).unwrap();

        let ws3 = Workspace::load(root).unwrap();
        let eval3 = evaluate_workspace(&ws3);
        let ws3_frontier = compute_next_frontier(&ws3, &eval3, None);
        let low3 = ws3_frontier.iter().find(|f| f.card == "low-leaf").unwrap();
        assert_eq!(
            low3.priority,
            CardPriority::Low,
            "DeadEnd with high priority must not boost upstream leaf"
        );
        assert_eq!(
            low3.unblocks_count, 1,
            "DeadEnd must not inflate unblocks_count"
        );
        let dead_cone =
            compute_next_frontier_for(&ws3, &eval3, None, Some(&CardKey::new("t1", "dead-hi")));
        assert!(
            dead_cone.is_empty(),
            "next --for <dead_end> must return empty cone"
        );
        let (dir_p, tot_p, has_rec_p) = source_citation_blast_radius(&ws3, "serre");
        assert_eq!(
            (dir_p, tot_p, has_rec_p),
            (3, 7, true),
            "parked citer with receipt must count in source_citation_blast_radius"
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
        assert!(crate::workspace::lock_card_statement(&ws, "t1", "c1", false).is_err());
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
        };
        let mk_human = |hash: &str| HumanSignoff {
            claim_hash: hash.into(),
            note: "checked".into(),
            signed_at: Utc::now(),
            signed_by: None,
            had_override_warnings: Vec::new(),
            waived_referee_gap_hash: None,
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
        let eval_w0 = evaluate_workspace(&ws_w0);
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
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        // Verify the excerpt (which calls restamp_legacy_receipts!)
        crate::library::set_excerpt_status(root, "p1", "e1", ExcerptStatus::Verified).unwrap();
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
                }),
                human_signoff: Some(HumanSignoff {
                    claim_hash: h_mod,
                    note: "signed".into(),
                    signed_at: Utc::now(),
                    signed_by: None,
                    had_override_warnings: vec![],
                    waived_referee_gap_hash: None,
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
        let from_ex = crate::workspace::create_card_from_excerpt(
            root,
            "t1",
            "p1#e1",
            crate::workspace::FromExcerptOptions {
                explicit_slug: Some("real-audit"),
                ..Default::default()
            },
        );
        assert!(
            from_ex.is_ok(),
            "DeadEnd card must not block creating a real audit card: {from_ex:?}"
        );

        // Modified non-formal check keeps clean green on HumanVerified AND surfaces in Frontier as Stale
        let st_mod = eval.card("t1", "mod-check").unwrap();
        assert!(st_mod.check_modified_since_referee);
        assert!(st_mod.is_clean_green);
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
        assert_eq!(db_st.label, "Dead end (cx witness)");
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
}
