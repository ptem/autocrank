use crate::merkle::{ThreadEvaluation, is_check_receipt_current_for_state};
use crate::model::*;
use crate::workspace::ThreadData;

const MIN_STATEMENT_CHARS: usize = 15;
const MIN_STATEMENT_WORDS: usize = 3;
const MIN_PROOF_CHARS: usize = 30;
const MIN_PROOF_WORDS: usize = 5;

const VACUOUS_PROOF_MARKERS: &[&str] = &[
    "todo",
    "fixme",
    "tbd",
    "to be done",
    "see above",
    "see below",
    "obvious",
    "obviously",
    "obviously true",
    "trivial",
    "trivially true",
    "left as exercise",
    "left as an exercise",
    "left to the reader",
    "exercise for the reader",
    "by inspection",
    "by definition",
    "clear",
    "clearly",
    "qed",
];

const HANDWAVE_PHRASES: &[&str] = &[
    "as is well known",
    "it is well known that",
    "well-known in the literature",
    "well known in the literature",
    "left to the reader",
    "left as an exercise",
    "left as exercise",
    "exercise for the reader",
    "proof omitted",
    "proof is omitted",
    "details are omitted",
    "details omitted",
    "by a standard argument",
    "by an obvious argument",
    "by an elementary argument",
    "by a routine argument",
];

const PLACEHOLDER_STATEMENTS: &[&str] = &[
    "state the precise claim, objects, maps, and reduction to the known classical case.",
    "state the extracted lemma or claim precisely here.",
    "state the precise definition here.",
    "give the precise setup, objects, assumptions, and constructions here.",
    "describe the worked example, toy model, or computational experiment here.",
    "describe the approach that was attempted here.",
];
const PLACEHOLDER_PROOF: &str = "write the proof here";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrecheckFinding {
    pub code: &'static str,
    pub message: String,
}

#[derive(Debug, Clone, Default)]
pub struct PrecheckReport {
    /// Hard pre-check failures that reject before spending LLM referee tokens.
    pub blockers: Vec<PrecheckFinding>,
    /// Advisory warnings injected into the referee prompt for scrutiny.
    pub warnings: Vec<PrecheckFinding>,
}

impl PrecheckReport {
    pub fn has_blockers(&self) -> bool {
        !self.blockers.is_empty()
    }

    pub fn format_blocker_notes(&self) -> String {
        let mut lines = Vec::new();
        lines.push("Deterministic pre-check blocked referee run before invoking LLM:".to_string());
        for b in &self.blockers {
            lines.push(format!("- [{}] {}", b.code, b.message));
        }
        if !self.warnings.is_empty() {
            lines.push("Additional warnings:".to_string());
            for w in &self.warnings {
                lines.push(format!("- [{}] {}", w.code, w.message));
            }
        }
        lines.join("\n")
    }
}

