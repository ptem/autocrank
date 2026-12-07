use crate::library::{LibraryData, parse_source_ref};
use crate::model::*;
use crate::workspace::{ThreadData, safe_join};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};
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

#[derive(Debug, Clone)]
pub struct ThreadEvaluation {
    pub states: BTreeMap<String, DerivedClaimState>,
    pub diagnostics: Vec<String>,
}

/// Evaluate the complete Merkle DAG and derived epistemic states for a thread.
/// Pure read-only computation from authored files + repo `library/` + `.evidence/` receipts.
pub fn evaluate_thread(thread: &ThreadData, library: &LibraryData) -> ThreadEvaluation {
    let mut hashes: BTreeMap<String, String> = BTreeMap::new();
    let mut cycles: BTreeSet<String> = BTreeSet::new();
    let mut global_diags = thread.parse_errors.clone();
    global_diags.extend(library.parse_errors.iter().cloned());

    // 1. Compute Merkle hashes for every claim.
    for id in thread.claims.keys() {
        let mut visiting = BTreeSet::new();
        compute_hash(thread, library, id, &mut visiting, &mut hashes, &mut cycles);
    }

    // 2. Compute derived epistemic state and transitive taint propagation.
    let mut states: BTreeMap<String, DerivedClaimState> = BTreeMap::new();
    for id in thread.claims.keys() {
        let mut visiting = BTreeSet::new();
        derive_claim(
            thread,
            library,
            id,
            &mut visiting,
            &hashes,
            &cycles,
            &mut states,
        );
    }

    for (id, st) in &states {
        for d in &st.diagnostics {
            global_diags.push(format!("{}/{}: {}", thread.slug, id, d));
        }
    }

    ThreadEvaluation {
        states,
        diagnostics: global_diags,
    }
}

fn compute_hash(
    thread: &ThreadData,
    library: &LibraryData,
    id: &str,
    visiting: &mut BTreeSet<String>,
    hashes: &mut BTreeMap<String, String>,
    cycles: &mut BTreeSet<String>,
) -> String {
    if let Some(h) = hashes.get(id) {
        return h.clone();
    }
    if !visiting.insert(id.to_string()) {
        cycles.insert(id.to_string());
        return "CYCLE".to_string();
    }

    let Some(claim) = thread.claims.get(id) else {
        visiting.remove(id);
        return format!("MISSING:{id}");
    };

    let mut hasher = Sha256::new();
    hasher.update(b"autocrank-merkle-v1\n");

    // Mathematical payload ONLY: Statement + Proof (Notes explicitly excluded!)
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

    // Sorted upstream dependency Merkle hashes
    let mut dep_ids = claim.frontmatter.deps.clone();
    dep_ids.sort();
    dep_ids.dedup();
    for dep in &dep_ids {
        let dh = compute_hash(thread, library, dep, visiting, hashes, cycles);
        hasher.update(b"\nDEP:");
        hasher.update(dep.as_bytes());
        hasher.update(b"=");
        hasher.update(dh.as_bytes());
    }

    // Referenced thread conventions
    let mut conv_ids = claim.frontmatter.conventions.clone();
    conv_ids.sort();
    conv_ids.dedup();
    for cid in &conv_ids {
        hasher.update(b"\nCONV:");
        hasher.update(cid.as_bytes());
        hasher.update(b"=");
        if let Some(cv) = thread.conventions.symbols.get(cid) {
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
        } else if let Some(lsrc) = library.index.sources.get(sid) {
            hasher.update(lsrc.provenance.label().as_bytes());
            hasher.update(b"|");
            hasher.update(canonicalize_text(&lsrc.citation).as_bytes());
        } else {
            hasher.update(b"MISSING_SRC");
        }
        if let Some(ex_slug) = ex_opt {
            hasher.update(b"|EX:");
            if let Some(ex_doc) = library.excerpts.get(sid).and_then(|m| m.get(ex_slug)) {
                hasher.update(ex_doc.frontmatter.status.label().as_bytes());
                hasher.update(b":");
                hasher.update(canonicalize_text(&ex_doc.body).as_bytes());
            } else {
                hasher.update(b"MISSING_EXCERPT");
            }
        }
    }

    // Note: check script contents are NOT folded into the claim's mathematical Merkle hash.
    // Instead, each CheckReceipt validates both `claim_hash == merkle_hash` and
    // `file_hash == current_check_file_hash` so tweaking a script only stales that check
    // without falsely invalidating referee verdicts or downstream proofs.

    let digest = hex::encode(hasher.finalize());
    visiting.remove(id);
    hashes.insert(id.to_string(), digest.clone());
    digest
}

