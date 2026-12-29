use super::{
    CardLinkField, Workspace, demote_h2_outside_fences, is_valid_slug, read_evidence_strict,
    serialize_toml_frontmatter, slugify, unique_slug_in, update_claim_link,
    write_new_file_exclusive,
};
use crate::identifiers::parse_card_ref;
use crate::library::parse_source_ref;
use crate::model::*;
use anyhow::{Context, Result, anyhow, bail};
use serde::Serialize;
use std::collections::{BTreeSet, VecDeque};
use std::path::Path;

#[derive(Debug, Clone)]
pub struct ExtractCardOptions {
    pub thread: String,
    pub source_card: String,
    pub title: String,
    pub explicit_slug: Option<String>,
    pub kind: CardKind,
    pub statement: Option<String>,
    pub proof: Option<String>,
    pub copy_conventions: bool,
    pub extra_conventions: Vec<String>,
    pub copy_sources: bool,
    pub extra_sources: Vec<String>,
    pub deps: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ExtractCardOutcome {
    pub thread: String,
    pub source_card: String,
    pub source_kind: String,
    pub new_slug: String,
    pub new_path: String,
    pub kind: String,
    pub copied_conventions: Vec<String>,
    pub copied_sources: Vec<String>,
    pub source_was_locked: bool,
    pub wired_dep_on_source: bool,
    pub follow_up_commands: Vec<String>,
}

fn card_reaches_target(
    ws: &Workspace,
    start_thread: &str,
    start_card: &str,
    target_thread: &str,
    target_card: &str,
) -> bool {
    let mut visited: BTreeSet<(String, String)> = BTreeSet::new();
    let mut queue: VecDeque<(String, String)> = VecDeque::new();
    queue.push_back((start_thread.to_string(), start_card.to_string()));
    while let Some((t, c)) = queue.pop_front() {
        if !visited.insert((t.clone(), c.clone())) {
            continue;
        }
        if t == target_thread && c == target_card {
            return true;
        }
        let Some(doc) = ws.card(&t, &c) else {
            continue;
        };
        if doc.frontmatter.kind == CardKind::DeadEnd {
            continue;
        }
        for dep in &doc.frontmatter.deps {
            let (dt, dc) = parse_card_ref(&t, dep);
            queue.push_back((dt.to_string(), dc.to_string()));
        }
    }
    false
}

fn normalize_dep_refs(
    ws: &Workspace,
    thread: &str,
    source_card: &str,
    new_slug: &str,
    raw_deps: &[String],
) -> Result<Vec<String>> {
    let mut out = Vec::new();
    for raw in raw_deps {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        let (dt, dc) = parse_card_ref(thread, trimmed);
        if !is_valid_slug(dt) || !is_valid_slug(dc) {
            bail!("invalid dependency reference `{trimmed}`");
        }
        if dt == thread && dc == new_slug {
            bail!("extracted card `{thread}/{new_slug}` cannot depend on itself");
        }
        if dt == thread && dc == source_card {
            bail!(
                "extracted card `{thread}/{new_slug}` cannot depend on source card `{thread}/{source_card}` (would create a dependency cycle)"
            );
        }
        if ws.card(dt, dc).is_none() {
            bail!("unknown dependency card `{dt}/{dc}`");
        }
        if card_reaches_target(ws, dt, dc, thread, source_card) {
            bail!(
                "extracted card `{thread}/{new_slug}` cannot depend on `{dt}/{dc}` because `{dt}/{dc}` transitively depends on `{thread}/{source_card}` (would create a dependency cycle)"
            );
        }
        let norm = if dt == thread {
            dc.to_string()
        } else {
            format!("{dt}/{dc}")
        };
        if !out.contains(&norm) {
            out.push(norm);
        }
    }
    Ok(out)
}

/// Extract a helper `claim` or `definition` card from an existing card without rewriting source
/// prose. Enforces strict statement-lock and settled-thread guardrails:
/// - Refuses `ThreadStatus::Settled`, `DeadEnd` sources, corrupt `.evidence/`, locked `Definition`
///   or `Example` sources, and `--kind definition` on a locked `Claim`.
/// - On a locked `Claim` with `--kind claim`, creates the new helper card while leaving the locked
///   source card completely untouched (statement, proof, and `deps` unchanged) and returns exact
///   follow-up CLI commands.
/// - On an unlocked source card, creates the new helper card and appends `<new_slug>` to the
///   source card's frontmatter `deps`.
pub fn extract_card(root: &Path, opts: ExtractCardOptions) -> Result<ExtractCardOutcome> {
    if !matches!(opts.kind, CardKind::Claim | CardKind::Definition) {
        bail!(
            "unsupported extracted card kind `{}` (expected `claim` or `definition`)",
            opts.kind.label()
        );
    }
    if opts.kind == CardKind::Definition && opts.proof.is_some() {
        bail!("cannot supply proof text when extracting a `definition` card");
    }
    let title = opts.title.trim();
    if title.is_empty() {
        bail!("extracted card title cannot be empty");
    }
    if !is_valid_slug(&opts.thread) || !is_valid_slug(&opts.source_card) {
        bail!(
            "invalid thread or card slug (`{}/{}`)",
            opts.thread,
            opts.source_card
        );
    }

    let _locks = crate::fsutil::acquire_domain_locks(
        root,
        &[
            crate::fsutil::LockDomain::Cards,
            crate::fsutil::LockDomain::Evidence,
        ],
    )?;
    let ws = Workspace::load(root)?;
    let td = ws
        .threads
        .get(&opts.thread)
        .ok_or_else(|| anyhow!("unknown thread `{}`", opts.thread))?;
    if td.config.status == ThreadStatus::Settled {
        bail!(
            "thread `{}` is settled; run `autocrank thread reopen {}` before extracting cards",
            opts.thread,
            opts.thread
        );
    }
    let src_doc = td
        .claims
        .get(&opts.source_card)
        .ok_or_else(|| anyhow!("unknown card `{}/{}`", opts.thread, opts.source_card))?;
    if src_doc.frontmatter.kind == CardKind::DeadEnd {
        bail!(
            "cannot extract from dead-end card `{}/{}`; extract only from active `claim`, `definition`, or `example` cards",
            opts.thread,
            opts.source_card
        );
    }

    // Fail closed on corrupt `.evidence/` JSON rather than treating an unreadable lock as unlocked.
    let ev_opt =
        read_evidence_strict(root, &opts.thread, &opts.source_card).with_context(|| {
            format!(
                "refusing to extract from `{}/{}` while its `.evidence/` receipt is unreadable",
                opts.thread, opts.source_card
            )
        })?;
    let source_was_locked = ev_opt
        .as_ref()
        .is_some_and(|e| e.locked_statement_hash.is_some());

    let mut follow_up_commands = Vec::new();
    let wire_dep_on_source = if source_was_locked {
        match src_doc.frontmatter.kind {
            CardKind::Definition | CardKind::Example => {
                bail!(
                    "cannot extract from statement-locked {} card `{}/{}`; ask the repository owner to run `autocrank lock-statement {} {} --unlock` first",
                    src_doc.frontmatter.kind.label(),
                    opts.thread,
                    opts.source_card,
                    opts.thread,
                    opts.source_card
                );
            }
            CardKind::Claim if opts.kind == CardKind::Definition => {
                bail!(
                    "cannot extract a `definition` from statement-locked claim `{}/{}` because altering its definition dependencies changes statement semantics; unlock with `autocrank lock-statement {} {} --unlock` first",
                    opts.thread,
                    opts.source_card,
                    opts.thread,
                    opts.source_card
                );
            }
            CardKind::Claim => false,
            CardKind::DeadEnd => unreachable!("rejected above"),
        }
    } else {
        true
    };

    let cards_dir = td.dir.join("cards");
    std::fs::create_dir_all(&cards_dir)?;
    let new_slug = match opts.explicit_slug.as_deref().map(str::trim) {
        Some(s) if !s.is_empty() => {
            if !is_valid_slug(s) {
                bail!("invalid slug `{s}` (use lowercase letters, digits, hyphens, underscores)");
            }
            if cards_dir.join(format!("{s}.md")).exists() {
                bail!("card `{}/{s}` already exists", opts.thread);
            }
            s.to_string()
        }
        _ => unique_slug_in(&cards_dir, &slugify(title), ".md"),
    };

    let mut conventions: Vec<String> = if opts.copy_conventions {
        src_doc.frontmatter.conventions.clone()
    } else {
        Vec::new()
    };
    for c in &opts.extra_conventions {
        let trimmed = c.trim();
        if trimmed.is_empty() {
            continue;
        }
        if ws.resolve_convention(&opts.thread, trimmed).is_none() {
            bail!(
                "unknown convention `{trimmed}` in thread `{}` or workspace root",
                opts.thread
            );
        }
        if !conventions.iter().any(|x| x == trimmed) {
            conventions.push(trimmed.to_string());
        }
    }

    let mut sources: Vec<String> = if opts.copy_sources {
        src_doc.frontmatter.sources.clone()
    } else {
        Vec::new()
    };
    for s in &opts.extra_sources {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            continue;
        }
        let (src_id, ex_slug) = parse_source_ref(trimmed);
        if ws.resolve_source(&opts.thread, src_id).is_none() {
            bail!("unknown source `{src_id}` in `--source {trimmed}`");
        }
        if let Some(ex) = ex_slug
            && !ws
                .library
                .excerpts
                .get(src_id)
                .is_some_and(|m| m.contains_key(ex))
        {
            bail!("unknown excerpt `{src_id}#{ex}` in `--source {trimmed}`");
        }
        if !sources.iter().any(|x| x == trimmed) {
            sources.push(trimmed.to_string());
        }
    }