/// Strip genuine Markdown inline code spans on a single line while preserving LaTeX grave
/// accents (`\`a`, `\`e`), LaTeX single/double quotes (`` `word' ``, `` ``word'' ``), and any
/// unpaired backticks as literal text.
fn strip_inline_code_on_line(line: &str) -> String {
    let bytes = line.as_bytes();
    let len = bytes.len();
    let mut out = String::with_capacity(len);
    let mut i = 0usize;
    while i < len {
        if bytes[i] == b'`' {
            // Count consecutive preceding backslashes: odd count means escaped grave accent (`\`e`).
            let mut bs = 0usize;
            let mut p = i;
            while p > 0 && bytes[p - 1] == b'\\' {
                bs += 1;
                p -= 1;
            }
            if bs % 2 == 1 {
                out.push('`');
                i += 1;
                continue;
            }
            let mut run = 0usize;
            while i + run < len && bytes[i + run] == b'`' {
                run += 1;
            }
            let body_start = i + run;
            // Find matching unescaped closing backtick run of exact length `run` on this line.
            let mut k = body_start;
            let mut close_start = None;
            while k < len {
                if bytes[k] == b'`' {
                    let mut cbs = 0usize;
                    let mut cp = k;
                    while cp > 0 && bytes[cp - 1] == b'\\' {
                        cbs += 1;
                        cp -= 1;
                    }
                    let mut crun = 0usize;
                    while k + crun < len && bytes[k + crun] == b'`' {
                        crun += 1;
                    }
                    if cbs.is_multiple_of(2) && crun == run {
                        close_start = Some(k);
                        break;
                    }
                    k += crun;
                } else {
                    k += 1;
                }
            }
            if let Some(ce) = close_start {
                let interior = &line[body_start..ce];
                let looks_like_latex_quote = (run == 2 && interior.contains("''"))
                    || (run == 1
                        && (interior.contains("''")
                            || interior.contains("' ")
                            || interior.contains("'\t")
                            || interior.contains("',")
                            || interior.contains("'.")
                            || interior.contains("';")
                            || interior.contains("')")
                            || interior.ends_with('\'')));
                if !looks_like_latex_quote {
                    i = ce + run;
                    continue;
                }
            }
            out.push_str(&line[i..body_start]);
            i = body_start;
            continue;
        }
        let ch = line[i..].chars().next().unwrap_or(' ');
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

/// Strip markdown structural noise (code fences, inline backticks, heading prefixes, quotes, HRs)
/// so empty wrappers cannot disguise a vacuous statement or proof.
fn strip_markdown_noise(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut in_fence = false;
    for line in input.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        if trimmed.len() >= 3
            && (trimmed.chars().all(|c| c == '-')
                || trimmed.chars().all(|c| c == '*')
                || trimmed.chars().all(|c| c == '_'))
        {
            continue;
        }
        let s = trimmed
            .trim_start_matches('>')
            .trim_start()
            .trim_start_matches('#')
            .trim();
        if !s.is_empty() {
            let line_no_code = strip_inline_code_on_line(s);
            let norm = line_no_code.trim();
            if !norm.is_empty() {
                if !out.is_empty() {
                    out.push(' ');
                }
                out.push_str(norm);
            }
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn word_count(s: &str) -> usize {
    s.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .count()
}

fn contains_word_ci(haystack: &str, needle_upper: &str) -> bool {
    let h_bytes = haystack.as_bytes();
    let h_upper = haystack.to_ascii_uppercase();
    let mut start = 0;
    while let Some(pos) = h_upper[start..].find(needle_upper) {
        let abs = start + pos;
        let end = abs + needle_upper.len();
        let before_ok =
            abs == 0 || !h_bytes[abs - 1].is_ascii_alphanumeric() && h_bytes[abs - 1] != b'_';
        let after_ok =
            end == h_bytes.len() || !h_bytes[end].is_ascii_alphanumeric() && h_bytes[end] != b'_';
        if before_ok && after_ok {
            return true;
        }
        start = abs + 1;
    }
    false
}

/// Check if a LaTeX macro like `\cL` appears as a full control sequence in `text`.
fn contains_tex_macro(text: &str, macro_name: &str) -> bool {
    if !macro_name.starts_with('\\') || macro_name.len() < 2 {
        return false;
    }
    let bytes = text.as_bytes();
    let mut start = 0;
    while let Some(pos) = text[start..].find(macro_name) {
        let abs = start + pos;
        let end = abs + macro_name.len();
        // If macro name ends with an ASCII letter, the next char must NOT be an ASCII letter
        // (so `\c` does not match `\cos`).
        let last_is_alpha = macro_name
            .as_bytes()
            .last()
            .is_some_and(|b| b.is_ascii_alphabetic());
        let after_ok = !last_is_alpha || end == bytes.len() || !bytes[end].is_ascii_alphabetic();
        if after_ok {
            return true;
        }
        start = abs + 1;
    }
    false
}

/// Run statement-only deterministic pre-checks for proof-free Stage 1 falsification (`triage falsify`).
/// Reuses `run_referee_prechecks`, drops proof-only blockers (`vacuous_proof`, `placeholder_proof`,
/// `missing_proof_file`, `stub_marker`, `handwave_gesture`), and elevates `non_claim_card` to a blocker.
pub fn run_triage_s1_prechecks(
    ws: &crate::workspace::Workspace,
    td: &ThreadData,
    eval: &ThreadEvaluation,
    claim_id: &str,
) -> PrecheckReport {
    let mut report = run_referee_prechecks(ws, td, eval, claim_id);
    report.blockers.retain(|b| {
        !matches!(
            b.code,
            "placeholder_proof"
                | "vacuous_proof"
                | "missing_proof_file"
                | "stub_marker"
                | "handwave_gesture"
        )
    });
    let mut non_claim = Vec::new();
    report.warnings.retain(|w| {
        if w.code == "non_claim_card" {
            non_claim.push(w.clone());
            false
        } else {
            true
        }
    });
    report.blockers.extend(non_claim);
    report
}

/// Run deterministic, zero-token pre-checks on a card before invoking an LLM referee.
/// Purely additive: can only catch broken/vacuous drafts or surface warnings, never upgrade status.
pub fn run_referee_prechecks(
    ws: &crate::workspace::Workspace,
    td: &ThreadData,
    eval: &ThreadEvaluation,
    claim_id: &str,
) -> PrecheckReport {
    let mut report = PrecheckReport::default();
    let Some(doc) = td.claims.get(claim_id) else {
        report.blockers.push(PrecheckFinding {
            code: "missing_claim",
            message: format!("Card `{claim_id}` does not exist in thread `{}`.", td.slug),
        });
        return report;
    };

    if eval
        .states
        .get(claim_id)
        .is_some_and(|st| st.statement_lock_broken)
    {
        report.blockers.push(PrecheckFinding {
            code: "statement_lock_broken",
            message: "Statement lock is broken: statement was edited while locked. Revert the edit or run `autocrank lock-statement --unlock`.".into(),
        });
    }

    if doc.frontmatter.kind != CardKind::Claim {
        report.warnings.push(PrecheckFinding {
            code: "non_claim_card",
            message: format!(
                "Card `{claim_id}` has `kind = \"{}\"` (definitions, examples, and dead ends do not require blind referee passes).",
                doc.frontmatter.kind.label()
            ),
        });
    }

    if let Some(ref ae) = doc.frontmatter.audited_excerpt {
        let (ae_sid, ae_ex) = crate::library::parse_source_ref(ae);
        if ae_ex.is_some()
            && doc
                .frontmatter
                .sources
                .iter()
                .any(|s| crate::library::parse_source_ref(s) == (ae_sid, ae_ex))
        {
            report.warnings.push(PrecheckFinding {
                code: "circular_audited_excerpt",
                message: format!(
                    "`audited_excerpt = \"{ae}\"` is also listed in `sources`; remove it from `sources` to avoid circular citations and `suspect` deadlocks."
                ),
            });
        }
    }

    // 1. Statement vacuousness / starter placeholder / unhashed heading qualifier check
    if let Some((_, msg)) = crate::workspace::statement_heading_qualifier_warning(&doc.body) {
        report.warnings.push(PrecheckFinding {
            code: "statement_heading_qualifier",
            message: msg,
        });
    }
    if let Some((_, msg)) = crate::workspace::notes_subheading_warning(&doc.body) {
        report.warnings.push(PrecheckFinding {
            code: "notes_subheading_hashed",
            message: msg,
        });
    }
    let stmt_clean = strip_markdown_noise(&doc.statement_section);
    let stmt_low = stmt_clean.to_ascii_lowercase();
    if PLACEHOLDER_STATEMENTS.iter().any(|p| stmt_low.contains(p)) {
        report.blockers.push(PrecheckFinding {
            code: "placeholder_statement",
            message: "`## Statement` still contains the default starter placeholder text.".into(),
        });
    } else if stmt_clean.chars().count() < MIN_STATEMENT_CHARS
        || word_count(&stmt_clean) < MIN_STATEMENT_WORDS
    {
        report.blockers.push(PrecheckFinding {
            code: "vacuous_statement",
            message: format!(
                "`## Statement` is too short ({} chars, {} words; minimum {MIN_STATEMENT_CHARS} chars / {MIN_STATEMENT_WORDS} words).",
                stmt_clean.chars().count(),
                word_count(&stmt_clean)
            ),
        });
    }

    // 2. Resolve proof text (inline `## Proof` + optional `proof_file` or `proof_file#label`) — Claim cards only!
    let mut external_proof = String::new();
    let mut external_is_markup_source = false;
    if doc.frontmatter.kind == CardKind::Claim
        && let Some(ref pf) = doc.frontmatter.proof_file
    {
        match crate::proof_file::resolve_proof_file(&td.dir, pf) {
            Ok(resolved) => {
                external_is_markup_source = std::path::Path::new(&resolved.path_str)
                    .extension()
                    .is_some_and(|e| {
                        e.eq_ignore_ascii_case("tex") || e.eq_ignore_ascii_case("typ")
                    });
                external_proof = resolved.target_text_for_prechecks();
            }
            Err(e) => {
                report.blockers.push(PrecheckFinding {
                    code: "missing_proof_file",
                    message: format!("Declared `proof_file = \"{pf}\"` cannot be resolved: {e}"),
                });
            }
        }
    }

    let combined_proof = if external_proof.is_empty() {
        doc.proof_section.clone()
    } else if doc.proof_section.trim().is_empty() {
        external_proof.clone()
    } else {
        format!("{}\n\n{}", doc.proof_section, external_proof)
    };

    if doc.frontmatter.kind == CardKind::Claim {
        // Check if a current passing formal Lean proof exists on this Merkle hash (canonical or legacy)
        let has_current_formal_pass = eval.states.get(claim_id).is_some_and(|st| {
            td.evidence.get(claim_id).is_some_and(|ev| {
                doc.frontmatter.checks.iter().any(|ch| {
                    ch.kind == CheckKind::FormalProof
                        && ev.checks.get(&ch.id).is_some_and(|rec| {
                            rec.passed && is_check_receipt_current_for_state(td, ch, rec, st)
                        })
                })
            })
        });

        let inline_clean = strip_markdown_noise(&doc.proof_section);
        let ext_clean = if external_proof.is_empty() {
            String::new()
        } else if external_is_markup_source {
            // `.tex`/`.typ` sources contain no Markdown backtick code spans; comments are already
            // stripped by `target_text_for_prechecks()`.
            external_proof
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
        } else {
            strip_markdown_noise(&external_proof)
        };
        let proof_clean = match (inline_clean.is_empty(), ext_clean.is_empty()) {
            (true, true) => String::new(),
            (false, true) => inline_clean,
            (true, false) => ext_clean,
            (false, false) => format!("{inline_clean} {ext_clean}"),
        };
        let proof_low = proof_clean.to_ascii_lowercase();

        if !has_current_formal_pass {
            let alpha_only: String = proof_low
                .chars()
                .filter(|c| c.is_alphanumeric() || c.is_whitespace())
                .collect::<String>()
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ");
            if proof_low.contains(PLACEHOLDER_PROOF) {
                report.blockers.push(PrecheckFinding {
                    code: "placeholder_proof",
                    message: "`## Proof` still contains the default starter placeholder text."
                        .into(),
                });
            } else if VACUOUS_PROOF_MARKERS.contains(&alpha_only.as_str()) {
                report.blockers.push(PrecheckFinding {
                    code: "vacuous_proof",
                    message: format!("Proof reduces to vacuous marker `{alpha_only}`."),
                });
            } else if proof_clean.chars().count() < MIN_PROOF_CHARS
                || word_count(&proof_clean) < MIN_PROOF_WORDS
            {
                report.blockers.push(PrecheckFinding {
                    code: "vacuous_proof",
                    message: format!(
                        "Proof text is too short ({} chars, {} words; minimum {MIN_PROOF_CHARS} chars / {MIN_PROOF_WORDS} words, and no passing formal Lean proof is bound).",
                        proof_clean.chars().count(),
                        word_count(&proof_clean)
                    ),
                });
            }
        }

        // 3. Unresolved stub markers inside proof (TODO, FIXME, TBD, [FILL IN], ???)
        for token in ["TODO", "FIXME", "TBD"] {
            if contains_word_ci(&proof_clean, token) {
                report.blockers.push(PrecheckFinding {
                    code: "stub_marker",
                    message: format!("Proof contains unresolved stub marker `{token}`."),
                });
            }
        }
        if proof_clean.contains("???") || proof_low.contains("[fill in") {
            report.blockers.push(PrecheckFinding {
                code: "stub_marker",
                message: "Proof contains unresolved placeholder (`???` or `[fill in...]`).".into(),
            });
        }

        // 4. Vague handwave gestures inside proof
        for phrase in HANDWAVE_PHRASES {
            if proof_low.contains(phrase) {
                report.blockers.push(PrecheckFinding {
                    code: "handwave_gesture",
                    message: format!(
                        "Proof uses vague handwave phrase \"{phrase}\". Replace with an explicit derivation, upstream dep, or pinned source excerpt."
                    ),
                });
            }
        }
    }

    // 5. Advisory: effective convention macros (thread + workspace shared) used in Statement/Proof
    // but omitted from frontmatter `conventions = [...]`
    let full_math = format!("{}\n{}", doc.statement_section, combined_proof);
    for (key, (conv, is_shared, _)) in ws.effective_conventions(&td.slug) {
        if conv.is_cosmetic_only() || doc.frontmatter.conventions.iter().any(|k| k == &key) {
            continue;
        }
        if let Some((macro_name, _)) = conv.effective_tex_macro(&key)
            && contains_tex_macro(&full_math, &macro_name)
        {
            let scope = if is_shared { "shared" } else { "thread" };
            report.warnings.push(PrecheckFinding {
                code: "unlinked_convention",
                message: format!(
                    "Uses macro `{macro_name}` from {scope} convention `{key}`, but `{key}` is not listed in `conventions = [...]` (edits to `{key}` will not invalidate this card's Merkle hash)."
                ),
            });
        }
    }

    // 6. Advisory: unverified, tampered, or suspect cited excerpts (direct + transitive `context`)
    let skip_ae = doc.frontmatter.audited_excerpt.as_deref().and_then(|ae| {
        let (asid, aex_opt) = crate::library::parse_source_ref(ae);
        aex_opt.map(|aex| (asid, aex))
    });
    let direct_seeds: Vec<(String, String)> = doc
        .frontmatter
        .sources
        .iter()
        .filter_map(|raw_src| {
            let (src_id, ex_slug) = crate::library::parse_source_ref(raw_src);
            ex_slug.map(|ex_id| (src_id.to_string(), ex_id.to_string()))
        })
        .collect();
    for visited in ws.library.walk_excerpt_bfs(direct_seeds, skip_ae) {
        let src_id = &visited.source_id;
        let ex_id = &visited.excerpt_slug;
        let role_lbl = if visited.is_direct {
            "Cited excerpt"
        } else {
            "Prerequisite context excerpt"
        };
        match ws.library.effective_excerpt_status(src_id, ex_id) {
            crate::library::EffectiveExcerptStatus::Missing
            | crate::library::EffectiveExcerptStatus::Verified => {}
            crate::library::EffectiveExcerptStatus::UnreadableReceipt => {
                report.warnings.push(PrecheckFinding {
                    code: "excerpt_receipt_invalid",
                    message: format!(
                        "{role_lbl} `{src_id}#{ex_id}` has an unreadable verification receipt under `.evidence/_excerpts/` (repair or re-verify against the source PDF)."
                    ),
                });
            }
            crate::library::EffectiveExcerptStatus::ModifiedAfterVerify => {
                report.warnings.push(PrecheckFinding {
                    code: "excerpt_modified_after_verify",
                    message: format!(
                        "{role_lbl} `{src_id}#{ex_id}` was modified after verification (re-verify against the source PDF)."
                    ),
                });
            }
            crate::library::EffectiveExcerptStatus::MissingReceipt => {
                report.warnings.push(PrecheckFinding {
                    code: "excerpt_receipt_missing",
                    message: format!(
                        "{role_lbl} `{src_id}#{ex_id}` is marked verified without a receipt under `.evidence/_excerpts/` (re-verify against the source PDF or run `autocrank migrate-hashes` in an interactive terminal)."
                    ),
                });
            }
            eff @ (crate::library::EffectiveExcerptStatus::Draft
            | crate::library::EffectiveExcerptStatus::OcrUnverified) => {
                report.warnings.push(PrecheckFinding {
                    code: "unverified_excerpt",
                    message: format!(
                        "{role_lbl} `{src_id}#{ex_id}` has status `{}` (human verification required via interactive terminal or `autocrank serve`; agents must not self-verify).",
                        eff.prompt_tag()
                    ),
                });
            }
        }
    }

    // 6b. Advisory: cited spool items whose `.spool` blob is not hydrated locally
    warn_unhydrated_cited_spools(ws, doc, &mut report);

    // 7. Advisory: surface structural diagnostics and suspect source warnings from Merkle evaluator
    if let Some(st) = eval.states.get(claim_id) {
        if st.has_suspect_taint() {
            report.warnings.push(PrecheckFinding {
                code: "suspect_source",
                message: "This card depends (directly or transitively) on a `SRC` excerpt flagged `suspect` — pause and resolve the external source before trusting proofs.".into(),
            });
        }
        if st.check_modified_since_referee {
            report.warnings.push(PrecheckFinding {
                code: "check_modified_since_referee",
                message: "A bound check script was modified since the last referee pass.".into(),
            });
        }
        for d in &st.diagnostics {
            report.warnings.push(PrecheckFinding {
                code: "structural_diagnostic",
                message: d.clone(),
            });
        }
    }

    report
}

fn warn_unhydrated_cited_spools(
    ws: &crate::workspace::Workspace,
    doc: &ClaimDoc,
    report: &mut PrecheckReport,
) {
    let mut warned = std::collections::BTreeSet::new();
    for raw_ref in doc
        .frontmatter
        .deps
        .iter()
        .chain(doc.frontmatter.sources.iter())
    {
        if let Some((mount, item_id)) = crate::identifiers::parse_spool_ref(raw_ref)
            && let Some(m) = ws.spools.get_mount(mount)
            && crate::spool::find_hydrated_spool_blob(&m.file_sha256).is_none()
            && warned.insert(mount.to_string())
        {
            report.warnings.push(PrecheckFinding {
                code: "unhydrated_spool",
                message: format!(
                    "Cited spool `@{mount}` (e.g. `@{mount}/{item_id}`) is not downloaded locally; run `autocrank spool fetch {mount}` before refereeing so the referee can inspect its statement."
                ),
            });
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::merkle::evaluate_workspace;
    use crate::workspace::{Workspace, create_card, init_workspace};
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn blocks_vacuous_and_handwave_proofs() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "demo", "t1", VerificationMode::Hybrid).unwrap();
        create_card(dir.path(), "t1", "c1", "Claim 1", CardKind::Claim).unwrap();

        // Starter template should be blocked as placeholder statement & proof
        let ws = Workspace::load(dir.path()).unwrap();
        let td = &ws.threads["t1"];
        let eval = &evaluate_workspace(&ws).threads["t1"];
        let rep = run_referee_prechecks(&ws, td, eval, "c1");
        assert!(rep.has_blockers());
        assert!(
            rep.blockers
                .iter()
                .any(|b| b.code == "placeholder_statement")
        );
        assert!(rep.blockers.iter().any(|b| b.code == "placeholder_proof"));

        // Handwave + TODO should be blocked
        fs::write(
            dir.path().join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Claim 1\"\n+++\n\n## Statement\n\nFor every prime $p \\ge 5$, the sequence $a_p$ converges.\n\n## Proof\n\nAs is well known, the tail vanishes by a standard argument. TODO: fill in the constant bound.\n",
        )
        .unwrap();
        let ws2 = Workspace::load(dir.path()).unwrap();
        let td2 = &ws2.threads["t1"];
        let eval2 = &evaluate_workspace(&ws2).threads["t1"];
        let rep2 = run_referee_prechecks(&ws2, td2, eval2, "c1");
        assert!(rep2.blockers.iter().any(|b| b.code == "handwave_gesture"));
        assert!(rep2.blockers.iter().any(|b| b.code == "stub_marker"));
    }

    #[test]
    fn passes_clean_proof_and_warns_on_unlinked_convention_macro() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "demo", "t1", VerificationMode::Hybrid).unwrap();
        fs::write(
            dir.path().join("threads/t1/conventions.toml"),
            "[symbols.laplacian]\nsymbol = '$\\cL$'\ndefinition = 'Normalized graph Laplacian'\nkatex_macro = ['\\cL', '\\mathcal{L}']\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Spectral bound\"\nconventions = []\n+++\n\n## Statement\n\nThe smallest nonzero eigenvalue of $\\cL$ satisfies $\\lambda_2 \\ge h(G)^2 / 2$.\n\n## Proof\n\nApply the discrete coarea formula to the eigenvector $f$ normalized so that $\\sum_v d_v f(v) = 0$, then bound the Rayleigh quotient by Cauchy-Schwarz.\n",
        )
        .unwrap();

        let ws = Workspace::load(dir.path()).unwrap();
        let td = &ws.threads["t1"];
        let eval = &evaluate_workspace(&ws).threads["t1"];
        let rep = run_referee_prechecks(&ws, td, eval, "c1");
        assert!(
            !rep.has_blockers(),
            "unexpected blockers: {:?}",
            rep.blockers
        );
        assert!(
            rep.warnings.iter().any(|w| w.code == "unlinked_convention"),
            "expected unlinked_convention warning, got {:?}",
            rep.warnings
        );

        // Non-claim cards (`definition` / `example`) must NOT fail with `vacuous_proof` blockers!
        create_card(
            dir.path(),
            "t1",
            "d1",
            "Setup definition",
            CardKind::Definition,
        )
        .unwrap();
        fs::write(
            dir.path().join("threads/t1/cards/d1.md"),
            "+++\ntitle = \"Setup definition\"\nkind = \"definition\"\n+++\n\n## Definition\n\nLet $G$ be a finite reductive group acting linearly on a finite-dimensional vector space $V$.\n",
        )
        .unwrap();
        let ws_def = Workspace::load(dir.path()).unwrap();
        let rep_def = run_referee_prechecks(
            &ws_def,
            &ws_def.threads["t1"],
            &evaluate_workspace(&ws_def).threads["t1"],
            "d1",
        );
        assert!(
            !rep_def.has_blockers(),
            "definitions must not trigger proof blockers: {:?}",
            rep_def.blockers
        );

        // Scoped `proof_file#label`: preamble macros and TeX comments must NOT pad a vacuous proof!
        fs::create_dir_all(dir.path().join("threads/t1/notes")).unwrap();
        let padded_tex = concat!(
            "\\newcommand{\\LongMacroOne}{This very long macro text has plenty of words to fool naive checkers.}\n",
            "\\newcommand{\\LongMacroTwo}{Another huge macro with many words and symbols for padding.}\n",
            "\\begin{document}\n",
            "\\begin{theorem}\\label{thm:short}\n",
            "\\LongMacroOne\n",
            "\\end{theorem}\n",
            "\\begin{proof}\n",
            "% Commented out long fake proof with twenty extra words and TODO should be stripped completely!\n",
            "Trivial.\n",
            "\\end{proof}\n",
            "\\end{document}\n",
        );
        fs::write(dir.path().join("threads/t1/notes/paper.tex"), padded_tex).unwrap();
        fs::write(
            dir.path().join("threads/t1/cards/c-short.md"),
            "+++\ntitle = \"Short Fragment\"\nproof_file = \"notes/paper.tex#thm:short\"\n+++\n\n## Statement\n\nFor every integer $n \\ge 1$, the bounded operator $T_n$ has non-negative trace.\n",
        )
        .unwrap();
        let ws_pf = Workspace::load(dir.path()).unwrap();
        let rep_pf = run_referee_prechecks(
            &ws_pf,
            &ws_pf.threads["t1"],
            &evaluate_workspace(&ws_pf).threads["t1"],
            "c-short",
        );
        assert!(
            rep_pf.blockers.iter().any(|b| b.code == "vacuous_proof"),
            "expected vacuous_proof blocker ignoring preamble/comments, got blockers={:?} warnings={:?}",
            rep_pf.blockers,
            rep_pf.warnings
        );
        assert!(
            !rep_pf.blockers.iter().any(|b| b.code == "stub_marker"),
            "commented TODO must not trigger stub_marker blocker"
        );
    }

    #[test]
    fn warns_on_transitive_unverified_context_without_self_warning_on_audited_cycle() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "ctx-precheck", "t1", VerificationMode::Informal).unwrap();
        let pdf = root.join("paper.pdf");
        fs::write(&pdf, b"%PDF-1.4\nbody").unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(crate::library::add_local_pdf(
            root,
            &pdf,
            Some("Paper (2024)"),
            Some("paper"),
            false,
        ))
        .unwrap();

        // ex-top (verified) -> context ex-mid (verified) -> context ex-leaf (ocr_unverified)
        crate::library::create_excerpt_with_body(
            root,
            "paper",
            "Top Thm",
            Some("3"),
            Some(3),
            ExcerptStatus::Verified,
            Some("Top statement."),
        )
        .unwrap();
        crate::library::create_excerpt_with_body(
            root,
            "paper",
            "Mid Lem",
            Some("2"),
            Some(2),
            ExcerptStatus::Verified,
            Some("Mid statement."),
        )
        .unwrap();
        crate::library::create_excerpt_with_body(
            root,
            "paper",
            "Leaf Setup",
            Some("1"),
            Some(1),
            ExcerptStatus::OcrUnverified,
            Some("Leaf setup."),
        )
        .unwrap();

        fs::write(
            root.join("library/excerpts/paper/top-thm.md"),
            "+++\ntitle = \"Top Thm\"\npages = \"3\"\npage = 3\nstatus = \"verified\"\ncontext = [\"mid-lem\"]\n+++\n\nTop statement.\n",
        )
        .unwrap();
        fs::write(
            root.join("library/excerpts/paper/mid-lem.md"),
            "+++\ntitle = \"Mid Lem\"\npages = \"2\"\npage = 2\nstatus = \"verified\"\ncontext = [\"leaf-setup\"]\n+++\n\nMid statement.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Uses Top\"\nsources = [\"paper#top-thm\"]\n+++\n\n## Statement\n\nFollows from Top Thm.\n\n## Proof\n\nApply Top Thm directly with all hypotheses checked explicitly against the standing setup.\n",
        )
        .unwrap();

        let ws = Workspace::load(root).unwrap();
        let eval = evaluate_workspace(&ws);
        let rep = run_referee_prechecks(&ws, &ws.threads["t1"], &eval.threads["t1"], "c1");
        assert!(
            rep.warnings.iter().any(|w| {
                w.code == "unverified_excerpt"
                    && w.message.contains("Prerequisite context excerpt")
                    && w.message.contains("paper#leaf-setup")
            }),
            "expected transitive unverified_excerpt warning for leaf-setup, got {:?}",
            rep.warnings
        );

        // Cyclic context back to a card's own `audited_excerpt` must NOT trigger a self-warning.
        fs::write(
            root.join("library/excerpts/paper/leaf-setup.md"),
            "+++\ntitle = \"Leaf Setup\"\npages = \"1\"\npage = 1\nstatus = \"ocr_unverified\"\ncontext = [\"mid-lem\"]\n+++\n\nLeaf setup.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/audit-leaf.md"),
            "+++\ntitle = \"Audit Leaf\"\naudited_excerpt = \"paper#leaf-setup\"\nsources = [\"paper#mid-lem\"]\n+++\n\n## Statement\n\nLeaf setup.\n\n## Proof\n\nDirect verification of the leaf setup using all assumptions explicitly without circularity.\n",
        )
        .unwrap();
        let ws2 = Workspace::load(root).unwrap();
        let eval2 = evaluate_workspace(&ws2);
        let rep2 =
            run_referee_prechecks(&ws2, &ws2.threads["t1"], &eval2.threads["t1"], "audit-leaf");
        assert!(
            !rep2
                .warnings
                .iter()
                .any(|w| w.message.contains("paper#leaf-setup")),
            "audited_excerpt cycle must not self-warn on paper#leaf-setup: {:?}",
            rep2.warnings
        );
    }

    #[test]
    fn strip_markdown_noise_preserves_latex_quotes_and_grave_accents() {
        // Escaped LaTeX grave accents (`\`a`, `\`e`) must not truncate remaining text or hide TODO
        let grave = r"By Br\`ezis (\`a la Lions), the operator is coercive. TODO finish bound.";
        let cleaned_grave = strip_markdown_noise(grave);
        assert!(cleaned_grave.contains("coercive"));
        assert!(cleaned_grave.contains("TODO"));

        // Lone TeX single quote (`good') and paired TeX single quotes (`good' ... `bad') stay intact
        let single_q = "We call this `good' and apply Lemma 1 with explicit constants.";
        let cleaned_sq = strip_markdown_noise(single_q);
        assert!(cleaned_sq.contains("explicit constants"));

        let two_sq = "Compare `good' points with TODO and `bad' points on the boundary.";
        let cleaned_two_sq = strip_markdown_noise(two_sq);
        assert!(
            cleaned_two_sq.contains("TODO"),
            "paired TeX single quotes must not swallow text between them: {cleaned_two_sq}"
        );

        // Paired LaTeX double quotes (``good'' ... ``bad'') stay intact
        let two_dq = "Both ``good'' and TODO ``bad'' intervals satisfy the inequality.";
        let cleaned_two_dq = strip_markdown_noise(two_dq);
        assert!(
            cleaned_two_dq.contains("TODO"),
            "paired LaTeX double quotes must not swallow text between them: {cleaned_two_dq}"
        );

        // Genuine Markdown inline code (`TODO`) is still stripped cleanly
        let md_code = "The function avoids emitting `TODO` markers in valid output.";
        let cleaned_md = strip_markdown_noise(md_code);
        assert!(
            !cleaned_md.contains("TODO"),
            "genuine Markdown inline code span must still be stripped: {cleaned_md}"
        );
        assert!(cleaned_md.contains("markers in valid output"));
    }

    #[test]
    fn vacuous_markers_fire_specifically_and_covers_all_precheck_codes() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "precheck-cov", "t1", VerificationMode::Hybrid).unwrap();
        let pdf = root.join("p.pdf");
        fs::write(&pdf, b"%PDF-1.4\nbody").unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(crate::library::add_local_pdf(
            root,
            &pdf,
            Some("Paper (2025)"),
            Some("p1"),
            false,
        ))
        .unwrap();
        crate::library::create_excerpt_with_body(
            root,
            "p1",
            "Ex One",
            Some("1"),
            Some(1),
            ExcerptStatus::Draft,
            Some("Verified body."),
        )
        .unwrap();
        crate::library::create_excerpt_with_body(
            root,
            "p1",
            "Ex Two",
            Some("2"),
            Some(2),
            ExcerptStatus::Draft,
            Some("Verified body two."),
        )
        .unwrap();
        crate::library::create_excerpt_with_body(
            root,
            "p1",
            "Ex Three",
            Some("3"),
            Some(3),
            ExcerptStatus::Draft,
            Some("Verified body three."),
        )
        .unwrap();
        crate::library::verify_all_source_excerpts(root, "p1").unwrap();

        // Corrupt receipt on ex-three -> `excerpt_receipt_invalid`; modify ex-two body -> `excerpt_modified_after_verify` + `suspect_source`.
        fs::write(
            root.join(".evidence/_excerpts/p1/ex-three.json"),
            "{bad json",
        )
        .unwrap();
        fs::write(
            root.join("library/excerpts/p1/ex-two.md"),
            "+++\ntitle = \"Ex Two\"\npages = \"2\"\npage = 2\nstatus = \"verified\"\nsuspect = true\n+++\n\nAltered body.\n",
        )
        .unwrap();

        // 1. Short vacuous marker ("Left as an exercise.") hits VACUOUS_PROOF_MARKERS specifically,
        //    plus missing_proof_file, circular_audited_excerpt, statement_heading_qualifier,
        //    excerpt_receipt_invalid, excerpt_modified_after_verify, suspect_source, statement_lock_broken.
        fs::write(
            root.join("threads/t1/cards/c-vac.md"),
            "+++\ntitle = \"Vacuous\"\nproof_file = \"notes/missing.tex\"\naudited_excerpt = \"p1#ex-one\"\nsources = [\"p1#ex-one\", \"p1#ex-two\", \"p1#ex-three\"]\n+++\n\n## Statement (for all $p \\ge 5$)\n\nEvery finite group $G$ satisfies the stated bound.\n\n## Proof\n\nLeft as an exercise.\n",
        )
        .unwrap();
        let ws0 = Workspace::load(root).unwrap();
        crate::workspace_ops::lock_card_statement(&ws0, "t1", "c-vac", false).unwrap();
        fs::write(
            root.join("threads/t1/cards/c-vac.md"),
            "+++\ntitle = \"Vacuous\"\nproof_file = \"notes/missing.tex\"\naudited_excerpt = \"p1#ex-one\"\nsources = [\"p1#ex-one\", \"p1#ex-two\", \"p1#ex-three\"]\n+++\n\n## Statement (for all $p \\ge 5$)\n\nEvery finite group $G$ satisfies a modified bound.\n\n## Proof\n\nLeft as an exercise.\n",
        )
        .unwrap();

        let ws1 = Workspace::load(root).unwrap();
        let eval1 = evaluate_workspace(&ws1);
        let rep = run_referee_prechecks(&ws1, &ws1.threads["t1"], &eval1.threads["t1"], "c-vac");
        assert!(
            rep.blockers.iter().any(|b| {
                b.code == "vacuous_proof" && b.message.contains("Proof reduces to vacuous marker")
            }),
            "expected specific vacuous marker message, got {:?}",
            rep.blockers
        );
        for code in ["statement_lock_broken", "missing_proof_file"] {
            assert!(
                rep.blockers.iter().any(|b| b.code == code),
                "missing blocker `{code}` in {:?}",
                rep.blockers
            );
        }
        for code in [
            "circular_audited_excerpt",
            "statement_heading_qualifier",
            "excerpt_receipt_invalid",
            "excerpt_modified_after_verify",
            "suspect_source",
        ] {
            assert!(
                rep.warnings.iter().any(|w| w.code == code),
                "missing warning `{code}` in {:?}",
                rep.warnings
            );
        }

        // 2. Passing formal Lean check exempts short inline proof (`has_current_formal_pass`),
        //    and modifying a check script since referee emits `check_modified_since_referee`.
        fs::create_dir_all(root.join("threads/t1/formal")).unwrap();
        let lean_rel = "formal/Thm.lean";
        fs::write(
            root.join("threads/t1").join(lean_rel),
            "theorem foo : True := trivial\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/c-formal.md"),
            "+++\ntitle = \"Formal\"\n\n[[checks]]\nid = \"lean-ok\"\nkind = \"formal_proof\"\npath = \"formal/Thm.lean\"\ntarget = \"foo\"\n+++\n\n## Statement\n\nEvery formal statement holds cleanly in Lean 4.\n\n## Proof\n\nSee Lean.\n",
        )
        .unwrap();
        let ws2 = Workspace::load(root).unwrap();
        let eval2 = evaluate_workspace(&ws2);
        let mh = eval2.card("t1", "c-formal").unwrap().merkle_hash.clone();
        let spec = &ws2.card("t1", "c-formal").unwrap().frontmatter.checks[0];
        let fh =
            crate::lean::compute_check_file_hash(&ws2.root, &ws2.threads["t1"].dir, spec).unwrap();
        let mut ev = EvidenceFile::default();
        ev.checks.insert(
            "lean-ok".into(),
            CheckReceipt {
                check_id: "lean-ok".into(),
                kind: CheckKind::FormalProof,
                claim_hash: mh.clone(),
                file_hash: fh.clone(),
                spec_hash: Some(spec.spec_hash()),
                failure_kind: None,
                passed: true,
                exit_code: 0,
                duration_ms: 10,
                ran_at: chrono::Utc::now(),
                stdout_tail: String::new(),
                stderr_tail: String::new(),
                lean_axioms: Some(vec!["propext".into()]),
                lean_signature: Some("foo : True".into()),
                lean_import_hashes: Default::default(),
            },
        );
        let mut ref_hashes = std::collections::BTreeMap::new();
        ref_hashes.insert("lean-ok".into(), "older-check-hash".into());
        ev.referee = Some(RefereeRecord {
            verdict: RefereeVerdict::Pass,
            claim_hash: mh,
            reviewer: "blind".into(),
            driver: None,
            model: None,
            model_family: None,
            effort: None,
            notes: "ok".into(),
            recorded_at: chrono::Utc::now(),
            check_file_hashes: ref_hashes,
            unanchored_quote: false,
            proof_audit: None,
            check_audit: None,
            excerpt_coverage: None,
            eval_runs: Vec::new(),
            provenance: None,
        });
        ws2.save_evidence("t1", "c-formal", &ev).unwrap();
        let ws3 = Workspace::load(root).unwrap();
        let eval3 = evaluate_workspace(&ws3);
        let rep_f =
            run_referee_prechecks(&ws3, &ws3.threads["t1"], &eval3.threads["t1"], "c-formal");
        assert!(
            !rep_f.blockers.iter().any(|b| b.code == "vacuous_proof"),
            "current formal pass must exempt short inline proof: {:?}",
            rep_f.blockers
        );
        assert!(
            rep_f
                .warnings
                .iter()
                .any(|w| w.code == "check_modified_since_referee"),
            "expected check_modified_since_referee warning: {:?}",
            rep_f.warnings
        );
    }
}