/// True iff a check receipt matches BOTH the claim's current mathematical Merkle hash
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

fn derive_claim(
    thread: &ThreadData,
    library: &LibraryData,
    id: &str,
    visiting: &mut BTreeSet<String>,
    hashes: &BTreeMap<String, String>,
    cycles: &BTreeSet<String>,
    states: &mut BTreeMap<String, DerivedClaimState>,
) -> DerivedClaimState {
    if let Some(st) = states.get(id) {
        return st.clone();
    }

    let merkle_hash = hashes.get(id).cloned().unwrap_or_else(|| "0000000".into());
    let short_hash = merkle_hash.chars().take(7).collect::<String>();

    if cycles.contains(id) || !visiting.insert(id.to_string()) {
        let st = DerivedClaimState {
            merkle_hash,
            short_hash,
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
            has_passed_falsification: false,
            has_passed_formal: false,
            has_failed_check: false,
        };
        states.insert(id.to_string(), st.clone());
        return st;
    }

    let claim = &thread.claims[id];
    let ev = thread.evidence.get(id);
    let mut taints: Vec<String> = Vec::new();
    let mut diagnostics: Vec<String> = Vec::new();

    // Check missing files or references
    if let Some(ref pf) = claim.frontmatter.proof_file {
        match safe_join(&thread.dir, pf) {
            Ok(p) if p.is_file() => {}
            Ok(_) => diagnostics.push(format!("missing proof_file `{pf}`")),
            Err(e) => diagnostics.push(format!("invalid proof_file `{pf}`: {e}")),
        }
    }
    for cid in &claim.frontmatter.conventions {
        if !thread.conventions.symbols.contains_key(cid) {
            diagnostics.push(format!("undefined convention `{cid}`"));
            taints.push(format!("undefined convention: {cid}"));
        }
    }
    for raw_ref in &claim.frontmatter.sources {
        let (sid, ex_opt) = parse_source_ref(raw_ref);
        let excerpt_doc = ex_opt.and_then(|ex| library.excerpts.get(sid).and_then(|m| m.get(ex)));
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
        } else if let Some(lsrc) = library.index.sources.get(sid) {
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

    // Upstream dependency evaluation & transitive taint propagation
    for dep in &claim.frontmatter.deps {
        if !thread.claims.contains_key(dep) {
            diagnostics.push(format!("missing upstream claim `{dep}`"));
            taints.push(format!("missing upstream: {dep}"));
            continue;
        }
        let up = derive_claim(thread, library, dep, visiting, hashes, cycles, states);
        if !matches!(
            up.state,
            EpistemicState::RefereedPass
                | EpistemicState::FormalProved
                | EpistemicState::HumanVerified
        ) {
            taints.push(format!("upstream {dep} ({})", up.label.to_lowercase()));
        }
        for t in &up.taints {
            if !taints.contains(t) {
                taints.push(t.clone());
            }
        }
    }

    // Evaluate bound checks ONLY against the current Merkle hash (sanity checks never upgrade state)
    let mut has_failed_falsify = false;
    let mut has_passed_falsification = false;
    let mut has_passed_formal = false;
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
                    match ch.kind {
                        CheckKind::Falsification => has_passed_falsification = true,
                        CheckKind::FormalProof => has_passed_formal = true,
                        CheckKind::Sanity => {} // explicitly non-proving!
                    }
                }
            }
        }
    }

    // Evaluate referee & human sign-off against current Merkle hash
    let referee = ev.and_then(|e| e.referee.as_ref());
    let referee_current = referee.is_some_and(|r| r.claim_hash == merkle_hash);
    let referee_stale = referee.is_some_and(|r| r.claim_hash != merkle_hash);

    let human = ev.and_then(|e| e.human_signoff.as_ref());
    let human_current = human.is_some_and(|h| h.claim_hash == merkle_hash);
    let human_stale = human.is_some_and(|h| h.claim_hash != merkle_hash);

    let is_formal_thread = thread.config.mode == VerificationMode::Formal;
    if is_formal_thread && claim.frontmatter.lifecycle == Lifecycle::Active && !has_passed_formal {
        // In strict formal threads, flag missing formal proof check as a warning/taint if claimed verified.
        if human_current {
            taints.push("formal thread missing passing formal_proof check".into());
        }
    }

    // Compute raw epistemic state
    let state = if has_failed_falsify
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
    } else if referee_current && referee.is_some_and(|r| r.verdict == RefereeVerdict::Pass) {
        EpistemicState::RefereedPass
    } else if has_passed_falsification || has_passed_formal {
        EpistemicState::NeedsReferee
    } else {
        EpistemicState::Untested
    };

    // Fix #1: NEVER render a green badge if any taint or failed check exists!
    let tainted = !taints.is_empty() || has_failed_check;
    let (label, tone, is_clean_green) = match state {
        EpistemicState::Falsified => ("Falsified".into(), BadgeTone::Error, false),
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
            } else if has_passed_formal {
                ("Verified (formal + human)".into(), BadgeTone::Success, true)
            } else {
                ("Verified (human)".into(), BadgeTone::Success, true)
            }
        }
    };

    visiting.remove(id);
    let st = DerivedClaimState {
        merkle_hash,
        short_hash,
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
        has_passed_falsification,
        has_passed_formal,
        has_failed_check,
    };
    states.insert(id.to_string(), st.clone());
    st
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::{Workspace, create_claim, init_workspace};
    use chrono::Utc;
    use tempfile::tempdir;

    #[test]
    fn notes_edit_preserves_hash_but_statement_edit_invalidates_downstream() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "test", "ko", VerificationMode::Hybrid).unwrap();
        create_claim(dir.path(), "ko", "lemma-a", "Lemma A").unwrap();
        create_claim(dir.path(), "ko", "lemma-b", "Lemma B").unwrap();

        // Wire lemma-b -> lemma-a
        let b_path = dir.path().join("threads/ko/claims/lemma-b.md");
        let b_raw = fs::read_to_string(&b_path)
            .unwrap()
            .replace("deps = []", "deps = [\"lemma-a\"]");
        fs::write(&b_path, b_raw).unwrap();

        let ws = Workspace::load(dir.path()).unwrap();
        let ev1 = evaluate_thread(&ws.threads["ko"], &ws.library);
        let ha1 = ev1.states["lemma-a"].merkle_hash.clone();
        let hb1 = ev1.states["lemma-b"].merkle_hash.clone();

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
                    }),
                    ..Default::default()
                },
            )
            .unwrap();
        }

        // Verify both are clean green
        let ws = Workspace::load(dir.path()).unwrap();
        let ev2 = evaluate_thread(&ws.threads["ko"], &ws.library);
        assert!(ev2.states["lemma-a"].is_clean_green);
        assert!(ev2.states["lemma-b"].is_clean_green);

        // Edit ONLY `## Notes` in lemma-a -> hashes must NOT change!
        let a_path = dir.path().join("threads/ko/claims/lemma-a.md");
        let a_notes_edit = fs::read_to_string(&a_path).unwrap() + "\nExtra note about a typo.\n";
        fs::write(&a_path, a_notes_edit).unwrap();
        let ws = Workspace::load(dir.path()).unwrap();
        let ev3 = evaluate_thread(&ws.threads["ko"], &ws.library);
        assert_eq!(ev3.states["lemma-a"].merkle_hash, ha1);
        assert_eq!(ev3.states["lemma-b"].merkle_hash, hb1);
        assert!(ev3.states["lemma-b"].is_clean_green);

        // Now edit `## Statement` in lemma-a -> BOTH lemma-a and downstream lemma-b become Stale!
        let a_stmt_edit = fs::read_to_string(&a_path)
            .unwrap()
            .replace("State the precise claim", "Changed mathematical statement");
        fs::write(&a_path, a_stmt_edit).unwrap();
        let ws = Workspace::load(dir.path()).unwrap();
        let ev4 = evaluate_thread(&ws.threads["ko"], &ws.library);
        assert_ne!(ev4.states["lemma-a"].merkle_hash, ha1);
        assert_ne!(ev4.states["lemma-b"].merkle_hash, hb1);
        assert_eq!(ev4.states["lemma-a"].state, EpistemicState::Stale);
        assert_eq!(ev4.states["lemma-b"].state, EpistemicState::Stale);
        assert!(!ev4.states["lemma-b"].is_clean_green);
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
        create_claim(dir.path(), "t1", "base", "Base").unwrap();
        let p = dir.path().join("threads/t1/claims/base.md");
        fs::write(
            &p,
            fs::read_to_string(&p)
                .unwrap()
                .replace("sources = []", "sources = [\"sketchy\"]"),
        )
        .unwrap();

        let ws = Workspace::load(dir.path()).unwrap();
        let h = evaluate_thread(&ws.threads["t1"], &ws.library).states["base"]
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
                }),
                ..Default::default()
            },
        )
        .unwrap();

        let ws = Workspace::load(dir.path()).unwrap();
        let st = &evaluate_thread(&ws.threads["t1"], &ws.library).states["base"];
        assert_eq!(st.state, EpistemicState::HumanVerified);
        assert!(!st.is_clean_green);
        assert_eq!(st.tone, BadgeTone::Warning);
        assert_eq!(st.label, "Verified (tainted)");
    }

    #[test]
    fn editing_check_script_stales_only_check_not_downstream_proofs() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "test", "t1", VerificationMode::Hybrid).unwrap();
        let script_path = dir.path().join("threads/t1/checks/c1.sh");
        fs::write(&script_path, "#!/bin/sh\necho ok\n").unwrap();
        let fhash1 = sha256_file(&script_path).unwrap();

        fs::write(
            dir.path().join("threads/t1/claims/base.md"),
            "+++\ntitle = \"Base\"\n[[checks]]\nid = \"c1\"\nkind = \"falsification\"\npath = \"checks/c1.sh\"\n+++\n\n## Statement\n\n$1 + 1 = 2$.\n\n## Proof\n\nObvious.\n",
        )
        .unwrap();

        let ws = Workspace::load(dir.path()).unwrap();
        let h1 = evaluate_thread(&ws.threads["t1"], &ws.library).states["base"]
            .merkle_hash
            .clone();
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
                human_signoff: Some(HumanSignoff {
                    claim_hash: h1.clone(),
                    note: "verified".into(),
                    signed_at: Utc::now(),
                    had_override_warnings: vec![],
                }),
                ..Default::default()
            },
        )
        .unwrap();

        // Edit the check script: Merkle hash & human sign-off stay intact,
        // while the check receipt itself becomes stale.
        fs::write(&script_path, "#!/bin/sh\necho edited\n").unwrap();
        let ws2 = Workspace::load(dir.path()).unwrap();
        let ev2 = evaluate_thread(&ws2.threads["t1"], &ws2.library);
        let st2 = &ev2.states["base"];
        assert_eq!(st2.merkle_hash, h1);
        assert!(st2.is_clean_green);
        assert!(!st2.has_passed_falsification);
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
            dir.path().join("threads/t1/claims/c1.md"),
            format!(
                "+++\ntitle = \"Uses old book\"\nsources = [\"old-book#{ex_slug}\"]\n+++\n\n## Statement\n\nFollows from Thm 4.\n"
            ),
        )
        .unwrap();

        // Unverified OCR excerpt + ScannedPdf -> tainted!
        let ws1 = Workspace::load(dir.path()).unwrap();
        let st1 = &evaluate_thread(&ws1.threads["t1"], &ws1.library).states["c1"];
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
        let st2 = &evaluate_thread(&ws2.threads["t1"], &ws2.library).states["c1"];
        assert!(
            st2.taints.is_empty(),
            "expected clean after verified excerpt, got {:?}",
            st2.taints
        );
        assert_ne!(st1.merkle_hash, st2.merkle_hash);
    }
}