    let deps = normalize_dep_refs(&ws, &opts.thread, &opts.source_card, &new_slug, &opts.deps)?;
    let fm = ClaimFrontmatter {
        title: title.to_string(),
        kind: opts.kind,
        lifecycle: Lifecycle::Active,
        priority: CardPriority::Normal,
        superseded_by: None,
        deps,
        targets: Vec::new(),
        revisit_when: None,
        conventions: conventions.clone(),
        sources: sources.clone(),
        audited_excerpt: None,
        proof_file: None,
        pdf_file: None,
        lean_file: None,
        lean_decls: Vec::new(),
        checks: Vec::new(),
    };

    let stmt_body = opts
        .statement
        .as_deref()
        .map(|s| demote_h2_outside_fences(s.replace("\r\n", "\n").trim()))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| match opts.kind {
            CardKind::Definition => "State the precise definition here.".to_string(),
            CardKind::Claim => "State the extracted lemma or claim precisely here.".to_string(),
            _ => String::new(),
        });

    let body = match opts.kind {
        CardKind::Definition => format!(
            "\n## Definition\n\n{stmt_body}\n\n## Notes\n\nExtracted from `{}/{}`.\n",
            opts.thread, opts.source_card
        ),
        CardKind::Claim => {
            let proof_body = opts
                .proof
                .as_deref()
                .map(|s| demote_h2_outside_fences(s.replace("\r\n", "\n").trim()))
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    "Write the proof here (or set `proof_file` in frontmatter for a standalone LaTeX/Lean proof).".to_string()
                });
            format!(
                "\n## Statement\n\n{stmt_body}\n\n## Proof\n\n{proof_body}\n\n## Notes\n\nExtracted from `{}/{}`.\n",
                opts.thread, opts.source_card
            )
        }
        _ => unreachable!("kind restricted above"),
    };

    let new_path = cards_dir.join(format!("{new_slug}.md"));
    let content = serialize_toml_frontmatter(&fm, &body)?;
    write_new_file_exclusive(&new_path, content.as_bytes())?;

    if wire_dep_on_source {
        update_claim_link(
            root,
            &opts.thread,
            &opts.source_card,
            CardLinkField::Deps,
            &new_slug,
            true,
        )?;
    } else {
        follow_up_commands.push(format!(
            "autocrank link {} {} --dep {new_slug}",
            opts.thread, opts.source_card
        ));
        follow_up_commands.push(format!(
            "autocrank lock-statement {} {} --unlock",
            opts.thread, opts.source_card
        ));
    }

    let rel_path = format!("threads/{}/cards/{new_slug}.md", opts.thread);
    Ok(ExtractCardOutcome {
        thread: opts.thread,
        source_card: opts.source_card,
        source_kind: src_doc.frontmatter.kind.label().to_string(),
        new_slug,
        new_path: rel_path,
        kind: opts.kind.label().to_string(),
        copied_conventions: conventions,
        copied_sources: sources,
        source_was_locked,
        wired_dep_on_source: wire_dep_on_source,
        follow_up_commands,
    })
}

