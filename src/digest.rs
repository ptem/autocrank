use crate::merkle::evaluate_workspace;
use crate::model::*;
use crate::workspace::Workspace;

/// Deterministic Markdown digest derived strictly from current Merkle states and `.evidence/`.
/// Never upgrades unrefereed or tainted claims to verified/theorem status.
pub fn render_digest(ws: &Workspace, thread_filter: Option<&str>) -> String {
    let mut out = String::new();
    out.push_str(&format!("# Research Digest: {}\n\n", ws.config.name));
    if !ws.config.description.is_empty() {
        out.push_str(&format!("{}\n\n", ws.config.description));
    }

    let ws_eval = evaluate_workspace(ws);
    let tg = crate::workspace_ops::compute_thread_graph(ws);
    for slug in &tg.topo_order {
        let Some(td) = ws.threads.get(slug) else {
            continue;
        };
        if let Some(tf) = thread_filter {
            if tf != slug {
                continue;
            }
        } else if td.config.status == ThreadStatus::Parked {
            continue;
        }
        let eval = &ws_eval.threads[slug];
        let status_tag = td.config.status.tag_suffix();
        out.push_str(&format!(
            "## Thread `{}`{status_tag} — {}\n\n",
            slug, td.config.title
        ));
        out.push_str(&format!(
            "- **Question:** {}\n- **Verification mode:** `{}`\n- **Tools:** {}\n\n",
            td.config.question,
            td.config.mode,
            if td.config.tools.is_empty() {
                "none".into()
            } else {
                td.config.tools.join(", ")
            }
        ));

        if !td.routes.routes.is_empty() {
            out.push_str("### Routes & dead ends\n");
            for (rid, r) in &td.routes.routes {
                out.push_str(&format!("- `{rid}` [{}] **{}**", r.status.label(), r.title));
                if !r.summary.trim().is_empty() {
                    out.push_str(&format!(" — {}", r.summary.trim()));
                }
                if !r.obstacle.trim().is_empty() {
                    out.push_str(&format!(" | obstacle: {}", r.obstacle.trim()));
                }
                if !r.revisit_when.trim().is_empty() {
                    out.push_str(&format!(" | revisit when: {}", r.revisit_when.trim()));
                }
                out.push('\n');
            }
            out.push('\n');
        }

        if !eval.diagnostics.is_empty() {
            out.push_str("### Structural warnings\n");
            for d in &eval.diagnostics {
                out.push_str(&format!("- {d}\n"));
            }
            out.push('\n');
        }

        out.push_str("| Card | Kind | Lifecycle | Derived state | Hash | Referee | Flags |\n");
        out.push_str("|---|---|---|---|---|---|---|\n");
        for (cid, doc) in &td.claims {
            let st = &eval.states[cid];
            let ref_col = if doc.frontmatter.kind != CardKind::Claim {
                "n/a".to_string()
            } else {
                match td.evidence.get(cid).and_then(|e| e.referee.as_ref()) {
                    None => "none".to_string(),
                    Some(r) if st.referee_stale => format!("{} (stale)", r.verdict),
                    Some(r) => format!("{} ({})", r.verdict, r.reviewer),
                }
            };
            let taint_col = if st.taints.is_empty() {
                "clean".to_string()
            } else {
                crate::merkle::format_flags_compact(&st.taints, 6)
            };
            let safe_title = doc
                .frontmatter
                .title
                .replace(['\r', '\n'], " ")
                .replace('|', "\\|");
            out.push_str(&format!(
                "| `{cid}` ({safe_title}) | `{}` | {} | **{}** | `{}` | {} | {} |\n",
                doc.frontmatter.kind.label(),
                doc.frontmatter.lifecycle,
                st.label,
                st.short_hash,
                ref_col.replace(['\r', '\n'], " ").replace('|', "\\|"),
                taint_col.replace(['\r', '\n'], " ").replace('|', "\\|")
            ));
        }
        out.push('\n');

        let clean_verified: Vec<_> = td
            .claims
            .iter()
            .filter(|(id, doc)| {
                doc.frontmatter.kind == CardKind::Claim
                    && doc.frontmatter.lifecycle == Lifecycle::Active
                    && eval.states[*id].is_clean_green
                    && !eval.states[*id].check_modified_since_referee
            })
            .map(|(id, _)| id.as_str())
            .collect();
        let needs_attention: Vec<_> = td
            .claims
            .iter()
            .filter(|(id, doc)| {
                let st = &eval.states[*id];
                doc.is_active_work_card()
                    && (st.statement_lock_broken
                        || st.has_failed_check
                        || st.check_modified_since_referee
                        || st.has_blocking_taint()
                        || matches!(
                            st.state,
                            EpistemicState::Untested
                                | EpistemicState::NeedsReferee
                                | EpistemicState::RefereeGap
                                | EpistemicState::RefereeAbstain
                                | EpistemicState::Stale
                                | EpistemicState::Falsified
                                | EpistemicState::Cycle
                        ))
            })
            .map(|(id, _)| id.as_str())
            .collect();

        out.push_str(&format!(
            "- **Clean verified claims:** {}\n",
            if clean_verified.is_empty() {
                "none yet".into()
            } else {
                clean_verified
                    .iter()
                    .map(|s| format!("`{s}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        ));
        out.push_str(&format!(
            "- **Active cards needing attention:** {}\n\n",
            if needs_attention.is_empty() {
                "none".into()
            } else {
                needs_attention
                    .iter()
                    .map(|s| format!("`{s}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            }
        ));
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::{create_card, init_workspace};
    use crate::workspace_ops::lock_card_statement;
    use chrono::Utc;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn digest_separates_card_kinds_and_flags_falsified_and_broken_locks() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "digest-test", "t1", VerificationMode::Informal).unwrap();
        create_card(
            dir.path(),
            "t1",
            "setup-def",
            "Ambient Setup",
            CardKind::Definition,
        )
        .unwrap();
        create_card(dir.path(), "t1", "toy-ex", "Toy Example", CardKind::Example).unwrap();
        create_card(
            dir.path(),
            "t1",
            "good-claim",
            "Good Claim",
            CardKind::Claim,
        )
        .unwrap();
        create_card(dir.path(), "t1", "bad-claim", "Bad Claim", CardKind::Claim).unwrap();

        let ws1 = Workspace::load(dir.path()).unwrap();
        let ev1 = evaluate_workspace(&ws1);
        let good_hash = ev1.card("t1", "good-claim").unwrap().merkle_hash.clone();
        ws1.save_evidence(
            "t1",
            "good-claim",
            &EvidenceFile {
                referee: Some(RefereeRecord {
                    verdict: RefereeVerdict::Pass,
                    claim_hash: good_hash.clone(),
                    reviewer: "blind-ref".into(),
                    driver: None,
                    model: None,
                    model_family: None,
                    effort: None,
                    notes: "ok".into(),
                    recorded_at: Utc::now(),
                    check_file_hashes: Default::default(),
                    unanchored_quote: false,
                    proof_audit: None,
                    check_audit: None,
                    excerpt_coverage: None,
                    eval_runs: Vec::new(),
                    provenance: None,
                }),
                human_signoff: Some(HumanSignoff {
                    claim_hash: good_hash,
                    note: "checked".into(),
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
        ws1.save_evidence(
            "t1",
            "bad-claim",
            &EvidenceFile {
                referee: Some(RefereeRecord {
                    verdict: RefereeVerdict::Fail,
                    claim_hash: ev1.card("t1", "bad-claim").unwrap().merkle_hash.clone(),
                    reviewer: "blind-ref".into(),
                    driver: None,
                    model: None,
                    model_family: None,
                    effort: None,
                    notes: "counterexample".into(),
                    recorded_at: Utc::now(),
                    check_file_hashes: Default::default(),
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
        lock_card_statement(&ws1, "t1", "setup-def", false).unwrap();
        let def_path = dir.path().join("threads/t1/cards/setup-def.md");
        let mutated = fs::read_to_string(&def_path)
            .unwrap()
            .replace("## Definition\n", "## Definition\n\nMutated.\n");
        fs::write(&def_path, mutated).unwrap();

        let ws2 = Workspace::load(dir.path()).unwrap();
        let md = render_digest(&ws2, None);

        assert!(md.contains("| Card | Kind | Lifecycle |"));
        assert!(md.contains("| `setup-def` (Ambient Setup) | `definition` |"));
        assert!(md.contains("| `toy-ex` (Toy Example) | `example` |"));
        assert!(md.contains("- **Clean verified claims:** `good-claim`\n"));
        assert!(md.contains("- **Active cards needing attention:** `bad-claim`, `setup-def`\n"));
    }

    #[test]
    fn digest_covers_thread_filter_tainted_verified_stale_pipes_routes_and_dead_ends() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "digest-full", "t1", VerificationMode::Informal).unwrap();
        crate::workspace::create_thread(
            root,
            "t2",
            "Other Thread",
            "Q2",
            VerificationMode::Informal,
        )
        .unwrap();
        create_card(root, "t1", "tainted-ok", "Bound |x| <= 1", CardKind::Claim).unwrap();
        create_card(root, "t1", "stale-c", "Stale Card", CardKind::Claim).unwrap();
        create_card(root, "t1", "dead-c", "Dead Approach", CardKind::DeadEnd).unwrap();
        create_card(root, "t1", "arch-c", "Archived Card", CardKind::Claim).unwrap();
        create_card(root, "t2", "other-c", "Other Card", CardKind::Claim).unwrap();

        // Add legacy route + caveated source + missing dep (for Structural warnings) + archived card.
        fs::write(
            root.join("threads/t1/routes.toml"),
            "[routes.r1]\ntitle = \"Trace Route\"\nstatus = \"parked\"\nsummary = \"Needs sharper bound\"\nobstacle = \"Log loss\"\nrevisit_when = \"Better sieve\"\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/sources.toml"),
            "[sources.pre1]\ncitation = \"Preprint | One\"\nprovenance = \"unrefereed_preprint\"\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/tainted-ok.md"),
            "+++\ntitle = \"Bound |x| <= 1\"\nkind = \"claim\"\nsources = [\"pre1\"]\n+++\n\n## Statement\n\n$|x| \\le 1$.\n\n## Proof\n\nDirect.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/stale-c.md"),
            "+++\ntitle = \"Stale Card\"\nkind = \"claim\"\ndeps = [\"ghost-dep\"]\n+++\n\n## Statement\n\nStale.\n\n## Proof\n\nStale.\n",
        )
        .unwrap();
        fs::write(
            root.join("threads/t1/cards/arch-c.md"),
            "+++\ntitle = \"Archived Card\"\nkind = \"claim\"\nlifecycle = \"archived\"\n+++\n\n## Statement\n\nOld.\n\n## Proof\n\nOld.\n",
        )
        .unwrap();

        let ws1 = Workspace::load(root).unwrap();
        let ev1 = evaluate_workspace(&ws1);
        let t_hash = ev1.card("t1", "tainted-ok").unwrap().merkle_hash.clone();
        ws1.save_evidence(
            "t1",
            "tainted-ok",
            &EvidenceFile {
                referee: Some(RefereeRecord {
                    verdict: RefereeVerdict::Pass,
                    claim_hash: t_hash.clone(),
                    reviewer: "ref|1".into(),
                    driver: None,
                    model: None,
                    model_family: None,
                    effort: None,
                    notes: "ok".into(),
                    recorded_at: Utc::now(),
                    check_file_hashes: Default::default(),
                    unanchored_quote: false,
                    proof_audit: None,
                    check_audit: None,
                    excerpt_coverage: None,
                    eval_runs: Vec::new(),
                    provenance: None,
                }),
                human_signoff: Some(HumanSignoff {
                    claim_hash: t_hash,
                    note: "ok".into(),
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
        // Record a stale referee receipt on `stale-c` (mismatched claim_hash).
        ws1.save_evidence(
            "t1",
            "stale-c",
            &EvidenceFile {
                referee: Some(RefereeRecord {
                    verdict: RefereeVerdict::Pass,
                    claim_hash: "old-hash".into(),
                    reviewer: "blind-ref".into(),
                    driver: None,
                    model: None,
                    model_family: None,
                    effort: None,
                    notes: "old".into(),
                    recorded_at: Utc::now(),
                    check_file_hashes: Default::default(),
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
        let md = render_digest(&ws2, Some("t1"));

        // Thread filter excludes t2.
        assert!(md.contains("## Thread `t1`"));
        assert!(!md.contains("## Thread `t2`"));
        // Routes & Structural warnings render cleanly.
        assert!(md.contains("### Routes & dead ends"));
        assert!(md.contains("`r1` [parked] **Trace Route**"));
        assert!(md.contains("obstacle: Log loss"));
        assert!(md.contains("revisit when: Better sieve"));
        assert!(md.contains("### Structural warnings"));
        assert!(md.contains("ghost-dep"));
        // Pipe escaping in title & reviewer, plus stale referee format.
        assert!(md.contains("Bound \\|x\\| <= 1"));
        assert!(md.contains("PASS (ref\\|1)"));
        assert!(md.contains("PASS (stale)"));
        // Tainted verified claim stays OUT of Clean verified claims!
        assert!(md.contains("- **Clean verified claims:** none yet\n"));
        // DeadEnd and archived cards stay OUT of Active cards needing attention.
        assert!(md.contains("- **Active cards needing attention:** `stale-c`\n"));
    }
}
