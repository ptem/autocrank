use crate::library::parse_source_ref;
use crate::model::*;
use crate::workspace::{ThreadData, Workspace, safe_join};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::Path;

/// Canonicalize whitespace so minor line-wrap edits don't churn hashes,
/// while preserving every mathematical token and line-level structure.
fn canonicalize_text(s: &str) -> String {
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

/// Canonical SHA-256 of a card's mathematical statement (`## Statement` / `## Definition` / `## Example`),
/// used by `autocrank lock-statement` to detect unauthorized statement drift.
pub fn compute_statement_hash(statement: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(b"autocrank-statement-v1\n");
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

/// Snapshot of on-disk SHA-256 hashes for every check script declared on a card.
pub fn current_check_file_hashes(thread: &ThreadData, doc: &ClaimDoc) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for ch in &doc.frontmatter.checks {
        let h = safe_join(&thread.dir, &ch.path)
            .ok()
            .and_then(|p| sha256_file(&p))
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
/// `example`), statement locks, and post-referee check script modification warnings.
pub fn evaluate_workspace(ws: &Workspace) -> WorkspaceEvaluation {
    let mut hashes: BTreeMap<CardKey, String> = BTreeMap::new();
    let mut cycles: BTreeSet<CardKey> = BTreeSet::new();

    // 1. Compute Merkle hashes across every card in every thread.
    for (t_slug, td) in &ws.threads {
        for c_id in td.claims.keys() {
            let key = CardKey::new(t_slug, c_id);
            let mut stack = Vec::new();
            compute_hash(ws, &key, &mut stack, &mut hashes, &mut cycles);
        }
    }

    // 2. Compute derived epistemic state and transitive taint propagation across threads.
    let mut all_states: BTreeMap<CardKey, DerivedClaimState> = BTreeMap::new();
    for (t_slug, td) in &ws.threads {
        for c_id in td.claims.keys() {
            let key = CardKey::new(t_slug, c_id);
            let mut visiting = BTreeSet::new();
            derive_card(ws, &key, &mut visiting, &hashes, &cycles, &mut all_states);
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
    stack: &mut Vec<CardKey>,
    hashes: &mut BTreeMap<CardKey, String>,
    cycles: &mut BTreeSet<CardKey>,
) -> String {
    if let Some(h) = hashes.get(key) {
        return h.clone();
    }
    if let Some(pos) = stack.iter().position(|k| k == key) {
        for cyc in &stack[pos..] {
            cycles.insert(cyc.clone());
        }
        return "CYCLE".to_string();
    }

    let Some(thread) = ws.threads.get(&key.thread) else {
        return format!("MISSING:{key}");
    };
    let Some(claim) = thread.claims.get(&key.card) else {
        return format!("MISSING:{key}");
    };

    stack.push(key.clone());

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

    // Optional external LaTeX/text proof file
    if let Some(ref pf) = claim.frontmatter.proof_file {
        hasher.update(b"\nPROOF_FILE:");
        hasher.update(pf.as_bytes());
        hasher.update(b":");
        let fh = safe_join(&thread.dir, pf)
            .ok()
            .and_then(|p| sha256_file(&p))
            .unwrap_or_else(|| "MISSING_FILE".to_string());
        hasher.update(fh.as_bytes());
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
        let dh = compute_hash(ws, dk, stack, hashes, cycles);
        hasher.update(b"\nDEP:");
        hasher.update(dep_label.as_bytes());
        hasher.update(b"=");
        hasher.update(dh.as_bytes());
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
        if let Some(src) = thread.sources.sources.get(sid) {
            hasher.update(src.provenance.label().as_bytes());
            hasher.update(b"|");
            hasher.update(canonicalize_text(&src.citation).as_bytes());
        } else if let Some(lsrc) = ws.library.index.sources.get(sid) {
            hasher.update(lsrc.provenance.label().as_bytes());
            hasher.update(b"|");
            hasher.update(canonicalize_text(&lsrc.citation).as_bytes());
        } else {
            hasher.update(b"MISSING_SRC");
        }
        if let Some(ex_slug) = ex_opt {
            hasher.update(b"|EX:");
            if let Some(ex_doc) = ws.library.excerpts.get(sid).and_then(|m| m.get(ex_slug)) {
                hasher.update(ex_doc.frontmatter.status.label().as_bytes());
                hasher.update(b":");
                hasher.update(canonicalize_text(&ex_doc.body).as_bytes());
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
    stack.pop();
    if !cycles.contains(key) {
        hashes.insert(key.clone(), digest.clone());
    }
    digest
}

/// True iff a check receipt matches BOTH the card's current mathematical Merkle hash
/// and the current on-disk contents of the check script / Lean file.
pub fn is_check_receipt_current(
    thread: &ThreadData,
    spec: &CheckSpec,
    rec: &CheckReceipt,
    merkle_hash: &str,
) -> bool {
    if rec.claim_hash != merkle_hash {
        return false;
    }
    let cur_file = safe_join(&thread.dir, &spec.path)
        .ok()
        .and_then(|p| sha256_file(&p));
    cur_file.as_deref() == Some(rec.file_hash.as_str())
}

fn derive_card(
    ws: &Workspace,
    key: &CardKey,
    visiting: &mut BTreeSet<CardKey>,
    hashes: &BTreeMap<CardKey, String>,
    cycles: &BTreeSet<CardKey>,
    states: &mut BTreeMap<CardKey, DerivedClaimState>,
) -> DerivedClaimState {
    if let Some(st) = states.get(key) {
        return st.clone();
    }

    let thread = &ws.threads[&key.thread];
    let claim = &thread.claims[&key.card];
    let kind = claim.frontmatter.kind;
    let statement_hash = compute_statement_hash(&claim.statement_section);
    let merkle_hash = hashes.get(key).cloned().unwrap_or_else(|| "0000000".into());
    let short_hash = merkle_hash.chars().take(7).collect::<String>();

    let ev = thread.evidence.get(&key.card);
    let statement_locked = ev
        .and_then(|e| e.locked_statement_hash.as_deref())
        .is_some();
    let statement_lock_broken = ev
        .and_then(|e| e.locked_statement_hash.as_deref())
        .is_some_and(|lh| lh != statement_hash);

    if cycles.contains(key) || !visiting.insert(key.clone()) {
        let st = DerivedClaimState {
            merkle_hash,
            short_hash,
            statement_hash,
            kind,
            state: EpistemicState::Cycle,
            label: "Dependency cycle".into(),
            tone: BadgeTone::Error,
            is_clean_green: false,
            taints: vec!["dependency cycle".into()],
            diagnostics: vec!["circular dependency detected".into()],
            referee_current: false,
            referee_stale: false,
            human_current: false,
            human_stale: false,
            referee_gap_waived: false,
            has_passed_falsification: false,
            has_passed_formal: false,
            has_failed_check: false,
            statement_locked,
            statement_lock_broken,
            check_modified_since_referee: false,
        };
        states.insert(key.clone(), st.clone());
        return st;
    }

    let mut taints: Vec<String> = Vec::new();
    let mut diagnostics: Vec<String> = Vec::new();

    if statement_lock_broken {
        diagnostics.push(
            "statement lock broken: statement changed while locked (revert edit or run `autocrank lock-statement --unlock`)".into(),
        );
        taints.push("statement lock broken".into());
    }

    // Check missing files or references
    if let Some(ref pf) = claim.frontmatter.proof_file {
        match safe_join(&thread.dir, pf) {
            Ok(p) if p.is_file() => {}
            Ok(_) => diagnostics.push(format!("missing proof_file `{pf}`")),
            Err(e) => diagnostics.push(format!("invalid proof_file `{pf}`: {e}")),
        }
    }
    for cid in &claim.frontmatter.conventions {
        if ws.resolve_convention(&key.thread, cid).is_none() {
            diagnostics.push(format!("undefined convention `{cid}`"));
            taints.push(format!("undefined convention: {cid}"));
        }
    }
    for raw_ref in &claim.frontmatter.sources {
        let (sid, ex_opt) = parse_source_ref(raw_ref);
        let excerpt_doc =
            ex_opt.and_then(|ex| ws.library.excerpts.get(sid).and_then(|m| m.get(ex)));
        let excerpt_verified =
            excerpt_doc.is_some_and(|d| d.frontmatter.status == ExcerptStatus::Verified);

        if let Some(ex_slug) = ex_opt {
            match excerpt_doc {
                None => {
                    diagnostics.push(format!("missing library excerpt `{sid}#{ex_slug}`"));
                    taints.push(format!("missing excerpt: {sid}#{ex_slug}"));
                }
                Some(d) if d.frontmatter.status != ExcerptStatus::Verified => {
                    taints.push(format!(
                        "{} excerpt: {sid}#{ex_slug}",
                        d.frontmatter.status.label()
                    ));
                }
                Some(_) => {}
            }
        }

        if let Some(src) = thread.sources.sources.get(sid) {
            if src.provenance.is_tainted()
                && !(src.provenance == SourceProvenance::ScannedPdf && excerpt_verified)
            {
                taints.push(format!("{} source: {sid}", src.provenance.label()));
            }
            if let Some(ref sp) = src.path {
                match safe_join(&thread.dir, sp) {
                    Ok(p) if p.is_file() => {}
                    Ok(_) => diagnostics.push(format!("source `{sid}` missing file `{sp}`")),
                    Err(e) => diagnostics.push(format!("source `{sid}` invalid path: {e}")),
                }
            }
        } else if let Some(lsrc) = ws.library.index.sources.get(sid) {
            // A verified side-by-side excerpt clears raw ScannedPdf taint,
            // while UnrefereedPreprint / RecalledUnverified / AbstractOnly remain tainted.
            if lsrc.provenance.is_tainted()
                && !(lsrc.provenance == SourceProvenance::ScannedPdf && excerpt_verified)
            {
                taints.push(format!("{} source: {sid}", lsrc.provenance.label()));
            }
        } else {
            diagnostics.push(format!("undefined source `{sid}`"));
            taints.push(format!("missing source: {sid}"));
        }
    }
    for ch in &claim.frontmatter.checks {
        match safe_join(&thread.dir, &ch.path) {
            Ok(p) if p.is_file() => {}
            Ok(_) => diagnostics.push(format!("check `{}` missing file `{}`", ch.id, ch.path)),
            Err(e) => diagnostics.push(format!("check `{}` invalid path: {e}", ch.id)),
        }
        if ch.kind == CheckKind::FormalProof && ch.target.is_none() {
            diagnostics.push(format!(
                "formal_proof check `{}` requires `target` theorem name",
                ch.id
            ));
        }
    }

    // Upstream dependency evaluation & transitive taint propagation (local and cross-thread)
    for raw_dep in &claim.frontmatter.deps {
        let (dep_t, dep_c) = parse_card_ref(&key.thread, raw_dep);
        let dk = CardKey::new(dep_t, dep_c);
        let dep_disp = dk.display_for(&key.thread);
        let exists = ws
            .threads
            .get(dep_t)
            .is_some_and(|td| td.claims.contains_key(dep_c));
        if !exists {
            diagnostics.push(format!("missing upstream card `{dep_disp}`"));
            taints.push(format!("missing upstream: {dep_disp}"));
            continue;
        }
        let up = derive_card(ws, &dk, visiting, hashes, cycles, states);
        let up_clean_role = matches!(
            up.state,
            EpistemicState::RefereedPass
                | EpistemicState::FormalProved
                | EpistemicState::HumanVerified
                | EpistemicState::Definition
                | EpistemicState::Example
        );
        let mut push_taint = |msg: String| {
            if !taints.contains(&msg) {
                taints.push(msg);
            }
        };
        if !up_clean_role {
            push_taint(format!("upstream {dep_disp} ({})", up.label.to_lowercase()));
        } else if up.has_failed_check {
            push_taint(format!("upstream {dep_disp} (check failed)"));
        }
        for t in &up.taints {
            let normalized = if dep_t != key.thread
                && let Some(rest) = t.strip_prefix("upstream ")
            {
                let mut parts = rest.splitn(2, ' ');
                let raw_ref = parts.next().unwrap_or("");
                let tail = parts.next().unwrap_or("");
                let (rt, rc) = parse_card_ref(dep_t, raw_ref);
                let disp = CardKey::new(rt, rc).display_for(&key.thread);
                if tail.is_empty() {
                    format!("upstream {disp}")
                } else {
                    format!("upstream {disp} {tail}")
                }
            } else {
                t.clone()
            };
            push_taint(normalized);
        }
    }

    // Evaluate bound checks ONLY against the current Merkle hash (sanity checks never upgrade Claim state)
    let mut has_failed_falsify = false;
    let mut has_passed_falsification = false;
    let mut has_passed_formal = false;
    let mut has_any_passed_check = false;
    let mut has_failed_check = false;

    if let Some(ev) = ev {
        for ch in &claim.frontmatter.checks {
            if let Some(rec) = ev.checks.get(&ch.id)
                && is_check_receipt_current(thread, ch, rec, &merkle_hash)
            {
                if !rec.passed {
                    has_failed_check = true;
                    if ch.kind == CheckKind::Falsification {
                        has_failed_falsify = true;
                    }
                } else {
                    has_any_passed_check = true;
                    match ch.kind {
                        CheckKind::Falsification => has_passed_falsification = true,
                        CheckKind::FormalProof => has_passed_formal = true,
                        CheckKind::Sanity => {} // explicitly non-proving for Claim cards!
                    }
                }
            }
        }
    }

    // Evaluate referee & human sign-off against current Merkle hash
    let referee = ev.and_then(|e| e.referee.as_ref());
    let referee_current = referee.is_some_and(|r| r.claim_hash == merkle_hash);
    let referee_stale = referee.is_some_and(|r| r.claim_hash != merkle_hash);

    let cur_check_hashes = current_check_file_hashes(thread, claim);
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
    let human_current = human.is_some_and(|h| h.claim_hash == merkle_hash);
    let human_stale = human.is_some_and(|h| h.claim_hash != merkle_hash);

    let is_formal_thread = thread.config.mode == VerificationMode::Formal;
    if kind == CardKind::Claim
        && is_formal_thread
        && claim.frontmatter.lifecycle == Lifecycle::Active
        && !has_passed_formal
        && human_current
    {
        taints.push("formal thread missing passing formal_proof check".into());
    }
    if kind == CardKind::Claim && has_passed_formal && check_modified_since_referee {
        taints.push("formal check added or modified since last referee pass".into());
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
        && referee.is_some_and(|r| r.verdict == RefereeVerdict::Gap)
        && !referee_gap_waived
    {
        taints.push("open referee gap on current hash".into());
    }

    // Compute raw epistemic state based on CardKind
    let state = match kind {
        CardKind::Definition => {
            if has_failed_falsify {
                EpistemicState::Falsified
            } else {
                EpistemicState::Definition
            }
        }
        CardKind::Example => {
            if has_failed_check {
                EpistemicState::Falsified
            } else {
                EpistemicState::Example
            }
        }
        CardKind::Claim => {
            if has_failed_falsify
                || (referee_current && referee.is_some_and(|r| r.verdict == RefereeVerdict::Fail))
            {
                EpistemicState::Falsified
            } else if human_stale || referee_stale {
                EpistemicState::Stale
            } else if human_current {
                EpistemicState::HumanVerified
            } else if has_passed_formal
                && referee_current
                && referee.is_some_and(|r| r.verdict == RefereeVerdict::Pass)
            {
                EpistemicState::FormalProved
            } else if referee_current && referee.is_some_and(|r| r.verdict == RefereeVerdict::Gap) {
                EpistemicState::RefereeGap
            } else if referee_current && referee.is_some_and(|r| r.verdict == RefereeVerdict::Pass)
            {
                EpistemicState::RefereedPass
            } else if has_passed_falsification || has_passed_formal {
                EpistemicState::NeedsReferee
            } else {
                EpistemicState::Untested
            }
        }
    };

    // NEVER render a green badge if any taint, failed check, or broken statement lock exists!
    let tainted = !taints.is_empty() || has_failed_check;
    let (mut label, mut tone, mut is_clean_green) = match state {
        EpistemicState::Definition => {
            if statement_lock_broken {
                ("Definition (lock broken)".into(), BadgeTone::Error, false)
            } else if has_failed_check {
                ("Definition (check failed)".into(), BadgeTone::Error, false)
            } else if tainted {
                ("Definition (tainted)".into(), BadgeTone::Warning, false)
            } else {
                ("Definition".into(), BadgeTone::Primary, false)
            }
        }
        EpistemicState::Example => {
            if statement_lock_broken {
                ("Example (lock broken)".into(), BadgeTone::Error, false)
            } else if tainted {
                ("Example (tainted)".into(), BadgeTone::Warning, false)
            } else if has_any_passed_check {
                ("Example (checked)".into(), BadgeTone::Primary, false)
            } else {
                ("Example".into(), BadgeTone::Muted, false)
            }
        }
        EpistemicState::Falsified => {
            let lbl = if kind == CardKind::Example {
                "Example (check failed)".to_string()
            } else {
                "Falsified".to_string()
            };
            (lbl, BadgeTone::Error, false)
        }
        EpistemicState::Stale => ("Stale (edited)".into(), BadgeTone::Warning, false),
        EpistemicState::RefereeGap => ("Referee gap".into(), BadgeTone::Warning, false),
        EpistemicState::NeedsReferee => ("Needs referee".into(), BadgeTone::Warning, false),
        EpistemicState::Untested => ("Untested".into(), BadgeTone::Muted, false),
        EpistemicState::Cycle => ("Dependency cycle".into(), BadgeTone::Error, false),
        EpistemicState::RefereedPass => {
            if tainted {
                ("Refereed (tainted)".into(), BadgeTone::Warning, false)
            } else {
                ("Refereed pass".into(), BadgeTone::Primary, false)
            }
        }
        EpistemicState::FormalProved => {
            if tainted {
                ("Formal (tainted)".into(), BadgeTone::Warning, false)
            } else {
                ("Formal proved".into(), BadgeTone::Success, true)
            }
        }
        EpistemicState::HumanVerified => {
            if tainted {
                ("Verified (tainted)".into(), BadgeTone::Warning, false)
            } else if has_passed_formal && referee_gap_waived {
                (
                    "Verified (formal + human, gap waived)".into(),
                    BadgeTone::Success,
                    true,
                )
            } else if referee_gap_waived {
                (
                    "Verified (human, gap waived)".into(),
                    BadgeTone::Success,
                    true,
                )
            } else if has_passed_formal {
                ("Verified (formal + human)".into(), BadgeTone::Success, true)
            } else {
                ("Verified (human)".into(), BadgeTone::Success, true)
            }
        }
    };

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

    visiting.remove(key);
    let st = DerivedClaimState {
        merkle_hash,
        short_hash,
        statement_hash,
        kind,
        state,
        label,
        tone,
        is_clean_green,
        taints,
        diagnostics,
        referee_current,
        referee_stale,
        human_current,
        human_stale,
        referee_gap_waived,
        has_passed_falsification,
        has_passed_formal,
        has_failed_check,
        statement_locked,
        statement_lock_broken,
        check_modified_since_referee,
    };
    states.insert(key.clone(), st.clone());
    st
}

// ---------- Deterministic Bottom-Up Frontier Queue (`autocrank next`) ----------

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FrontierReason {
    /// Failed check, falsified verdict, cycle, missing upstream dep, or broken statement lock.
    Broken,
    /// Unblocked active claim with an open blind-referee GAP.
    RefereeGap,
    /// Unblocked active claim staled by an edit or upstream change.
    Stale,
    /// Unblocked active claim with passing checks awaiting a blind referee pass.
    NeedsReferee,
    /// Unblocked active claim with no checks or referee pass yet.
    Untested,
}

impl FrontierReason {
    pub fn label(self) -> &'static str {
        match self {
            FrontierReason::Broken => "broken",
            FrontierReason::RefereeGap => "referee_gap",
            FrontierReason::Stale => "stale",
            FrontierReason::NeedsReferee => "needs_referee",
            FrontierReason::Untested => "untested",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FrontierItem {
    pub thread: String,
    pub card: String,
    pub title: String,
    pub kind: CardKind,
    pub reason: FrontierReason,
    pub state: EpistemicState,
    pub label: String,
    pub short_hash: String,
    /// Number of unique active downstream cards across the workspace that transitively depend on this card.
    pub unblocks_count: usize,
    pub detail: String,
    pub suggested_action: String,
}

/// Compute the deterministic bottom-up actionable frontier across the workspace (or a single thread).
/// Priority: Broken > Unblocked RefereeGap > Unblocked Stale > Unblocked NeedsReferee > Unblocked Untested.
/// Ties break by transitive downstream `unblocks_count` descending, then `(thread, card)` ascending.
pub fn compute_next_frontier(
    ws: &Workspace,
    eval: &WorkspaceEvaluation,
    thread_filter: Option<&str>,
) -> Vec<FrontierItem> {
    // 1. Build reverse adjacency across the whole workspace for transitive unblocks_count.
    let mut rev_adj: BTreeMap<CardKey, Vec<CardKey>> = BTreeMap::new();
    for (t_slug, td) in &ws.threads {
        for (c_id, doc) in &td.claims {
            if doc.frontmatter.lifecycle != Lifecycle::Active {
                continue;
            }
            let me = CardKey::new(t_slug, c_id);
            for raw_dep in &doc.frontmatter.deps {
                let (dt, dc) = parse_card_ref(t_slug, raw_dep);
                rev_adj
                    .entry(CardKey::new(dt, dc))
                    .or_default()
                    .push(me.clone());
            }
        }
    }

    let count_downstream = |start: &CardKey| -> usize {
        let mut seen = BTreeSet::new();
        let mut q = VecDeque::new();
        if let Some(nbrs) = rev_adj.get(start) {
            for n in nbrs {
                if seen.insert(n.clone()) {
                    q.push_back(n.clone());
                }
            }
        }
        while let Some(cur) = q.pop_front() {
            if let Some(nbrs) = rev_adj.get(&cur) {
                for n in nbrs {
                    if seen.insert(n.clone()) {
                        q.push_back(n.clone());
                    }
                }
            }
        }
        seen.len()
    };

    // Helper: is an upstream card (and its own ancestors) ready so downstream claims are unblocked?
    fn is_upstream_tree_ready(
        ws: &Workspace,
        eval: &WorkspaceEvaluation,
        key: &CardKey,
        memo: &mut BTreeMap<CardKey, bool>,
        visiting: &mut BTreeSet<CardKey>,
    ) -> bool {
        if let Some(&res) = memo.get(key) {
            return res;
        }
        if !visiting.insert(key.clone()) {
            return false;
        }
        let Some(td) = ws.threads.get(&key.thread) else {
            visiting.remove(key);
            return false;
        };
        let Some(doc) = td.claims.get(&key.card) else {
            visiting.remove(key);
            return false;
        };
        let Some(st) = eval.card(&key.thread, &key.card) else {
            visiting.remove(key);
            return false;
        };

        let self_ok = matches!(
            st.state,
            EpistemicState::RefereedPass
                | EpistemicState::FormalProved
                | EpistemicState::HumanVerified
                | EpistemicState::Definition
                | EpistemicState::Example
        ) && !st.statement_lock_broken
            && !st.has_failed_check;

        let deps_ok = self_ok
            && doc.frontmatter.deps.iter().all(|raw| {
                let (dt, dc) = parse_card_ref(&key.thread, raw);
                is_upstream_tree_ready(ws, eval, &CardKey::new(dt, dc), memo, visiting)
            });

        visiting.remove(key);
        memo.insert(key.clone(), deps_ok);
        deps_ok
    }

    let mut ready_memo = BTreeMap::new();
    let mut items = Vec::new();

    for (t_slug, td) in &ws.threads {
        if let Some(tf) = thread_filter
            && t_slug != tf
        {
            continue;
        }
        for (c_id, doc) in &td.claims {
            if doc.frontmatter.lifecycle != Lifecycle::Active {
                continue;
            }
            let Some(st) = eval.card(t_slug, c_id) else {
                continue;
            };
            let key = CardKey::new(t_slug, c_id);

            // Check broken conditions first (apply to ALL CardKinds including Definition & Example)
            let missing_dep = doc.frontmatter.deps.iter().find_map(|raw| {
                let (dt, dc) = parse_card_ref(t_slug, raw);
                let exists = ws
                    .threads
                    .get(dt)
                    .is_some_and(|t| t.claims.contains_key(dc));
                if exists {
                    None
                } else {
                    Some(CardKey::new(dt, dc).display_for(t_slug))
                }
            });

            if st.statement_lock_broken {
                items.push(FrontierItem {
                    thread: t_slug.clone(),
                    card: c_id.clone(),
                    title: doc.frontmatter.title.clone(),
                    kind: doc.frontmatter.kind,
                    reason: FrontierReason::Broken,
                    state: st.state,
                    label: st.label.clone(),
                    short_hash: st.short_hash.clone(),
                    unblocks_count: count_downstream(&key),
                    detail: "statement edited while locked".into(),
                    suggested_action: format!(
                        "revert statement edit or run `autocrank lock-statement {t_slug} {c_id} --unlock`"
                    ),
                });
                continue;
            }
            if st.state == EpistemicState::Cycle {
                items.push(FrontierItem {
                    thread: t_slug.clone(),
                    card: c_id.clone(),
                    title: doc.frontmatter.title.clone(),
                    kind: doc.frontmatter.kind,
                    reason: FrontierReason::Broken,
                    state: st.state,
                    label: st.label.clone(),
                    short_hash: st.short_hash.clone(),
                    unblocks_count: count_downstream(&key),
                    detail: "circular dependency in `deps`".into(),
                    suggested_action: "break the cycle in card frontmatter `deps`".into(),
                });
                continue;
            }
            if st.state == EpistemicState::Falsified || st.has_failed_check {
                items.push(FrontierItem {
                    thread: t_slug.clone(),
                    card: c_id.clone(),
                    title: doc.frontmatter.title.clone(),
                    kind: doc.frontmatter.kind,
                    reason: FrontierReason::Broken,
                    state: st.state,
                    label: st.label.clone(),
                    short_hash: st.short_hash.clone(),
                    unblocks_count: count_downstream(&key),
                    detail: "failed check or falsified referee verdict".into(),
                    suggested_action: format!(
                        "inspect failure (`autocrank context {t_slug} {c_id}`) and fix or park"
                    ),
                });
                continue;
            }
            if let Some(mdep) = missing_dep {
                items.push(FrontierItem {
                    thread: t_slug.clone(),
                    card: c_id.clone(),
                    title: doc.frontmatter.title.clone(),
                    kind: doc.frontmatter.kind,
                    reason: FrontierReason::Broken,
                    state: st.state,
                    label: st.label.clone(),
                    short_hash: st.short_hash.clone(),
                    unblocks_count: count_downstream(&key),
                    detail: format!("missing upstream dependency `{mdep}`"),
                    suggested_action: format!("create `{mdep}` or fix `deps` on `{t_slug}/{c_id}`"),
                });
                continue;
            }

            // Definitions & Examples do not require proof or referee work once healthy
            if doc.frontmatter.kind != CardKind::Claim {
                continue;
            }

            // Already passed/verified claims need no agent proof work
            if matches!(
                st.state,
                EpistemicState::RefereedPass
                    | EpistemicState::FormalProved
                    | EpistemicState::HumanVerified
            ) {
                continue;
            }

            // Bottom-up rule: only include open claims whose upstream dependencies are ALL ready.
            let unblocked = doc.frontmatter.deps.iter().all(|raw| {
                let (dt, dc) = parse_card_ref(t_slug, raw);
                let mut visiting = BTreeSet::new();
                is_upstream_tree_ready(
                    ws,
                    eval,
                    &CardKey::new(dt, dc),
                    &mut ready_memo,
                    &mut visiting,
                )
            });
            if !unblocked {
                continue;
            }

            let (reason, detail, suggested_action) = match st.state {
                EpistemicState::RefereeGap => {
                    let ref_rec = td.evidence.get(c_id).and_then(|e| e.referee.as_ref());
                    let detail = match ref_rec {
                        Some(r) if r.is_precheck() => r
                            .lead_finding(110)
                            .map(|l| format!("pre-check blocked: {l}"))
                            .unwrap_or_else(|| "pre-check blocked".into()),
                        Some(r) => r
                            .lead_finding(110)
                            .map(|l| format!("referee gap: {l}"))
                            .unwrap_or_else(|| "open blind-referee gap".into()),
                        None => "open blind-referee gap".into(),
                    };
                    (
                        FrontierReason::RefereeGap,
                        detail,
                        format!(
                            "expand proof, split helper lemma, or pin verified #excerpt in `{t_slug}/{c_id}`, then re-run checks & blind referee"
                        ),
                    )
                }
                EpistemicState::Stale => (
                    FrontierReason::Stale,
                    "evidence staled by edit or upstream change".into(),
                    format!("re-run `autocrank run-check {t_slug} {c_id}` and blind referee"),
                ),
                EpistemicState::NeedsReferee => (
                    FrontierReason::NeedsReferee,
                    "checks passed; awaiting blind referee".into(),
                    format!("run `autocrank referee prompt {t_slug} {c_id}` with a blind reviewer"),
                ),
                EpistemicState::Untested => (
                    FrontierReason::Untested,
                    "unblocked leaf with no checks or referee pass yet".into(),
                    format!("add/run check (`autocrank run-check {t_slug} {c_id}`) and proof"),
                ),
                _ => continue,
            };

            items.push(FrontierItem {
                thread: t_slug.clone(),
                card: c_id.clone(),
                title: doc.frontmatter.title.clone(),
                kind: doc.frontmatter.kind,
                reason,
                state: st.state,
                label: st.label.clone(),
                short_hash: st.short_hash.clone(),
                unblocks_count: count_downstream(&key),
                detail,
                suggested_action,
            });
        }
    }

    items.sort_by(|a, b| {
        a.reason
            .cmp(&b.reason)
            .then_with(|| b.unblocks_count.cmp(&a.unblocks_count))
            .then_with(|| a.thread.cmp(&b.thread))
            .then_with(|| a.card.cmp(&b.card))
    });
    items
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
        assert_eq!(st.label, "Verified (tainted)");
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
                    },
                )]),
                referee: Some(RefereeRecord {
                    verdict: RefereeVerdict::Pass,
                    claim_hash: h1.clone(),
                    reviewer: "blind-ref".into(),
                    driver: None,
                    model: None,
                    effort: None,
                    notes: "ok".into(),
                    recorded_at: Utc::now(),
                    check_file_hashes: check_hashes,
                }),
                referee_passes: Vec::new(),
                human_signoff: Some(HumanSignoff {
                    claim_hash: h1.clone(),
                    note: "verified".into(),
                    signed_at: Utc::now(),
                    had_override_warnings: vec![],
                    waived_referee_gap_hash: None,
                }),
                locked_statement_hash: None,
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

        // Verify excerpt side-by-side -> taint clears AND Merkle hash updates!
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
        assert_ne!(st1.merkle_hash, st2.merkle_hash);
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
                    effort: None,
                    notes: "ok".into(),
                    recorded_at: Utc::now(),
                    check_file_hashes: BTreeMap::new(),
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
                    effort: None,
                    notes: "Missing lemma".into(),
                    recorded_at: Utc::now(),
                    check_file_hashes: BTreeMap::new(),
                }),
                human_signoff: Some(HumanSignoff {
                    claim_hash: h1,
                    note: "signed earlier".into(),
                    signed_at: Utc::now(),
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
            effort: None,
            notes: "Missing lemma".into(),
            recorded_at: Utc::now(),
            check_file_hashes: BTreeMap::new(),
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
                    effort: None,
                    notes: "Different deeper gap in step 2".into(),
                    recorded_at: Utc::now(),
                    check_file_hashes: BTreeMap::new(),
                }),
                human_signoff: Some(HumanSignoff {
                    claim_hash: st4.merkle_hash.clone(),
                    note: "Routine step accepted as-is.".into(),
                    signed_at: Utc::now(),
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
            effort: None,
            notes: "Counterexample at n = 2".into(),
            recorded_at: Utc::now(),
            check_file_hashes: BTreeMap::new(),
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
}