pub fn format_extract_summary(out: &ExtractCardOutcome) -> String {
    let mut lines = vec![format!(
        "Extracted {} card `{}/{}` from `{}/{}` ({})",
        out.kind, out.thread, out.new_slug, out.thread, out.source_card, out.new_path
    )];
    if !out.copied_conventions.is_empty() {
        lines.push(format!(
            "  conventions: {}",
            out.copied_conventions.join(", ")
        ));
    }
    if !out.copied_sources.is_empty() {
        lines.push(format!("  sources: {}", out.copied_sources.join(", ")));
    }
    if out.wired_dep_on_source {
        let prose_lbl = match out.source_kind.as_str() {
            "definition" => "source definition prose",
            "example" => "source example prose",
            _ => "source statement/proof prose",
        };
        lines.push(format!(
            "  wired `deps += [\"{}\"]` on `{}/{}` ({prose_lbl} left untouched for manual cleanup)",
            out.new_slug, out.thread, out.source_card
        ));
    } else if out.source_was_locked {
        lines.push(format!(
            "  [LOCKED SOURCE] `{}/{}` is statement-locked and was left completely untouched (statement, proof, and deps unchanged).",
            out.thread, out.source_card
        ));
        if let Some(link_cmd) = out.follow_up_commands.first() {
            lines.push(format!(
                "  To reference the extracted helper while keeping the locked statement unchanged: `{link_cmd}`"
            ));
        }
        if let Some(unlock_cmd) = out.follow_up_commands.get(1) {
            lines.push(format!(
                "  If you also need to edit the parent statement, ask the repository owner to run: `{unlock_cmd}`"
            ));
        }
    }
    lines.join("\n")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::refactor::settle_thread;
    use crate::workspace::{create_card, init_workspace, update_claim_link};
    use crate::workspace_ops::lock_card_statement;
    use tempfile::tempdir;

    fn base_opts(source: &str, title: &str, kind: CardKind) -> ExtractCardOptions {
        ExtractCardOptions {
            thread: "t1".into(),
            source_card: source.into(),
            title: title.into(),
            explicit_slug: None,
            kind,
            statement: Some("Every $x \\in G$ satisfies $x^2 = 1$.".into()),
            proof: (kind == CardKind::Claim).then(|| "Immediate from the hypothesis.".into()),
            copy_conventions: true,
            extra_conventions: Vec::new(),
            copy_sources: false,
            extra_sources: Vec::new(),
            deps: Vec::new(),
        }
    }

    #[test]
    fn unlocked_extract_creates_helper_copies_convs_and_wires_dep() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "ex-test", "t1", VerificationMode::Hybrid).unwrap();
        create_card(root, "t1", "thm-main", "Main Theorem", CardKind::Claim).unwrap();
        update_claim_link(
            root,
            "t1",
            "thm-main",
            CardLinkField::Conventions,
            "G",
            true,
        )
        .unwrap();
        update_claim_link(root, "t1", "thm-main", CardLinkField::Sources, "ref1", true).unwrap();

        let src_before =
            std::fs::read_to_string(root.join("threads/t1/cards/thm-main.md")).unwrap();

        let out = extract_card(
            root,
            base_opts("thm-main", "Involution helper lemma", CardKind::Claim),
        )
        .unwrap();

        assert!(out.wired_dep_on_source);
        assert!(!out.source_was_locked);
        assert_eq!(out.copied_conventions, vec!["G"]);
        assert!(out.copied_sources.is_empty());

        let ws = Workspace::load(root).unwrap();
        let helper = ws.card("t1", &out.new_slug).unwrap();
        assert_eq!(helper.frontmatter.kind, CardKind::Claim);
        assert_eq!(helper.frontmatter.conventions, vec!["G"]);
        assert!(helper.frontmatter.sources.is_empty());
        assert!(helper.body.contains("Extracted from `t1/thm-main`"));

        let parent = ws.card("t1", "thm-main").unwrap();
        assert!(parent.frontmatter.deps.contains(&out.new_slug));
        // Statement and proof sections remain untouched.
        let src_after = std::fs::read_to_string(root.join("threads/t1/cards/thm-main.md")).unwrap();
        assert!(src_after.contains("## Statement"));
        assert_eq!(
            src_before.split("## Statement").nth(1),
            src_after.split("## Statement").nth(1)
        );
    }

    #[test]
    fn locked_claim_extract_claim_leaves_source_untouched_and_refuses_def() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "lock-test", "t1", VerificationMode::Hybrid).unwrap();
        create_card(root, "t1", "thm-locked", "Locked Theorem", CardKind::Claim).unwrap();
        let ws = Workspace::load(root).unwrap();
        lock_card_statement(&ws, "t1", "thm-locked", false).unwrap();

        // Extracting a definition out of a locked claim must fail closed.
        let def_err = extract_card(
            root,
            base_opts("thm-locked", "Extracted def", CardKind::Definition),
        )
        .unwrap_err();
        assert!(def_err.to_string().contains("statement-locked claim"));

        // Extracting a helper claim succeeds while leaving the locked claim byte-for-byte intact.
        let raw_before =
            std::fs::read_to_string(root.join("threads/t1/cards/thm-locked.md")).unwrap();
        let out = extract_card(
            root,
            base_opts("thm-locked", "Helper lemma", CardKind::Claim),
        )
        .unwrap();
        assert!(out.source_was_locked);
        assert!(!out.wired_dep_on_source);
        assert_eq!(out.follow_up_commands.len(), 2);
        let raw_after =
            std::fs::read_to_string(root.join("threads/t1/cards/thm-locked.md")).unwrap();
        assert_eq!(raw_before, raw_after);
    }

    #[test]
    fn refuses_locked_def_locked_example_dead_end_corrupt_evidence_and_settled_thread() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "guard-test", "t1", VerificationMode::Hybrid).unwrap();
        create_card(root, "t1", "def-1", "Def 1", CardKind::Definition).unwrap();
        create_card(root, "t1", "ex-1", "Ex 1", CardKind::Example).unwrap();
        create_card(root, "t1", "dead-1", "Dead 1", CardKind::DeadEnd).unwrap();
        create_card(root, "t1", "corrupt-1", "Corrupt 1", CardKind::Claim).unwrap();
        let ws = Workspace::load(root).unwrap();
        lock_card_statement(&ws, "t1", "def-1", false).unwrap();
        lock_card_statement(&ws, "t1", "ex-1", false).unwrap();

        assert!(
            extract_card(root, base_opts("def-1", "Sub def", CardKind::Definition))
                .unwrap_err()
                .to_string()
                .contains("statement-locked definition")
        );
        assert!(
            extract_card(root, base_opts("ex-1", "Sub claim", CardKind::Claim))
                .unwrap_err()
                .to_string()
                .contains("statement-locked example")
        );
        assert!(
            extract_card(root, base_opts("dead-1", "Sub claim", CardKind::Claim))
                .unwrap_err()
                .to_string()
                .contains("dead-end")
        );

        // Corrupt `.evidence/` must fail closed instead of treating card as unlocked.
        std::fs::create_dir_all(root.join(".evidence/t1")).unwrap();
        std::fs::write(root.join(".evidence/t1/corrupt-1.json"), "{not-valid-json").unwrap();
        assert!(
            extract_card(root, base_opts("corrupt-1", "Sub claim", CardKind::Claim))
                .unwrap_err()
                .to_string()
                .contains("unreadable")
        );

        // Settled thread must refuse extraction outright.
        let dir2 = tempdir().unwrap();
        let root2 = dir2.path();
        init_workspace(root2, "settled-test", "t1", VerificationMode::Hybrid).unwrap();
        create_card(root2, "t1", "def-ok", "Def Ok", CardKind::Definition).unwrap();
        settle_thread(root2, "t1", true).unwrap();
        assert!(
            extract_card(root2, base_opts("def-ok", "Sub def", CardKind::Definition))
                .unwrap_err()
                .to_string()
                .contains("is settled")
        );
    }

    #[test]
    fn validates_definition_proof_missing_deps_and_transitive_cycles() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "extract-valid", "t1", VerificationMode::Hybrid).unwrap();
        create_card(root, "t1", "base", "Base", CardKind::Claim).unwrap();
        create_card(root, "t1", "downstream", "Downstream", CardKind::Claim).unwrap();
        crate::workspace::update_claim_link(
            root,
            "t1",
            "downstream",
            crate::workspace::CardLinkField::Deps,
            "base",
            true,
        )
        .unwrap();

        let mut def_with_proof = base_opts("base", "Bad Def", CardKind::Definition);
        def_with_proof.proof = Some("illegal proof".into());
        assert!(
            extract_card(root, def_with_proof)
                .unwrap_err()
                .to_string()
                .contains("cannot supply proof text")
        );

        let mut missing_dep = base_opts("base", "Missing Dep", CardKind::Claim);
        missing_dep.deps = vec!["no-such-card".into()];
        assert!(
            extract_card(root, missing_dep)
                .unwrap_err()
                .to_string()
                .contains("unknown dependency card")
        );

        let mut cycle_dep = base_opts("base", "Cycle Dep", CardKind::Claim);
        cycle_dep.deps = vec!["downstream".into()];
        assert!(
            extract_card(root, cycle_dep)
                .unwrap_err()
                .to_string()
                .contains("dependency cycle")
        );
    }
}
