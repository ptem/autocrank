use super::card_doc::rewrite_body_for_kind_change;
use super::init::render_project_flake;
use super::*;
use crate::workspace_ops::*;

#[test]
fn heading_after_notes_returns_to_hashed_proof_section() {
    let body =
        "## Statement\n\nS1\n\n## Notes\n\nScratch remark.\n\n## Appendix\n\nImportant lemma.\n";
    let (st, pr, nt) = split_body_sections(body);
    assert_eq!(st, "S1");
    assert_eq!(nt, "Scratch remark.");
    assert!(pr.contains("Important lemma."));
}

#[test]
fn frontmatter_handles_bom_and_trailing_spaces() {
    let raw = "\u{feff}+++  \ntitle = \"BOM test\"\n+++  \n\n## Statement\n\nHi\n";
    let (fm, body) = split_frontmatter(raw).unwrap();
    assert_eq!(fm.title, "BOM test");
    assert!(body.contains("## Statement"));
}

#[test]
fn slugify_generates_clean_unique_slugs() {
    assert_eq!(
        slugify("Upper bound on spectral gap!"),
        "upper-bound-on-spectral-gap"
    );
    assert_eq!(slugify("  $K_3(D)$ = 24?  "), "k-3-d-24");
    let dir = tempfile::tempdir().unwrap();
    init_workspace(dir.path(), "demo", "main", VerificationMode::Hybrid).unwrap();
    crate::harness::write_harness_files(dir.path(), "demo", false).unwrap();
    assert!(dir.path().join("AGENTS.md").is_file());
    assert!(dir.path().join("CLAUDE.md").is_file());
    let (s1, _) =
        create_card_from_title(dir.path(), "main", "Spectral Gap", CardKind::Claim, None).unwrap();
    let (s2, _) =
        create_card_from_title(dir.path(), "main", "Spectral Gap", CardKind::Claim, None).unwrap();
    assert_eq!(s1, "spectral-gap");
    assert_eq!(s2, "spectral-gap-2");

    // Definition and Example headings parse into statement_section
    let (ds, dp, dn) =
        split_body_sections("## Definition\n\nLet $G$ be a group.\n\n## Notes\n\nUnchecked.\n");
    assert_eq!(ds, "Let $G$ be a group.");
    assert!(dp.is_empty());
    assert_eq!(dn, "Unchecked.");
    let (es, _, _) = split_body_sections("## Example\n\nTake $G = S_3$.\n");
    assert_eq!(es, "Take $G = S_3$.");
}

#[test]
fn one_shot_init_handles_nix_non_nix_theme_tools_and_lean_runner() {
    // 1. Nix project with tools + theme + standalone lean runner + git init
    let d_nix = tempfile::tempdir().unwrap();
    let rep = init_workspace_with_options(
        d_nix.path(),
        &InitOptions {
            name: "shimura-lab".into(),
            thread_slug: "main".into(),
            mode: VerificationMode::Hybrid,
            theme: Some("balmer".into()),
            tools: vec!["python".into(), "lean4".into()],
            with_nix: true,
            init_git: true,
        },
    )
    .unwrap();
    assert!(rep.nix_scaffolded);
    assert!(rep.git_initialized);
    assert!(d_nix.path().join("flake.nix").is_file());
    assert_eq!(
        fs::read_to_string(d_nix.path().join(".envrc")).unwrap(),
        "use flake\n"
    );
    assert!(
        fs::read_to_string(d_nix.path().join(".gitignore"))
            .unwrap()
            .contains(".direnv/")
    );
    let flake = fs::read_to_string(d_nix.path().join("flake.nix")).unwrap();
    assert!(flake.contains("\"python\" \"lean4\""));
    assert!(flake.contains("nixpkgs.follows = \"autocrank/nixpkgs\";"));
    assert!(flake.contains("pkgs = nixpkgs.legacyPackages.${system};"));
    assert!(!flake.contains("nixpkgs.url ="));

    let escaped = render_project_flake("lab ${foo}\n\"bar\"\\baz", &["python".into()]);
    assert!(
        escaped.contains(
            r#"description = "autocrank math research workspace (lab \${foo} \"bar\"\\baz)";"#
        ),
        "unexpected escaped flake description: {escaped}"
    );
    let readme = fs::read_to_string(d_nix.path().join("README.md")).unwrap();
    assert!(readme.contains("# shimura-lab"));
    assert!(readme.contains("install.sh"));
    assert!(readme.contains("autocrank source fetch"));
    assert!(readme.contains("OpenAI Codex"));
    assert!(readme.contains("direnv allow"));
    let ws = Workspace::load(d_nix.path()).unwrap();
    assert_eq!(ws.config.theme.as_deref(), Some("balmer"));
    assert_eq!(ws.config.runners["lean"], vec!["lean".to_string()]);

    // 2. Non-Nix project skips flake.nix and .envrc; respects existing lakefile.toml and README.md
    let d_plain = tempfile::tempdir().unwrap();
    fs::write(d_plain.path().join("lakefile.toml"), "name = \"demo\"\n").unwrap();
    fs::write(d_plain.path().join("README.md"), "# Custom README\n").unwrap();
    let rep2 = init_workspace_with_options(
        d_plain.path(),
        &InitOptions {
            name: "plain-math".into(),
            thread_slug: "main".into(),
            mode: VerificationMode::Formal,
            theme: None,
            tools: vec![],
            with_nix: false,
            init_git: false,
        },
    )
    .unwrap();
    assert!(!rep2.nix_scaffolded);
    assert!(!d_plain.path().join("flake.nix").exists());
    assert!(!d_plain.path().join(".envrc").exists());
    assert_eq!(
        fs::read_to_string(d_plain.path().join("README.md")).unwrap(),
        "# Custom README\n"
    );
    let ws2 = Workspace::load(d_plain.path()).unwrap();
    assert_eq!(ws2.config.theme, None);
    assert_eq!(
        ws2.config.runners["lean"],
        vec!["lake".to_string(), "env".to_string(), "lean".to_string()]
    );

    // 3. Invalid tool or theme fails fast
    let d_bad = tempfile::tempdir().unwrap();
    assert!(
        init_workspace_with_options(
            d_bad.path(),
            &InitOptions {
                name: "bad".into(),
                thread_slug: "main".into(),
                mode: VerificationMode::Hybrid,
                theme: None,
                tools: vec!["pyhton".into()],
                with_nix: true,
                init_git: false,
            },
        )
        .is_err()
    );
}

#[test]
fn evidence_loader_skips_manuscript_receipts_and_rejects_unknown_fields() {
    let dir = tempfile::tempdir().unwrap();
    init_workspace(dir.path(), "ms-ev", "main", VerificationMode::Hybrid).unwrap();
    let ms_json = r#"{
  "rel_path": "notes/paper.tex",
  "file_hash": "abc123",
  "verdict": "FAIL",
  "reviewer": "blind-ref",
  "must_fix": ["Missing hypothesis"],
  "ignorable": [],
  "summary": "Failed",
  "verified_at": "2026-01-01T00:00:00Z"
}"#;
    // EvidenceFile must refuse ManuscriptVerifyReceipt JSON rather than silently defaulting.
    assert!(serde_json::from_str::<EvidenceFile>(ms_json).is_err());

    let ms_path = dir
        .path()
        .join(".evidence/main/manuscript-notes-paper-tex.json");
    fs::create_dir_all(ms_path.parent().unwrap()).unwrap();
    fs::write(&ms_path, ms_json).unwrap();

    let ws = Workspace::load(dir.path()).unwrap();
    assert!(ws.parse_errors.is_empty());
    assert!(ws.threads["main"].parse_errors.is_empty());
    assert!(
        !ws.threads["main"]
            .evidence
            .contains_key("manuscript-notes-paper-tex")
    );

    // Real cards literally slugged `manuscript-*` still load their `.evidence/` receipts and locks.
    create_card(
        dir.path(),
        "main",
        "manuscript-intro",
        "Manuscript Intro Lemma",
        CardKind::Claim,
    )
    .unwrap();
    let ws_lock = Workspace::load(dir.path()).unwrap();
    lock_card_statement(&ws_lock, "main", "manuscript-intro", false).unwrap();
    let ws2 = Workspace::load(dir.path()).unwrap();
    assert!(ws2.parse_errors.is_empty());
    assert!(ws2.threads["main"].parse_errors.is_empty());
    assert!(
        ws2.threads["main"]
            .evidence
            .get("manuscript-intro")
            .and_then(|ev| ev.locked_statement_hash.as_ref())
            .is_some(),
        "card slugged `manuscript-intro` must keep its loaded evidence and statement lock"
    );

    // `_manuscripts` and `_slots` are reserved alongside `_excerpts` for thread creation.
    assert!(
        create_thread(
            dir.path(),
            "_manuscripts",
            "Reserved",
            "",
            VerificationMode::Informal
        )
        .is_err()
    );
    assert!(
        create_thread(
            dir.path(),
            "_slots",
            "Reserved",
            "",
            VerificationMode::Informal
        )
        .is_err()
    );
}

#[test]
fn default_driver_detection_prefers_subscription_clis_over_metered_apis() {
    // Single CLI + API key: keep CLI for both dev and referee instead of silently picking metered API
    let (dev, ref_d) = detect_default_drivers_from(
        &[("claude-code", "anthropic")],
        &[("openai-api", "openai"), ("anthropic-api", "anthropic")],
    );
    assert_eq!(dev, "claude-code");
    assert_eq!(ref_d, "claude-code");

    // Multiple cross-family CLIs: prefer cross-family CLI for referee
    let (dev2, ref_d2) = detect_default_drivers_from(
        &[("claude-code", "anthropic"), ("codex-cli", "openai")],
        &[("gemini-api", "google")],
    );
    assert_eq!(dev2, "claude-code");
    assert_eq!(ref_d2, "codex-cli");

    // Zero CLIs + configured API: fall back to API
    let (dev3, ref_d3) = detect_default_drivers_from(&[], &[("openai-api", "openai")]);
    assert_eq!(dev3, "claude-code");
    assert_eq!(ref_d3, "openai-api");

    // Nothing installed or configured: subscription-friendly default claude-code
    let (dev4, ref_d4) = detect_default_drivers_from(&[], &[]);
    assert_eq!(dev4, "claude-code");
    assert_eq!(ref_d4, "claude-code");
}

#[test]
fn lock_card_statement_records_history_and_skips_noops() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();
    let card = root.join("threads/t1/cards/c1.md");
    fs::write(
        &card,
        "+++\ntitle = \"Lock target\"\n+++\n\n## Statement\n\nVersion one statement.\n\n## Proof\n\nProof text.\n",
    )
    .unwrap();

    let ws1 = Workspace::load(root).unwrap();
    // Unlocking an already-unlocked card is a no-op.
    assert_eq!(lock_card_statement(&ws1, "t1", "c1", true).unwrap(), None);
    assert!(ws1.load_evidence("t1", "c1").statement_history.is_empty());

    // Initial lock records Lock (from: None -> S1).
    let s1 = lock_card_statement(&ws1, "t1", "c1", false)
        .unwrap()
        .unwrap();
    // Repeated lock on unchanged statement is a no-op.
    let ws1b = Workspace::load(root).unwrap();
    assert_eq!(
        lock_card_statement(&ws1b, "t1", "c1", false).unwrap(),
        Some(s1.clone())
    );
    let ev1 = ws1b.load_evidence("t1", "c1");
    assert_eq!(ev1.statement_history.len(), 1);
    assert_eq!(ev1.statement_history[0].action, StatementAction::Lock);
    assert_eq!(ev1.statement_history[0].from_statement_hash, None);
    assert_eq!(ev1.statement_history[0].to_statement_hash, s1);

    // Mutate statement -> relock records Relock (Some(S1) -> S2).
    fs::write(
        &card,
        "+++\ntitle = \"Lock target\"\n+++\n\n## Statement\n\nVersion two statement.\n\n## Proof\n\nProof text.\n",
    )
    .unwrap();
    let ws2 = Workspace::load(root).unwrap();
    let s2 = lock_card_statement(&ws2, "t1", "c1", false)
        .unwrap()
        .unwrap();
    assert_ne!(s1, s2);
    let ev2 = ws2.load_evidence("t1", "c1");
    assert_eq!(ev2.statement_history.len(), 2);
    assert_eq!(ev2.statement_history[1].action, StatementAction::Relock);
    assert_eq!(
        ev2.statement_history[1].from_statement_hash.as_deref(),
        Some(s1.as_str())
    );
    assert_eq!(ev2.statement_history[1].to_statement_hash, s2);

    // Mutate again while locked, then unlock -> Unlock records (Some(S2) -> S3).
    fs::write(
        &card,
        "+++\ntitle = \"Lock target\"\n+++\n\n## Statement\n\nVersion three statement.\n\n## Proof\n\nProof text.\n",
    )
    .unwrap();
    let ws3 = Workspace::load(root).unwrap();
    assert_eq!(lock_card_statement(&ws3, "t1", "c1", true).unwrap(), None);
    let ev3 = ws3.load_evidence("t1", "c1");
    assert_eq!(ev3.statement_history.len(), 3);
    assert_eq!(ev3.statement_history[2].action, StatementAction::Unlock);
    assert_eq!(
        ev3.statement_history[2].from_statement_hash.as_deref(),
        Some(s2.as_str())
    );
    assert_ne!(ev3.statement_history[2].to_statement_hash, s2);
}

#[test]
fn split_body_sections_respects_commonmark_fences_and_word_boundaries() {
    let body = "\
## Statement (Theorem 3.1)

Main statement text.

```markdown
## Proof

Fenced proof inside statement must NOT split sections.
```

   ~~~~text
## Notes

Tilde-fenced notes inside statement must NOT split sections.
   ~~~~

## Statements

Not a real statement heading (word boundary rejects plural).

## Proof (Sketch)

Actual proof body with ````inline backtick fence-like text ```` still in proof.

## Notes

Actual notes section.
";
    let (stmt, proof, notes) = split_body_sections(body);
    assert!(stmt.contains("Main statement text."));
    assert!(stmt.contains("Fenced proof inside statement"));
    assert!(stmt.contains("Tilde-fenced notes inside statement"));
    assert!(stmt.contains("## Statements"));
    assert!(proof.contains("Actual proof body"));
    assert!(!proof.contains("Fenced proof inside statement"));
    assert!(notes.contains("Actual notes section."));
    assert!(!notes.contains("Tilde-fenced notes inside statement"));
}

#[test]
fn set_card_kind_safe_rewrite_lock_and_force_rules() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();
    create_card(root, "t1", "c1", "Starter Claim", CardKind::Claim).unwrap();

    // 1. Claim with untouched starter proof + trailing heading suffix -> Definition strips starter proof and preserves suffix + fenced ## Proof.
    let p = root.join("threads/t1/cards/c1.md");
    fs::write(
        &p,
        "+++\ntitle = \"Starter Claim\"\nkind = \"claim\"\n+++\n\n## Statement (Theorem 1)\n\nLet $x \\in X$.\n\n```md\n## Proof\nkeep inside fence\n```\n\n## Proof\n\nWrite the proof here (or set `proof_file = \"notes/c1.tex\"` in frontmatter for a full LaTeX proof).\n\n## Notes\n\nKeep note.\n",
    )
    .unwrap();
    let out = set_card_kind(root, "t1", "c1", CardKind::Definition, false).unwrap();
    assert_eq!(out.old_kind, CardKind::Claim);
    assert_eq!(out.new_kind, CardKind::Definition);
    assert!(out.changed);
    let raw_def = fs::read_to_string(&p).unwrap();
    assert!(raw_def.contains("kind = \"definition\""));
    assert!(raw_def.contains("## Definition (Theorem 1)"));
    assert!(raw_def.contains("keep inside fence"));
    assert!(raw_def.contains("## Notes\n\nKeep note."));
    assert!(!raw_def.contains("Write the proof here"));

    // 2. Definition -> Claim rewrites heading preserving suffix and inserts ## Proof before ## Notes.
    let out2 = set_card_kind(root, "t1", "c1", CardKind::Claim, false).unwrap();
    assert!(out2.changed);
    let raw_claim = fs::read_to_string(&p).unwrap();
    assert_eq!(
        parse_claim_file(&raw_claim).unwrap().frontmatter.kind,
        CardKind::Claim
    );
    assert!(!raw_claim.contains("kind = \"definition\""));
    assert!(raw_claim.contains("## Statement (Theorem 1)"));
    let proof_pos = raw_claim.rfind("\n## Proof\n").unwrap();
    let notes_pos = raw_claim.rfind("\n## Notes\n").unwrap();
    assert!(
        proof_pos < notes_pos,
        "inserted ## Proof must precede ## Notes:\n{raw_claim}"
    );

    // 3. Substantive inline proof blocks Claim -> Example without force, succeeds with force and preserves proof.
    fs::write(
        &p,
        "+++\ntitle = \"Starter Claim\"\nkind = \"claim\"\n+++\n\n## Statement\n\n$1 + 1 = 2$.\n\n## Proof\n\nImmediate from successor axiom.\n\n## Notes\n\nKeep.\n",
    )
    .unwrap();
    assert!(
        set_card_kind(root, "t1", "c1", CardKind::Example, false).is_err(),
        "substantive proof must require force"
    );
    let out3 = set_card_kind(root, "t1", "c1", CardKind::Example, true).unwrap();
    assert!(out3.changed);
    let raw_ex = fs::read_to_string(&p).unwrap();
    assert!(raw_ex.contains("kind = \"example\""));
    assert!(raw_ex.contains("## Example"));
    assert!(raw_ex.contains("Immediate from successor axiom."));

    // 4. External proof_file also requires force on downgrade.
    fs::write(
        &p,
        "+++\ntitle = \"External Proof Claim\"\nkind = \"claim\"\nproof_file = \"notes/p.tex\"\n+++\n\n## Statement\n\nClaim statement.\n",
    )
    .unwrap();
    assert!(set_card_kind(root, "t1", "c1", CardKind::Definition, false).is_err());
    let out4 = set_card_kind(root, "t1", "c1", CardKind::Definition, true).unwrap();
    assert!(out4.changed);

    // 5. Locked statement fails closed, and corrupt .evidence JSON also fails closed.
    let ws = Workspace::load(root).unwrap();
    lock_card_statement(&ws, "t1", "c1", false).unwrap();
    assert!(set_card_kind(root, "t1", "c1", CardKind::Claim, true).is_err());

    let ev_path = root.join(".evidence/t1/c1.json");
    fs::write(&ev_path, "{corrupt json").unwrap();
    let err = set_card_kind(root, "t1", "c1", CardKind::Claim, true)
        .unwrap_err()
        .to_string();
    assert!(
        err.contains("refusing to bypass evidence checks on corrupt receipt"),
        "corrupt evidence must fail closed, got: {err}"
    );

    // 6. unique_slug_in respects the 64-char slug ceiling even when appending -2.
    let long_base = "a".repeat(64);
    let tmp_dir = tempfile::tempdir().unwrap();
    let s1 = unique_slug_in(tmp_dir.path(), &long_base, ".md");
    assert!(is_valid_slug(&s1));
    fs::write(tmp_dir.path().join(format!("{s1}.md")), "").unwrap();
    let s2 = unique_slug_in(tmp_dir.path(), &long_base, ".md");
    assert!(
        is_valid_slug(&s2),
        "expected valid slug <= 64 chars, got {s2}"
    );
    assert!(s2.ends_with("-2"));
}

#[test]
fn create_card_from_excerpt_context_conventions_cycles_and_lock() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();

    // Add workspace shared conventions + a shadowing thread-local convention.
    add_shared_convention(
        root,
        "g-group",
        "$G$",
        "Finite group",
        None,
        Some("H".to_string()),
    )
    .unwrap();
    add_shared_convention(
        root,
        "k-field",
        "$K$",
        "Algebraically closed field",
        None,
        None,
    )
    .unwrap();
    add_convention(
        root,
        "t1",
        "g-group",
        "$G$",
        "Thread-local override group",
        None,
        None,
    )
    .unwrap();

    // Create a library source + cyclic context excerpts + stub excerpt.
    fs::create_dir_all(root.join("library/excerpts/paper")).unwrap();
    fs::write(
        root.join("library/index.toml"),
        "[sources.paper]\ncitation = \"Paper (2025)\"\nprovenance = \"local_pdf\"\n",
    )
    .unwrap();
    fs::write(
        root.join("library/excerpts/paper/stub.md"),
        "+++\nsource = \"paper\"\ntitle = \"Stub\"\nstatus = \"draft\"\n+++\n\nTranscribe the exact theorem statement and hypotheses here, then verify side-by-side against the PDF page.\n",
    )
    .unwrap();
    // ex_b cites ex_a in context (creating a cycle ex_a -> ex_b -> ex_a) and adds conv k-field + missing conv ghost-conv
    fs::write(
        root.join("library/excerpts/paper/ex-b.md"),
        "+++\nsource = \"paper\"\ntitle = \"Context Lemma B\"\nstatus = \"verified\"\ncontext = [\"paper#ex-a\"]\nconventions = [\"k-field\", \"ghost-conv\"]\n+++\n\nEvery $K$-space has a basis.\n",
    )
    .unwrap();
    fs::write(
        root.join("library/excerpts/paper/ex-a.md"),
        "+++\nsource = \"paper\"\ntitle = \"Main Theorem A\"\nstatus = \"verified\"\nsuspect = true\nsuspect_note = \"Check edge case\"\ncontext = [\"paper#ex-b\", \"paper#ex-a\"]\nconventions = [\"g-group\"]\n+++\n\n## Subheading inside excerpt\n\nFor every $G$, statement A holds.\n\n```md\n## Keep fenced heading\n```\n\n## Notes\n\nExcerpt notes should stay in excerpt.\n",
    )
    .unwrap();
    crate::library::write_excerpt_verify_receipt(
        root,
        "paper",
        "ex-b",
        "Every $K$-space has a basis.\n",
        ExcerptVerifyMethod::HumanVerified,
        None,
    )
    .unwrap();
    crate::library::write_excerpt_verify_receipt(
        root,
        "paper",
        "ex-a",
        "## Subheading inside excerpt\n\nFor every $G$, statement A holds.\n\n```md\n## Keep fenced heading\n```\n",
        ExcerptVerifyMethod::HumanVerified,
        None,
    )
    .unwrap();

    // Unknown thread fails fast.
    assert!(
        create_card_from_excerpt(root, "missing", "paper#ex-a", FromExcerptOptions::default())
            .is_err()
    );
    // Stub excerpt fails cleanly.
    assert!(
        create_card_from_excerpt(root, "t1", "paper#stub", FromExcerptOptions::default()).is_err()
    );

    // Create card from ex-a with --lock.
    let created = create_card_from_excerpt(
        root,
        "t1",
        "paper#ex-a",
        FromExcerptOptions {
            explicit_slug: Some("audit-a"),
            lock: true,
            ..FromExcerptOptions::default()
        },
    )
    .unwrap();
    assert_eq!(created.slug, "audit-a");
    assert_eq!(created.audited_excerpt, "paper#ex-a");
    assert!(created.locked);
    assert_eq!(created.sources, vec!["paper#ex-b".to_string()]);
    assert_eq!(
        created.conventions,
        vec![
            "g-group".to_string(),
            "ghost-conv".to_string(),
            "k-field".to_string()
        ]
    );
    assert!(
        created
            .warnings
            .iter()
            .any(|w| w.contains("g-group") && w.contains("shadowed")),
        "expected shadow warning for g-group, got: {:?}",
        created.warnings
    );
    assert!(
        created.warnings.iter().any(|w| w.contains("ghost-conv")),
        "expected missing convention warning for ghost-conv, got: {:?}",
        created.warnings
    );

    let card_raw = fs::read_to_string(&created.path).unwrap();
    let (_, card_body) = split_frontmatter(&card_raw).unwrap();
    let (card_stmt, card_proof, card_notes) = split_body_sections(&card_body);
    assert!(card_raw.contains("audited_excerpt = \"paper#ex-a\""));
    assert!(card_stmt.contains("### Subheading inside excerpt"));
    assert!(card_stmt.contains("```md\n## Keep fenced heading\n```"));
    assert!(!card_stmt.contains("Excerpt notes should stay in excerpt."));
    assert!(!card_proof.contains("Excerpt notes should stay in excerpt."));
    assert!(card_notes.contains("Excerpt notes should stay in excerpt."));

    // Linking a card's own audited_excerpt in sources is rejected.
    let link_err = update_claim_link(
        root,
        "t1",
        "audit-a",
        CardLinkField::Sources,
        "paper#ex-a",
        true,
    )
    .unwrap_err()
    .to_string();
    assert!(link_err.contains("already audits it via `audited_excerpt`"));

    // Merkle evaluation, blind referee prompt, and audit dossier MUST terminate cleanly on cyclic context
    // and MUST NOT pull ex-a back in (no suspect taint on audit-a, no ex-a in [EX:N]!).
    // Define `ghost-conv` now so only an unwanted `suspect` / `ex-a` taint could remain; defining a
    // previously missing bound convention on a locked card breaks the semantic interface lock until re-locked.
    add_shared_convention(root, "ghost-conv", "$\\Gamma$", "Defined now", None, None).unwrap();
    let ws_before_relock = Workspace::load(root).unwrap();
    let eval_before_relock = crate::merkle::evaluate_workspace(&ws_before_relock);
    assert!(
        eval_before_relock
            .card("t1", "audit-a")
            .unwrap()
            .statement_lock_broken,
        "defining a previously missing bound convention on a locked card must break its interface lock"
    );
    lock_card_statement(&ws_before_relock, "t1", "audit-a", false).unwrap();
    let ws = Workspace::load(root).unwrap();
    let eval = crate::merkle::evaluate_workspace(&ws);
    let st = eval.card("t1", "audit-a").unwrap();
    assert!(st.statement_locked);
    assert!(
        st.taint_entries.is_empty(),
        "audited_excerpt suspect flag must NOT taint audit-a (even under cyclic context), got: {:?}",
        st.taint_entries
    );
    let (prompt, _corpus) =
        crate::referee::compose_referee_packet(&ws, "t1", "audit-a", None).unwrap();
    let sources_block = prompt
        .split("### Cited sources & excerpts")
        .nth(1)
        .expect("expected Cited sources & excerpts block");
    assert!(sources_block.contains("paper#ex-b"));
    assert!(!sources_block.contains("Context Lemma B"));
    assert!(
        !sources_block.contains("paper#ex-a") && !sources_block.contains("Main Theorem A"),
        "cyclic context must not inline audited_excerpt ex-a as a referee source excerpt:\n{sources_block}"
    );
    let report = crate::audit::build_audit_report(
        &ws,
        &eval,
        &crate::drivers::DriversFile::default(),
        Some("t1"),
    )
    .unwrap();
    assert!(
        report.integrity_errors.is_empty(),
        "unexpected integrity errors: {:?}",
        report.integrity_errors
    );
}

#[test]
fn context_shows_transitive_prereqs_and_bound_check_tails() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "ctx-demo", "t1", VerificationMode::Hybrid).unwrap();
    create_thread(root, "t2", "Base", "Q", VerificationMode::Hybrid).unwrap();

    fs::write(
        root.join("threads/t2/cards/root-def.md"),
        "+++\ntitle = \"Root Def\"\nkind = \"definition\"\n+++\n\n## Definition\n\nRoot setup object $X$.\n",
    )
    .unwrap();
    fs::write(
        root.join("threads/t1/cards/mid-lem.md"),
        "+++\ntitle = \"Middle Lemma\"\ndeps = [\"t2/root-def\"]\n+++\n\n## Statement\n\nMiddle property on $X$.\n\n## Proof\n\nDirect.\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("threads/t1/checks")).unwrap();
    fs::write(root.join("threads/t1/checks/fail.py"), "assert False\n").unwrap();
    fs::write(
        root.join("threads/t1/cards/top-thm.md"),
        "+++\ntitle = \"Top Theorem\"\ndeps = [\"mid-lem\"]\n\n[[checks]]\nid = \"lean-check\"\nkind = \"formal_proof\"\npath = \"checks/fail.py\"\n+++\n\n## Statement\n\nFinal consequence on $X$.\n\n## Proof\n\nBy middle lemma.\n",
    )
    .unwrap();

    let ws0 = Workspace::load(root).unwrap();
    let eval0 = crate::merkle::evaluate_workspace(&ws0);
    let st = eval0.card("t1", "top-thm").unwrap();
    let mut ev = EvidenceFile::default();
    // Multi-KB Lean stdout where the real error sits at the TAIL (must not take head!)
    let long_stdout = format!(
        "{}\nFINAL_LEAN_ERROR: unsolved goals at end of proof",
        "info: elaborating step...\n".repeat(60)
    );
    ev.checks.insert(
        "lean-check".into(),
        CheckReceipt {
            check_id: "lean-check".into(),
            kind: CheckKind::FormalProof,
            claim_hash: st.merkle_hash.clone(),
            file_hash: crate::merkle::sha256_file(&root.join("threads/t1/checks/fail.py")).unwrap(),
            passed: false,
            exit_code: 1,
            duration_ms: 42,
            ran_at: chrono::Utc::now(),
            stdout_tail: long_stdout,
            stderr_tail: "stderr: check exited with 1".into(),
            lean_axioms: Some(vec!["propext".into()]),
            lean_signature: Some("theorem top : True".into()),
            lean_import_hashes: BTreeMap::new(),
            spec_hash: None,
            failure_kind: None,
        },
    );
    ws0.save_evidence("t1", "top-thm", &ev).unwrap();

    let ws = Workspace::load(root).unwrap();
    let ctx = render_thread_context(&ws, "t1", Some("top-thm")).unwrap();
    assert!(
        ctx.contains("### Bound Checks"),
        "missing Bound Checks:\n{ctx}"
    );
    assert!(
        ctx.contains("`lean-check` (formal_proof, `checks/fail.py`)")
            && ctx.contains("FAIL (exit 1)"),
        "unexpected Bound Checks output:\n{ctx}"
    );
    assert!(ctx.contains("FINAL_LEAN_ERROR: unsolved goals at end of proof"));
    assert!(ctx.contains("stderr: check exited with 1"));
    assert!(ctx.contains("signature: `theorem top : True`"));
    assert!(ctx.contains("### Prerequisites (transitive)"));
    assert!(ctx.contains("- `mid-lem` [Untested, direct,"));
    assert!(ctx.contains("- `t2/root-def` [Definition, depth 2,"));
}

#[test]
fn context_extracts_open_questions_from_scratch_notes_excerpts_and_separates_dead_ends() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "q-ctx", "t1", VerificationMode::Informal).unwrap();
    let pdf = root.join("paper.pdf");
    fs::write(&pdf, b"%PDF-1.4\nbody").unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(crate::library::add_local_pdf(
        root,
        &pdf,
        Some("Paper (2025)"),
        Some("paper"),
        false,
    ))
    .unwrap();
    fs::create_dir_all(root.join("library/excerpts/paper")).unwrap();
    fs::write(
        root.join("library/excerpts/paper/lem1.md"),
        "+++\ntitle = \"Lemma 1\"\nstatus = \"verified\"\n+++\n\nStatement of Lemma 1.\n\n## Notes\n\nCheck [? does Lemma 1 need $p > 2$] in odd characteristic.\n`[? ignore inline code]` and $[? ignore math]$\n",
    )
    .unwrap();
    fs::write(
        root.join("threads/t1/notes/scratch.md"),
        "# Scratch\n\n- ? Does the energy estimate hold at boundary $k = 0$?\nSome note [? verify constant $C$ in section 3].\n```md\n? Do not extract from fenced code\n[? also ignored]\n```\n",
    )
    .unwrap();
    fs::write(
        root.join("threads/t1/cards/c1.md"),
        "+++\ntitle = \"Active Claim\"\nsources = [\"paper#lem1\"]\n+++\n\n## Statement\n\nMain bound.\n\n## Proof\n\nDirect.\n\n## Notes\n\n[?] Can we drop compactness?\n",
    )
    .unwrap();
    fs::write(
        root.join("threads/t1/cards/dead-try.md"),
        "+++\ntitle = \"Failed Cauchy Attempt\"\nkind = \"dead_end\"\ntargets = [\"c1\"]\nrevisit_when = \"if weight is positive\"\n+++\n\n## Attempt\n\nTried raw Cauchy-Schwarz.\n\n## Obstruction\n\nSign oscillates at $n = 3$.\n",
    )
    .unwrap();

    let ws = Workspace::load(root).unwrap();
    let ctx = render_thread_context(&ws, "t1", None).unwrap();

    // Active cards section excludes dead-end; dead-end appears under Routes & Dead Ends with obstruction + revisit_when.
    let active_sec = ctx
        .split("## Active Cards")
        .nth(1)
        .unwrap()
        .split("\n## ")
        .next()
        .unwrap();
    assert!(active_sec.contains("`c1`"));
    assert!(!active_sec.contains("`dead-try`"));
    assert!(ctx.contains("## Routes & Dead Ends"));
    assert!(ctx.contains("- [DEAD] `dead-try`"));
    assert!(ctx.contains("targets: c1"));
    assert!(ctx.contains("Sign oscillates at $n = 3$."));
    assert!(ctx.contains("revisit: if weight is positive"));

    // Open questions pull from card notes, scratch.md, and cited excerpt notes, skipping code/math/fences.
    assert!(ctx.contains("notes/scratch"));
    assert!(ctx.contains("energy estimate hold at boundary"));
    assert!(ctx.contains("verify constant $C$ in section 3"));
    assert!(ctx.contains("`paper#lem1`"));
    assert!(ctx.contains("does Lemma 1 need $p > 2$"));
    assert!(ctx.contains("Can we drop compactness?"));
    assert!(!ctx.contains("Do not extract from fenced code"));
    assert!(!ctx.contains("ignore inline code"));
    assert!(!ctx.contains("ignore math"));
}

#[test]
fn from_excerpt_guards_duplicates_reports_citers_and_warns_on_gaps() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "fe-guard", "t1", VerificationMode::Informal).unwrap();
    let pdf = root.join("paper.pdf");
    fs::write(&pdf, b"%PDF-1.4\nbody").unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(crate::library::add_local_pdf(
        root,
        &pdf,
        Some("Paper (2025)"),
        Some("paper"),
        false,
    ))
    .unwrap();
    // Thread-local-only convention (not in root conventions.toml)
    fs::write(
        root.join("threads/t1/conventions.toml"),
        "[symbols.local_only]\nsymbol = '$L$'\ndefinition = 'Thread-local operator'\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("library/excerpts/paper")).unwrap();
    fs::write(
        root.join("library/excerpts/paper/target.md"),
        "+++\ntitle = \"Target Lemma\"\nstatus = \"draft\"\nsuspect = true\ncontext = [\"missing-ctx\"]\nconventions = [\"local_only\"]\n+++\n\nFor all $x$, $L(x) \\ge 0$.\n",
    )
    .unwrap();
    // Direct citer `c_direct` and transitive citer `c_trans -> c_direct`
    fs::write(
        root.join("threads/t1/cards/c-direct.md"),
        "+++\ntitle = \"Direct Citer\"\nsources = [\"paper#target\"]\n+++\n\n## Statement\n\nUses target.\n",
    )
    .unwrap();
    fs::write(
        root.join("threads/t1/cards/c-trans.md"),
        "+++\ntitle = \"Transitive Citer\"\ndeps = [\"c-direct\"]\n+++\n\n## Statement\n\nUses direct.\n",
    )
    .unwrap();

    let out = create_card_from_excerpt(
        root,
        "t1",
        "paper#target",
        FromExcerptOptions {
            explicit_slug: Some("audit-target"),
            lock: true,
            ..FromExcerptOptions::default()
        },
    )
    .unwrap();
    assert_eq!(out.direct_citers, vec!["t1/c-direct".to_string()]);
    assert_eq!(out.transitive_citers, vec!["t1/c-trans".to_string()]);
    assert!(
        out.warnings
            .iter()
            .any(|w| w.contains("unverified (`draft`)")),
        "expected unverified warning: {:?}",
        out.warnings
    );
    assert!(
        out.warnings.iter().any(|w| w.contains("flagged `suspect`")),
        "expected suspect warning: {:?}",
        out.warnings
    );
    assert!(
        out.warnings.iter().any(|w| w.contains("missing-ctx")),
        "expected dangling context warning: {:?}",
        out.warnings
    );
    assert!(
        out.warnings
            .iter()
            .any(|w| w.contains("local_only") && w.contains("only defined in")),
        "expected thread-local-only convention warning: {:?}",
        out.warnings
    );

    // Second call without `force` is blocked by duplicate guard.
    let dup_err = create_card_from_excerpt(
        root,
        "t1",
        "paper#target",
        FromExcerptOptions {
            explicit_slug: Some("audit-target-2"),
            ..FromExcerptOptions::default()
        },
    )
    .unwrap_err()
    .to_string();
    assert!(dup_err.contains("already audited by active card"));

    // With `force = true`, second audit card succeeds.
    let forced = create_card_from_excerpt(
        root,
        "t1",
        "paper#target",
        FromExcerptOptions {
            explicit_slug: Some("audit-target-2"),
            force: true,
            ..FromExcerptOptions::default()
        },
    )
    .unwrap();
    assert_eq!(forced.slug, "audit-target-2");
}

#[test]
fn from_excerpt_carries_demoted_notes_and_citers_and_context_indexes_transcript_doubts() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "wf-gaps", "t1", VerificationMode::Informal).unwrap();
    create_thread(root, "t2", "Second Thread", "", VerificationMode::Informal).unwrap();

    // Shared convention with source_notation
    add_shared_convention(
        root,
        "sheaf_f",
        "\\mathcal{F}",
        "Coherent sheaf on X",
        None,
        Some("Serre FAC §2".into()),
    )
    .unwrap();

    // Add two sources with tracked transcripts: one cited in t1, one uncited (Stage 1 triage)
    crate::library::add_reference_source(
        root,
        &crate::library::ManualSourceOpts {
            id: Some("lec01"),
            kind: crate::model::SourceKind::Notes,
            citation: "Course Lecture 01 (2025)",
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
    crate::library::add_reference_source(
        root,
        &crate::library::ManualSourceOpts {
            id: Some("triage02"),
            kind: crate::model::SourceKind::Notes,
            citation: "Unattached Seminar Talk (2025)",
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
    let tr1 = root.join("lec01_raw.md");
    fs::write(
        &tr1,
        "=== PAGE 4 ===\nProof uses [? lec01 p. 4: is glyph \\xi or \\zeta?] on compact base.\n",
    )
    .unwrap();
    crate::library::attach_transcript(root, "lec01", &tr1).unwrap();
    let tr2 = root.join("triage02_raw.md");
    fs::write(
        &tr2,
        "=== SLIDE 2 ===\n- ? Does the bound depend on characteristic $p$?\n",
    )
    .unwrap();
    crate::library::attach_transcript(root, "triage02", &tr2).unwrap();

    // Excerpt with prerequisite context + embedded `##` subheading inside `## Notes`
    fs::create_dir_all(root.join("library/excerpts/lec01")).unwrap();
    fs::write(
        root.join("library/excerpts/lec01/setup.md"),
        "+++\ntitle = \"Standing Setup\"\nlocator = \"Page 1\"\nconventions = [\"sheaf_f\"]\n+++\n\nAssume $X$ is Noetherian.\n",
    )
    .unwrap();
    fs::write(
        root.join("library/excerpts/lec01/vanish.md"),
        "+++\ntitle = \"Vanishing Lemma\"\nlocator = \"Page 4\"\ncontext = [\"setup\"]\n+++\n\nFor affine $X$, $H^1(X, \\mathcal{F}) = 0$.\n\n## Notes\n\nCheck [? lec01 p. 4: verify finiteness assumption].\n\n### Extra Subheading\n\nStill an unhashed note.\n",
    )
    .unwrap();

    // Direct citer in t1
    fs::write(
        root.join("threads/t1/cards/c-uses.md"),
        "+++\ntitle = \"Direct Citer\"\nsources = [\"lec01#vanish\"]\n+++\n\n## Statement\n\nUses vanishing.\n\n## Proof\n\nApply vanishing.\n",
    )
    .unwrap();

    // 1. `create_card_from_excerpt` carries demoted excerpt notes + direct citers strictly inside unhashed `## Notes`
    let out = create_card_from_excerpt(
        root,
        "t1",
        "lec01#vanish",
        FromExcerptOptions {
            explicit_slug: Some("audit-vanish"),
            ..FromExcerptOptions::default()
        },
    )
    .unwrap();
    let card_raw = fs::read_to_string(&out.path).unwrap();
    let (_, body) = crate::workspace::split_frontmatter(&card_raw).unwrap();
    let (stmt_s, proof_s, notes_s) = split_body_sections(&body);
    assert!(
        !stmt_s.contains("Extra Subheading") && !proof_s.contains("Extra Subheading"),
        "demoted excerpt notes must never leak into hashed Statement/Proof:\nstmt={stmt_s}\nproof={proof_s}"
    );
    assert!(
        notes_s.contains("### Notes from excerpt")
            && notes_s.contains("### Extra Subheading")
            && notes_s.contains("verify finiteness assumption")
            && notes_s.contains("### Direct citers to rewire after audit")
            && notes_s.contains("autocrank link t1 c-uses --dep audit-vanish"),
        "expected carried notes and direct citers inside ## Notes:\n{notes_s}"
    );

    // 2. `autocrank context` surfaces transcript doubts:
    //    - t1 sees cited `lec01` + uncited Stage-1 `triage02`
    //    - t2 (which does NOT cite `lec01`) sees uncited `triage02` but NOT t1-only `lec01`
    //    - card context for `c-uses` surfaces `### Open Transcript Doubts` for `lec01`
    let ws = Workspace::load(root).unwrap();
    let ctx_t1 = render_thread_context(&ws, "t1", None).unwrap();
    assert!(ctx_t1.contains("transcript:lec01") && ctx_t1.contains("is glyph"));
    assert!(ctx_t1.contains("transcript:triage02") && ctx_t1.contains("characteristic"));

    let ctx_t2 = render_thread_context(&ws, "t2", None).unwrap();
    assert!(ctx_t2.contains("transcript:triage02"));
    assert!(
        !ctx_t2.contains("transcript:lec01"),
        "t1-cited transcript should not leak into unrelated thread t2:\n{ctx_t2}"
    );

    let ctx_card = render_thread_context(&ws, "t1", Some("c-uses")).unwrap();
    assert!(ctx_card.contains("### Open Transcript Doubts"));
    assert!(ctx_card.contains("transcript:lec01"));

    // 3. `build_excerpt_context_prompt` builds a complete chatbot snippet
    let prompt = build_excerpt_context_prompt(&ws, "lec01", "vanish").unwrap();
    assert!(prompt.contains("# Excerpt: Vanishing Lemma (`lec01#vanish`)"));
    assert!(prompt.contains("Locator: Page 4"));
    assert!(prompt.contains("## Prerequisite Context Excerpts"));
    assert!(prompt.contains("Standing Setup"));
    assert!(prompt.contains("## Shared Conventions"));
    assert!(prompt.contains("Serre FAC §2"));
    assert!(prompt.contains("## Notes (unhashed)"));
    assert!(prompt.contains("verify finiteness assumption"));
}

#[test]
fn seed_promotion_fence_hardening_dead_end_and_priority_preserve_merkle_invariants() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "seed-prio", "t1", VerificationMode::Informal).unwrap();

    // 1. Unclosed code fence + 4-space indented heading in seed body must NOT swallow `## Proof` or split sections
    let tricky_seed =
        "Let $x > 0$.\n## Injected Section\n    ## Notes\n```python\nprint('unclosed')\n";
    let (slug_claim, p_claim) = create_card_with_seed(
        root,
        "t1",
        "Seeded Claim",
        CardKind::Claim,
        None,
        Some(tricky_seed),
        Some("scratch.md"),
    )
    .unwrap();
    let raw_claim = fs::read_to_string(&p_claim).unwrap();
    let parsed = parse_claim_file(&raw_claim).unwrap();
    let (_, _, notes_claim) = split_body_sections(&parsed.body);
    assert!(
        parsed.statement_section.contains("### Injected Section"),
        "H2 inside seed must be demoted:\n{}",
        parsed.statement_section
    );
    assert!(
        parsed.statement_section.trim_end().ends_with("```"),
        "unclosed code fence must be closed at end of seeded statement:\n{}",
        parsed.statement_section
    );
    assert!(
        parsed.proof_section.contains("Write the proof here"),
        "## Proof section must stay intact after unclosed fence:\n{}",
        parsed.proof_section
    );
    assert!(
        notes_claim.contains("Promoted from `notes/scratch.md`."),
        "provenance note must land in unhashed ## Notes:\n{notes_claim}",
    );

    // 2. Dead-end seed promotion + invalid source_note / oversized seed rejection
    let (slug_dead, p_dead) = create_card_with_seed(
        root,
        "t1",
        "Broken Route",
        CardKind::DeadEnd,
        None,
        Some("Attempted direct Cauchy-Schwarz.\n## Notes\nfake note"),
        Some("scratch.md"),
    )
    .unwrap();
    let raw_dead = fs::read_to_string(&p_dead).unwrap();
    let doc_dead = parse_claim_file(&raw_dead).unwrap();
    let (_, _, notes_dead) = split_body_sections(&doc_dead.body);
    assert_eq!(doc_dead.frontmatter.kind, CardKind::DeadEnd);
    assert!(doc_dead.statement_section.contains("### Notes"));
    assert!(notes_dead.contains("Promoted from `notes/scratch.md`."));
    assert_eq!(slug_dead, "broken-route");

    let err_note = create_card_with_seed(
        root,
        "t1",
        "Bad Note Name",
        CardKind::Claim,
        None,
        Some("Body"),
        Some("../escape.md"),
    )
    .unwrap_err();
    assert!(err_note.to_string().contains("invalid source note"));

    let huge = "a".repeat(70 * 1024);
    let err_big = create_card_with_seed(
        root,
        "t1",
        "Too Big",
        CardKind::Claim,
        None,
        Some(&huge),
        None,
    )
    .unwrap_err();
    assert!(err_big.to_string().contains("64 KB"));

    // 3. `set_claim_priority` is strictly unhashed and omits `priority` when set back to Normal
    let ws0 = Workspace::load(root).unwrap();
    let ev0 = crate::merkle::evaluate_workspace(&ws0);
    let h0 = ev0.card("t1", &slug_claim).unwrap().merkle_hash.clone();
    let s0 = ev0.card("t1", &slug_claim).unwrap().statement_hash.clone();

    set_claim_priority(root, "t1", &slug_claim, CardPriority::High).unwrap();
    let raw_hi = fs::read_to_string(&p_claim).unwrap();
    assert!(raw_hi.contains("priority = \"high\""));
    let ws1 = Workspace::load(root).unwrap();
    let ev1 = crate::merkle::evaluate_workspace(&ws1);
    assert_eq!(ev1.card("t1", &slug_claim).unwrap().merkle_hash, h0);
    assert_eq!(ev1.card("t1", &slug_claim).unwrap().statement_hash, s0);

    set_claim_priority(root, "t1", &slug_claim, CardPriority::Normal).unwrap();
    let raw_norm = fs::read_to_string(&p_claim).unwrap();
    assert!(
        !raw_norm.contains("priority ="),
        "default normal priority should be omitted from frontmatter:\n{raw_norm}"
    );

    // 4. PDF-copied NBSP (\u{00a0}) in titles produces valid TOML for both create_card and create_card_with_seed
    let nbsp_title = "Theorem\u{00a0}18.7";
    let (nbsp_slug, nbsp_path) = create_card_with_seed(
        root,
        "t1",
        nbsp_title,
        CardKind::Claim,
        None,
        Some("Statement."),
        Some("scratch.md"),
    )
    .unwrap();
    let nbsp_doc = parse_claim_file(&fs::read_to_string(&nbsp_path).unwrap()).unwrap();
    assert_eq!(nbsp_doc.frontmatter.title, nbsp_title);
    let (_, nbsp_plain_path) =
        create_card_from_title(root, "t1", "Lemma\u{00a0}2.1", CardKind::Definition, None).unwrap();
    let nbsp_plain_doc = parse_claim_file(&fs::read_to_string(&nbsp_plain_path).unwrap()).unwrap();
    assert_eq!(nbsp_plain_doc.frontmatter.title, "Lemma\u{00a0}2.1");

    // 5. Converting a High-priority Claim to Definition clears priority, and non-Claim rejects High priority
    set_claim_priority(root, "t1", &nbsp_slug, CardPriority::High).unwrap();
    set_card_kind(root, "t1", &nbsp_slug, CardKind::Definition, true).unwrap();
    let conv_doc = parse_claim_file(&fs::read_to_string(&nbsp_path).unwrap()).unwrap();
    assert_eq!(conv_doc.frontmatter.kind, CardKind::Definition);
    assert_eq!(conv_doc.frontmatter.priority, CardPriority::Normal);
    assert!(set_claim_priority(root, "t1", &nbsp_slug, CardPriority::High).is_err());
}

#[test]
fn from_excerpt_rewire_and_uncited_excerpt_doubts_preserve_invariants() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "rewire-doubts", "t1", VerificationMode::Informal).unwrap();
    create_thread(
        root,
        "t2",
        "Thread Two",
        "Second",
        VerificationMode::Informal,
    )
    .unwrap();

    crate::library::add_reference_source(
        root,
        &crate::library::ManualSourceOpts {
            id: Some("serre"),
            kind: SourceKind::Book,
            citation: "Serre, Local Fields (1979)",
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
        "Setup Def",
        crate::library::CreateExcerptOpts {
            locator: Some("p. 10"),
            initial_status: ExcerptStatus::Verified,
            body: Some("Let $K$ be a complete field.\n\n## Notes\n\n[? context doubt: check imperfect residue field]"),
            ..Default::default()
        },
    )
    .unwrap();
    crate::library::create_excerpt_with_meta(
        root,
        "serre",
        "Main Lemma",
        crate::library::CreateExcerptOpts {
            locator: Some("p. 20"),
            initial_status: ExcerptStatus::Verified,
            body: Some(
                "Then $G_i$ is normal.\n\n## Notes\n\n[? audited doubt: verify indexing shift]",
            ),
            context: &["setup-def".to_string()],
            ..Default::default()
        },
    )
    .unwrap();
    crate::library::create_excerpt_with_meta(
        root,
        "serre",
        "Uncited Prop",
        crate::library::CreateExcerptOpts {
            locator: Some("p. 30"),
            body: Some(
                "Freshly ingested prop.\n\n## Notes\n\n[? uncited excerpt doubt: check p=2]",
            ),
            ..Default::default()
        },
    )
    .unwrap();

    // Direct citers across t1 (whitespace-padded ref + locked statement), t2 (cross-thread), and an active DeadEnd
    fs::write(
        root.join("threads/t1/cards/c1.md"),
        "+++\ntitle = \"C1\"\nsources = [\"serre # main-lemma\", \"serre\"]\n+++\n\n## Statement\n\nUses main lemma.\n\n## Proof\n\nBy serre#main-lemma.\n",
    )
    .unwrap();
    fs::write(
        root.join("threads/t2/cards/c2.md"),
        "+++\ntitle = \"C2\"\nsources = [\"serre#main-lemma\"]\n+++\n\n## Statement\n\nCross-thread citer.\n\n## Proof\n\nBy serre#main-lemma.\n",
    )
    .unwrap();
    fs::write(
        root.join("threads/t1/cards/dead-citer.md"),
        "+++\ntitle = \"Dead Citer\"\nkind = \"dead_end\"\nsources = [\"serre#main-lemma\", \"serre#uncited-prop\"]\n+++\n\n## Approach\n\nTried.\n\n## Obstruction\n\nFailed.\n",
    )
    .unwrap();

    // Lock c1's statement before rewiring
    let ws_pre = Workspace::load(root).unwrap();
    lock_card_statement(&ws_pre, "t1", "c1", false).unwrap();

    // Rewire serre#main-lemma into an audit claim in t1
    let out = create_card_from_excerpt(
        root,
        "t1",
        "serre#main-lemma",
        FromExcerptOptions {
            explicit_slug: Some("audit-main"),
            rewire: true,
            ..FromExcerptOptions::default()
        },
    )
    .unwrap();
    assert_eq!(out.rewired_citers, vec!["t1/c1", "t2/c2"]);

    let c1_doc =
        parse_claim_file(&fs::read_to_string(root.join("threads/t1/cards/c1.md")).unwrap())
            .unwrap();
    assert_eq!(c1_doc.frontmatter.deps, vec!["audit-main"]);
    assert_eq!(
        c1_doc.frontmatter.sources,
        vec!["serre"],
        "whitespace-padded excerpt ref removed while bare source stays"
    );
    let c2_doc =
        parse_claim_file(&fs::read_to_string(root.join("threads/t2/cards/c2.md")).unwrap())
            .unwrap();
    assert_eq!(c2_doc.frontmatter.deps, vec!["t1/audit-main"]);
    assert!(c2_doc.frontmatter.sources.is_empty());

    // DeadEnd was NOT rewired
    let dead_doc =
        parse_claim_file(&fs::read_to_string(root.join("threads/t1/cards/dead-citer.md")).unwrap())
            .unwrap();
    assert!(dead_doc.frontmatter.deps.is_empty());
    assert!(
        dead_doc
            .frontmatter
            .sources
            .contains(&"serre#main-lemma".to_string())
    );

    // Statement lock on c1 stayed intact
    let ws_post = Workspace::load(root).unwrap();
    let eval_post = crate::merkle::evaluate_workspace(&ws_post);
    assert!(!eval_post.threads["t1"].states["c1"].statement_lock_broken);

    // Context doubts:
    // - Uncited `serre#uncited-prop` (only cited by a DeadEnd) surfaces in BOTH t1 and t2!
    // - Rewired `serre#main-lemma` (now `audited_excerpt` on t1/audit-main) + transitive context `serre#setup-def`
    //   surface in t1 and do NOT leak into unrelated t2!
    let ctx_t1 = render_thread_context(&ws_post, "t1", None).unwrap();
    let ctx_t2 = render_thread_context(&ws_post, "t2", None).unwrap();
    assert!(
        ctx_t1.contains("[? uncited excerpt doubt: check p=2]"),
        "t1:\n{ctx_t1}"
    );
    assert!(
        ctx_t2.contains("[? uncited excerpt doubt: check p=2]"),
        "t2:\n{ctx_t2}"
    );
    assert!(
        ctx_t1.contains("[? audited doubt: verify indexing shift]"),
        "t1:\n{ctx_t1}"
    );
    assert!(
        ctx_t1.contains("[? context doubt: check imperfect residue field]"),
        "t1:\n{ctx_t1}"
    );
    assert!(
        !ctx_t2.contains("[? audited doubt: verify indexing shift]"),
        "audited_excerpt in t1 must not leak as uncited into t2:\n{ctx_t2}"
    );
    assert!(
        !ctx_t2.contains("[? context doubt: check imperfect residue field]"),
        "context of t1-audited excerpt must not leak as uncited into t2:\n{ctx_t2}"
    );

    // Thread-local scratch doubts appear before uncited workspace excerpts (never starved past MAX_QUESTIONS)
    fs::write(
        root.join("threads/t1/notes/scratch.md"),
        "# Scratch\n\n[? local scratch question must be first]\n",
    )
    .unwrap();
    let ws_prio = Workspace::load(root).unwrap();
    let ctx_prio = render_thread_context(&ws_prio, "t1", None).unwrap();
    let pos_local = ctx_prio
        .find("[? local scratch question must be first]")
        .unwrap();
    let pos_uncited = ctx_prio
        .find("[? uncited excerpt doubt: check p=2]")
        .unwrap();
    assert!(
        pos_local < pos_uncited,
        "thread-local scratch doubts must precede uncited workspace excerpts"
    );
}

#[test]
fn safe_join_blocks_dangling_and_escaping_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    let outside = tempfile::tempdir().unwrap();
    let ws = dir.path().join("ws");
    fs::create_dir_all(ws.join("sub")).unwrap();
    fs::write(ws.join("sub/ok.txt"), "hello").unwrap();

    // Legitimate existing and non-existing paths inside ws succeed.
    assert!(safe_join(&ws, "sub/ok.txt").is_ok());
    assert!(safe_join(&ws, "sub/new_dir/new_file.txt").is_ok());
    assert!(safe_join(&ws, "../escape.txt").is_err());
    assert!(safe_join(&ws, "/etc/passwd").is_err());

    #[cfg(unix)]
    {
        use std::os::unix::fs::symlink;
        // 1. Dangling leaf symlink pointing outside ws MUST fail closed.
        let outside_new = outside.path().join("pwned.txt");
        symlink(&outside_new, ws.join("sub/dangling_leaf.txt")).unwrap();
        assert!(
            safe_join(&ws, "sub/dangling_leaf.txt").is_err(),
            "dangling leaf symlink must be rejected"
        );

        // 2. Dangling intermediate directory symlink pointing outside ws MUST fail closed.
        let outside_dir = outside.path().join("nonexistent_dir");
        symlink(&outside_dir, ws.join("dangling_dir")).unwrap();
        assert!(
            safe_join(&ws, "dangling_dir/child.txt").is_err(),
            "dangling intermediate symlink must be rejected"
        );

        // 3. Live symlink escaping ws MUST fail closed (both leaf and intermediate).
        let outside_live = outside.path().join("live_dir");
        fs::create_dir_all(&outside_live).unwrap();
        symlink(&outside_live, ws.join("live_escape")).unwrap();
        assert!(safe_join(&ws, "live_escape/new.txt").is_err());

        // 4. Valid in-workspace symlink stays allowed.
        symlink(ws.join("sub"), ws.join("in_ws_link")).unwrap();
        let resolved = safe_join(&ws, "in_ws_link/ok.txt").unwrap();
        assert!(resolved.ends_with("sub/ok.txt"));
    }
}

#[test]
fn split_body_sections_for_kind_keeps_proof_subheadings_and_warns_on_math_qualifiers() {
    let body = "\
## Statement (Theorem 3.1)

Every compact subset of a Hausdorff space is closed.

## Proof

Let $K \\subseteq X$ be compact.

## Example

Take $K = [0, 1] \\subseteq \\mathbb{R}$.

## Definition

A cover is finite when it has finitely many sets.

## Notes

Scratch remark.
";
    let (stmt, proof, notes) = split_body_sections_for_kind(body, CardKind::Claim);
    assert_eq!(stmt, "Every compact subset of a Hausdorff space is closed.");
    assert!(proof.contains("## Example"));
    assert!(proof.contains("Take $K = [0, 1]"));
    assert!(proof.contains("## Definition"));
    assert!(proof.contains("A cover is finite"));
    assert_eq!(notes, "Scratch remark.");

    // Benign label produces no qualifier warning.
    assert!(statement_heading_qualifier_warning(body).is_none());

    // Math/quantifier qualifiers on the primary heading emit a targeted warning.
    let qual_math = "## Statement (for $p \\ge 5$)\n\nMain body.\n";
    let (ln, msg) = statement_heading_qualifier_warning(qual_math).unwrap();
    assert_eq!(ln, 1);
    assert!(msg.contains("NOT hashed"));

    let qual_words = "## Statement (assuming GRH and for all odd primes)\n\nMain body.\n";
    assert!(statement_heading_qualifier_warning(qual_words).is_some());

    let qual_plain_label = "## Statement (Main Result, Part II)\n\nMain body.\n";
    assert!(statement_heading_qualifier_warning(qual_plain_label).is_none());
}

#[test]
fn core_workspace_primitives_kind_indent_open_questions_and_dirty_prereqs() {
    // 1. rewrite_body_for_kind_change respects <= 3 space CommonMark bound on `## `.
    let dead_body = "\
## Approach

Try direct bound.

## Obstruction

Concrete failure:

    ## Not a heading (4 spaces)

Still part of obstruction.

## Notes

    ## Not a heading in notes

End of notes.
";
    let rewritten =
        rewrite_body_for_kind_change(dead_body, CardKind::DeadEnd, CardKind::Claim, false);
    assert!(rewritten.contains("## Statement"));
    assert!(rewritten.contains("### Prior obstruction"));
    assert!(rewritten.contains("Still part of obstruction."));
    assert!(rewritten.contains("    ## Not a heading in notes\n\nEnd of notes."));

    // 2. extract_open_questions_from_markdown handles $$, `` ``, nested [0, 1], `\∈`, and 4-space fences.
    let md = "\
Skip $$[? display math]$$ and ``[? double backticks]`` and $x + [? inline math]$.
Keep [? whether $x \\in [0, 1]$ holds] after \\∈ unicode escape.
Keep [? nested [a, b] interval] too.
    ```
    [? inside 4-space indented line, not a CommonMark fence]
    ```
   ```
   [? inside 3-space real CommonMark fence]
   ```
";
    let qs = extract_open_questions_from_markdown(md);
    assert_eq!(
        qs,
        vec![
            "[? whether $x \\in [0, 1]$ holds]",
            "[? nested [a, b] interval]",
            "[? inside 4-space indented line, not a CommonMark fence]",
        ]
    );

    // 3. find_root, Workspace::load parse_errors, resolve_claim_ref, update_claim_link,
    //    non-ASCII prior check failure context rendering, and dirty-prereq git_head_if_card_prereqs_clean.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "ws-core", "t1", VerificationMode::Hybrid).unwrap();
    create_thread(root, "t2", "T2", "Q2", VerificationMode::Hybrid).unwrap();
    create_card(root, "t1", "c1", "Alpha Lemma", CardKind::Claim).unwrap();
    create_card(root, "t1", "c2", "Alpha Corollary", CardKind::Claim).unwrap();
    create_card(root, "t2", "u1", "Upstream Card", CardKind::Claim).unwrap();

    // find_root succeeds from nested subdir and fails outside any workspace.
    let nested = root.join("threads/t1/cards");
    assert_eq!(
        Workspace::find_root(&nested).unwrap(),
        root.canonicalize().unwrap()
    );
    let non_ws = tempfile::tempdir().unwrap();
    assert!(Workspace::find_root(non_ws.path()).is_err());

    // update_claim_link: reject self-dep, unsupported field; allow cross-thread add and `*` unlink.
    assert!(update_claim_link(root, "t1", "c1", CardLinkField::Deps, "c1", true).is_err());
    assert!(CardLinkField::parse("unknown_field").is_err());
    update_claim_link(root, "t1", "c1", CardLinkField::Deps, "t2/u1", true).unwrap();
    update_claim_link(root, "t1", "c1", CardLinkField::Deps, "c2", true).unwrap();
    let ws_linked = Workspace::load(root).unwrap();
    assert_eq!(
        ws_linked.card("t1", "c1").unwrap().frontmatter.deps,
        vec!["t2/u1".to_string(), "c2".to_string()]
    );
    update_claim_link(root, "t1", "c1", CardLinkField::Deps, "t2/u1", false).unwrap();
    update_claim_link(root, "t1", "c1", CardLinkField::Deps, "c2", false).unwrap();
    update_claim_link(
        root,
        "t1",
        "c1",
        CardLinkField::LeanFile,
        "formal/Proof.lean",
        true,
    )
    .unwrap();
    update_claim_link(root, "t1", "c1", CardLinkField::LeanFile, "*", false).unwrap();
    let ws_cleared = Workspace::load(root).unwrap();
    assert!(
        ws_cleared
            .card("t1", "c1")
            .unwrap()
            .frontmatter
            .deps
            .is_empty()
    );
    assert!(
        ws_cleared
            .card("t1", "c1")
            .unwrap()
            .frontmatter
            .lean_file
            .is_none()
    );

    // resolve_claim_ref: exact, unique substring, ambiguous substring, and missing.
    let td = &ws_cleared.threads["t1"];
    assert_eq!(resolve_claim_ref(td, "c1").unwrap(), "c1");
    assert_eq!(resolve_claim_ref(td, "Corollary").unwrap(), "c2");
    assert!(resolve_claim_ref(td, "Alpha").is_err());
    assert!(resolve_claim_ref(td, "nonexistent").is_err());

    // Non-ASCII corrupt statement_hash / git_sha in check_failure_history never panics in context.
    let mut ev = EvidenceFile::default();
    ev.check_failure_history.push(CheckFailureEntry {
        check_id: "chk".into(),
        kind: CheckKind::Falsification,
        claim_hash: "old".into(),
        statement_hash: Some("λμνξοπρστ".into()),
        file_hash: "fh".into(),
        exit_code: 1,
        ran_at: Utc::now(),
        stdout_tail: "counterexample x = 0".into(),
        stderr_tail: String::new(),
        lean_axioms: None,
        git_sha: Some("αβγδεζηθ".into()),
    });
    ws_cleared.save_evidence("t1", "c1", &ev).unwrap();
    let ws_ev = Workspace::load(root).unwrap();
    let ctx = render_thread_context(&ws_ev, "t1", Some("c1")).unwrap();
    assert!(ctx.contains("Prior Check Failures (1)"));
    assert!(ctx.contains("prior stmt λμνξοπρ"));
    assert!(ctx.contains(", git αβγδεζη"));

    // Workspace::load surfaces corrupt card parse_errors without aborting.
    fs::write(root.join("threads/t1/cards/bad.md"), "not frontmatter").unwrap();
    let ws_bad = Workspace::load(root).unwrap();
    assert!(
        ws_bad.threads["t1"]
            .parse_errors
            .iter()
            .any(|e| e.contains("bad.md"))
    );
    fs::remove_file(root.join("threads/t1/cards/bad.md")).unwrap();

    // git_head_if_card_prereqs_clean returns Some(head) when clean and None when card is dirty.
    let git = |args: &[&str]| {
        let st = std::process::Command::new("git")
            .current_dir(root)
            .args(args)
            .env("GIT_AUTHOR_NAME", "Test")
            .env("GIT_AUTHOR_EMAIL", "test@example.com")
            .env("GIT_COMMITTER_NAME", "Test")
            .env("GIT_COMMITTER_EMAIL", "test@example.com")
            .status()
            .unwrap();
        assert!(st.success(), "git {args:?} failed");
    };
    git(&["init", "-q"]);
    git(&["add", "-A"]);
    git(&["commit", "-q", "-m", "seed"]);
    let ws_git = Workspace::load(root).unwrap();
    assert!(git_head_if_card_prereqs_clean(&ws_git, "t1", "c1").is_some());
    fs::write(
        root.join("threads/t1/cards/c1.md"),
        format!(
            "{}\nDirty line.\n",
            fs::read_to_string(root.join("threads/t1/cards/c1.md")).unwrap()
        ),
    )
    .unwrap();
    assert!(git_head_if_card_prereqs_clean(&ws_git, "t1", "c1").is_none());
}

#[test]
fn atomic_write_permissions_exclusive_create_and_prereq_dead_end_policy() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // 1. atomic_write_bytes sets 0o644 on new files and preserves custom permissions on overwrite.
    let new_file = root.join("sub/data.txt");
    atomic_write_bytes(&new_file, b"first").unwrap();
    assert_eq!(fs::read_to_string(&new_file).unwrap(), "first");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&new_file).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o644, "new atomic file must be world-readable 0644");
        fs::set_permissions(&new_file, fs::Permissions::from_mode(0o640)).unwrap();
        atomic_write_bytes(&new_file, b"second").unwrap();
        let preserved = fs::metadata(&new_file).unwrap().permissions().mode() & 0o777;
        assert_eq!(preserved, 0o640, "existing permissions must be preserved");
    }

    // 2. write_new_file_exclusive creates once and fails on collision without overwriting.
    let excl = root.join("cards/new.md");
    write_new_file_exclusive(&excl, b"original").unwrap();
    assert!(write_new_file_exclusive(&excl, b"overwrite").is_err());
    assert_eq!(fs::read_to_string(&excl).unwrap(), "original");

    // 3. collect_card_prereq_paths with skip_dead_end_expansion excludes DeadEnd cited sources
    //    and prerequisite deps while retaining the DeadEnd card and its own checks.
    let ws_root = root.join("ws");
    init_workspace(&ws_root, "prereq-ws", "t1", VerificationMode::Hybrid).unwrap();
    create_card(&ws_root, "t1", "live", "Live card", CardKind::Claim).unwrap();
    let (dead_slug, dead_path) = create_dead_end_card(
        &ws_root,
        "t1",
        DeadEndCardSpec {
            title: "Dead branch",
            approach: "Tried shortcut.",
            obstruction: "Fails on n=3.",
            deps: vec!["live".into()],
            targets: vec!["live".into()],
            explicit_slug: Some("dead-branch"),
            ..DeadEndCardSpec::default()
        },
    )
    .unwrap();
    let raw_dead = fs::read_to_string(&dead_path).unwrap();
    let (mut dead_fm, dead_body) = split_frontmatter(&raw_dead).unwrap();
    dead_fm.sources.push("paper#ex1".into());
    atomic_write_bytes(
        &dead_path,
        serialize_toml_frontmatter(&dead_fm, &dead_body)
            .unwrap()
            .as_bytes(),
    )
    .unwrap();

    let ws = Workspace::load(&ws_root).unwrap();
    let prereqs = collect_card_prereq_paths(
        &ws,
        [crate::merkle::CardKey::new("t1", &dead_slug)],
        PrereqPathOptions {
            include_evidence: true,
            include_transcripts: true,
            skip_dead_end_expansion: true,
            only_existing_deps: true,
            ..PrereqPathOptions::default()
        },
    );
    assert!(prereqs.paths.contains("threads/t1/cards/dead-branch.md"));
    assert!(!prereqs.paths.contains("threads/t1/cards/live.md"));
    assert!(!prereqs.paths.contains("library/excerpts/paper/ex1.md"));
}

#[test]
fn dead_end_morphing_route_migration_and_targets_guard() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "dead-ws", "t1", VerificationMode::Hybrid).unwrap();
    create_card(root, "t1", "base-lem", "Base Lemma", CardKind::Claim).unwrap();
    create_card(root, "t1", "main-thm", "Main Theorem", CardKind::Claim).unwrap();

    let main_path = root.join("threads/t1/cards/main-thm.md");
    fs::write(
        &main_path,
        "+++\ntitle = \"Main Theorem\"\n+++\n\n## Statement\n\nFor all $n \\ge 1$, $f(n) > 0$.\n\n## Proof\n\nAttempted induction on $n$ using the naive inequality.\n\n## Notes\n\nOriginal note.\n",
    )
    .unwrap();

    // Refuses without force when proof exists.
    assert!(set_card_kind(root, "t1", "main-thm", CardKind::DeadEnd, false).is_err());
    // Morph CLAIM -> DEAD with force=true archives proof draft under ## Notes and adds ## Obstruction.
    let m1 = set_card_kind(root, "t1", "main-thm", CardKind::DeadEnd, true).unwrap();
    assert!(m1.changed);
    let after_dead = fs::read_to_string(&main_path).unwrap();
    assert!(after_dead.contains("kind = \"dead_end\""));
    assert!(after_dead.contains("## Approach"));
    assert!(after_dead.contains("## Obstruction"));
    assert!(after_dead.contains("### Prior proof draft"));
    assert!(after_dead.contains("Attempted induction on $n$"));
    assert!(after_dead.contains("Original note."));

    // Fill in a concrete obstruction and revive DEAD -> CLAIM.
    let with_obs = after_dead.replace(
        "Record the concrete obstruction or counterexample here.",
        "Counterexample at $n = 2$: $f(2) = -1$.",
    );
    fs::write(&main_path, with_obs).unwrap();
    let m2 = set_card_kind(root, "t1", "main-thm", CardKind::Claim, false).unwrap();
    assert!(m2.changed);
    let after_revive = fs::read_to_string(&main_path).unwrap();
    assert!(after_revive.contains("## Statement"));
    assert!(after_revive.contains("## Proof"));
    assert!(after_revive.contains("### Prior obstruction"));
    assert!(after_revive.contains("Counterexample at $n = 2$"));
    assert!(after_revive.contains("### Prior proof draft"));

    // Adding `targets` on a live Claim card is rejected.
    assert!(
        update_claim_link(
            root,
            "t1",
            "main-thm",
            CardLinkField::Targets,
            "base-lem",
            true,
        )
        .is_err()
    );

    // migrate_routes converts legacy routes.toml -> DEAD cards + scratch.md.
    add_route(
        root,
        "t1",
        Some("old-sieve"),
        RouteEntry {
            title: "Legacy Sieve Dead End".into(),
            status: RouteStatus::DeadEnd,
            summary: "Try Selberg sieve directly.".into(),
            obstacle: "Parity barrier blocks lower bound.".into(),
            revisit_when: "If bilinear estimate improves.".into(),
            claims: vec!["main-thm".into()],
            updated_at: None,
        },
    )
    .unwrap();
    add_route(
        root,
        "t1",
        Some("active-plan"),
        RouteEntry {
            title: "Active Strategy Note".into(),
            status: RouteStatus::Active,
            summary: "Use spectral flattening.".into(),
            obstacle: String::new(),
            revisit_when: String::new(),
            claims: vec![],
            updated_at: None,
        },
    )
    .unwrap();
    let mig = migrate_routes(root).unwrap();
    assert_eq!(mig.routes_files_removed, 1);
    assert_eq!(mig.dead_end_cards_created.len(), 1);
    assert_eq!(mig.scratch_notes_migrated, 1);
    assert!(!root.join("threads/t1/routes.toml").exists());
    let scratch = fs::read_to_string(root.join("threads/t1/notes/scratch.md")).unwrap();
    assert!(scratch.contains("Active Strategy Note"));
}

#[test]
fn update_claim_link_enforces_statement_lock_and_settled_thread() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "lock-link-test", "t1", VerificationMode::default()).unwrap();
    create_card(root, "t1", "def-a", "Def A", CardKind::Definition).unwrap();
    create_card(root, "t1", "claim-a", "Claim A", CardKind::Claim).unwrap();
    let ws = Workspace::load(root).unwrap();
    lock_card_statement(&ws, "t1", "claim-a", false).unwrap();

    // Locked claim cannot mutate conventions or add Definition dependencies.
    assert!(
        update_claim_link(root, "t1", "claim-a", CardLinkField::Conventions, "G", true).is_err()
    );
    assert!(update_claim_link(root, "t1", "claim-a", CardLinkField::Deps, "def-a", true).is_err());

    // Settled thread blocks all link edits.
    lock_card_statement(&ws, "t1", "claim-a", true).unwrap();
    let tc_path = root.join("threads/t1/thread.toml");
    let raw = fs::read_to_string(&tc_path).unwrap();
    let settled = if raw.contains("status =") {
        raw.replace("active", "settled")
    } else {
        format!("{raw}\nstatus = \"settled\"\n")
    };
    fs::write(&tc_path, settled).unwrap();
    assert!(
        update_claim_link(root, "t1", "claim-a", CardLinkField::Conventions, "G", true).is_err()
    );
}

#[test]
fn notes_subheading_warning_and_plus_only_note_frontmatter() {
    let clean = "## Statement\n\nS.\n\n## Proof\n\nP.\n\n## Notes\n\n### Open questions\n\n```md\n## Fenced\n```\n";
    assert!(notes_subheading_warning(clean).is_none());

    let explicit_proof = "## Statement\n\nS.\n\n## Notes\n\nScratch.\n\n## Proof\n\nReal proof.\n";
    assert!(notes_subheading_warning(explicit_proof).is_none());

    let trap = "## Statement\n\nS.\n\n## Proof\n\nP.\n\n## Notes\n\nInitial note.\n\n## Open questions\n\nLeaks into proof.\n";
    let (line_no, msg) = notes_subheading_warning(trap).unwrap();
    assert_eq!(line_no, 13);
    assert!(msg.contains("## Open questions"));
    assert!(msg.contains("###"));

    // Markdown horizontal rules (`---`) must NEVER be eaten by `strip_plus_frontmatter_block`
    // or `lint_note_markdown_file`.
    let hr_note = "---\n\n# Real Heading\n\nBody text $x + 1$.\n\n---\n\nSecond section.\n";
    assert!(
        crate::model::strip_plus_frontmatter_block(hr_note)
            .unwrap()
            .is_none()
    );
    let meta = crate::crystallize::parse_trail_meta("scratch.md", hr_note);
    assert_eq!(meta.title, "Real Heading");

    let plus_note =
        "+++\ntitle = \"Trail Title\"\nstatus = \"active\"\n+++\n\nBody $x$ and $$y + 1\n";
    let (fm, body, offset) = crate::model::strip_plus_frontmatter_block(plus_note)
        .unwrap()
        .unwrap();
    assert!(fm.contains("Trail Title"));
    assert!(body.contains("Body $x$"));
    assert_eq!(offset, 4);
    let warns = crate::markdown::lint_note_markdown_file(plus_note);
    assert_eq!(warns.len(), 1);
    assert_eq!(warns[0].line, 6);
}

#[test]
fn convention_override_revert_and_promote_enforce_settled_and_transitive_locks() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "conv-lock", "t1", VerificationMode::Informal).unwrap();
    create_thread_with_imports(root, "t2", "T2", "Q2", VerificationMode::Informal, vec![]).unwrap();

    // Shared `G` plus thread `t1` override with different definition.
    upsert_convention_entry(
        root,
        None,
        "G",
        ConventionEntryInput {
            symbol: "G",
            definition: "shared group",
            ..Default::default()
        },
    )
    .unwrap();
    upsert_convention_entry(
        root,
        Some("t1"),
        "G",
        ConventionEntryInput {
            symbol: "G",
            definition: "override finite group",
            ..Default::default()
        },
    )
    .unwrap();

    // Build 2-hop transitive chain: `claim-top` (LOCKED) -> `def-mid` -> `def-base` (uses `G`).
    create_card(root, "t1", "def-base", "Base Def", CardKind::Definition).unwrap();
    update_claim_link(
        root,
        "t1",
        "def-base",
        CardLinkField::Conventions,
        "G",
        true,
    )
    .unwrap();
    create_card(root, "t1", "def-mid", "Mid Def", CardKind::Definition).unwrap();
    update_claim_link(root, "t1", "def-mid", CardLinkField::Deps, "def-base", true).unwrap();
    create_card(root, "t1", "claim-top", "Top Claim", CardKind::Claim).unwrap();
    update_claim_link(
        root,
        "t1",
        "claim-top",
        CardLinkField::Deps,
        "def-mid",
        true,
    )
    .unwrap();
    let ws = Workspace::load(root).unwrap();
    lock_card_statement(&ws, "t1", "claim-top", false).unwrap();

    // 1. Reverting a differing thread override must fail while 2-hop locked `claim-top` depends on it.
    let err = remove_convention(root, "t1", "G")
        .expect_err("reverting override must fail when 2-hop locked card depends on it")
        .to_string();
    assert!(
        err.contains("t1/claim-top"),
        "error should name transitive locked card t1/claim-top, got: {err}"
    );

    // 2. Also lock a card in `t2` depending on shared `G`: `promote_convention` from `t1` must fail.
    create_card(root, "t2", "c-t2", "Other Thread Claim", CardKind::Claim).unwrap();
    update_claim_link(root, "t2", "c-t2", CardLinkField::Conventions, "G", true).unwrap();
    let ws2 = Workspace::load(root).unwrap();
    lock_card_statement(&ws2, "t2", "c-t2", false).unwrap();
    let prom_err = crate::refactor::promote_convention(root, "t1", "G")
        .expect_err("promote_convention must refuse overwriting shared conv used by locked t2/c-t2")
        .to_string();
    assert!(
        prom_err.contains("t2/c-t2"),
        "promote error should cite locked t2/c-t2, got: {prom_err}"
    );

    // 3. Unlock `t1/claim-top` while keeping unrelated `t2/c-t2` LOCKED on shared `G`:
    //    reverting `t1`'s override must NOT be blocked by `t2/c-t2`, while settling `t1` still blocks both.
    let ws3 = Workspace::load(root).unwrap();
    lock_card_statement(&ws3, "t1", "claim-top", true).unwrap();
    let tc_path = root.join("threads/t1/thread.toml");
    let tc_raw = fs::read_to_string(&tc_path).unwrap();
    let settled = if tc_raw.contains("status =") {
        tc_raw.replace("active", "settled")
    } else {
        format!("{tc_raw}\nstatus = \"settled\"\n")
    };
    fs::write(&tc_path, settled).unwrap();
    assert!(remove_convention(root, "t1", "G").is_err());
    assert!(crate::refactor::promote_convention(root, "t1", "G").is_err());

    // 4. Reopen `t1` (active) while `t2/c-t2` is STILL locked: reverting `t1`'s override succeeds
    //    because `t2/c-t2` uses shared `G` and does not depend on `t1`.
    fs::write(&tc_path, tc_raw).unwrap();
    let out = remove_convention(root, "t1", "G").unwrap();
    assert!(out.reverted_override);

    // 5. Promoting a thread-local convention `H` that has a macro while `t1/claim-top` is locked
    //    on `H` must SUCCEED when no other thread has locked cards affected by adding shared `H`.
    upsert_convention_entry(
        root,
        Some("t1"),
        "H",
        ConventionEntryInput {
            symbol: "H",
            definition: "local subgroup",
            tex: Some("H_0".into()),
            ..Default::default()
        },
    )
    .unwrap();
    update_claim_link(
        root,
        "t1",
        "claim-top",
        CardLinkField::Conventions,
        "H",
        true,
    )
    .unwrap();
    let ws4 = Workspace::load(root).unwrap();
    lock_card_statement(&ws4, "t1", "claim-top", false).unwrap();
    crate::refactor::promote_convention(root, "t1", "H").expect(
        "promote_convention must succeed when only the promoting thread's own locked card uses H",
    );

    // 6. A manually statement-locked `dead_end` card still hashes its own conventions into its
    //    interface hash, so editing a convention used exclusively by that locked dead_end must be blocked.
    upsert_convention_entry(
        root,
        None,
        "K",
        ConventionEntryInput {
            symbol: "K",
            definition: "dead-end only constant",
            ..Default::default()
        },
    )
    .unwrap();
    create_card(root, "t1", "dead-locked", "Dead Lock", CardKind::DeadEnd).unwrap();
    update_claim_link(
        root,
        "t1",
        "dead-locked",
        CardLinkField::Conventions,
        "K",
        true,
    )
    .unwrap();
    let ws5 = Workspace::load(root).unwrap();
    lock_card_statement(&ws5, "t1", "dead-locked", false).unwrap();
    let dead_err = upsert_convention_entry(
        root,
        None,
        "K",
        ConventionEntryInput {
            symbol: "K",
            definition: "mutated constant",
            ..Default::default()
        },
    )
    .expect_err("editing a convention referenced only by a locked dead_end card must be blocked");
    assert!(
        dead_err.to_string().contains("t1/dead-locked"),
        "lock error must name t1/dead-locked: {dead_err}"
    );

    // 7. A locked Definition citing an excerpt whose transitive `context` excerpt uses root
    //    convention `Q` must block edits to `Q`, matching `compute_interface_hash`.
    upsert_convention_entry(
        root,
        None,
        "Q",
        ConventionEntryInput {
            symbol: "Q",
            definition: "excerpt context field",
            ..Default::default()
        },
    )
    .unwrap();
    fs::create_dir_all(root.join("library/excerpts/ref1")).unwrap();
    fs::write(
        root.join("library/index.toml"),
        "[[sources]]\nid = \"ref1\"\nkind = \"paper\"\ncitation = \"Ref 1\"\nprovenance = \"external_ref\"\n",
    )
    .unwrap();
    fs::write(
        root.join("library/excerpts/ref1/ex-base.md"),
        "+++\ntitle = \"Base\"\nlocator = \"1.1\"\nstatus = \"draft\"\nconventions = [\"Q\"]\n+++\n\nBase body.\n",
    )
    .unwrap();
    fs::write(
        root.join("library/excerpts/ref1/ex-top.md"),
        "+++\ntitle = \"Top\"\nlocator = \"1.2\"\nstatus = \"draft\"\ncontext = [\"ex-base\"]\n+++\n\nTop body.\n",
    )
    .unwrap();
    create_card(root, "t1", "def-ex-ctx", "Def Ex Ctx", CardKind::Definition).unwrap();
    update_claim_link(
        root,
        "t1",
        "def-ex-ctx",
        CardLinkField::Sources,
        "ref1#ex-top",
        true,
    )
    .unwrap();
    let ws6 = Workspace::load(root).unwrap();
    lock_card_statement(&ws6, "t1", "def-ex-ctx", false).unwrap();
    let ctx_err = upsert_convention_entry(
        root,
        None,
        "Q",
        ConventionEntryInput {
            symbol: "Q",
            definition: "mutated excerpt context field",
            ..Default::default()
        },
    )
    .expect_err(
        "editing a convention used by a transitive excerpt context of a locked def must fail",
    );
    assert!(
        ctx_err.to_string().contains("t1/def-ex-ctx"),
        "lock error must name t1/def-ex-ctx: {ctx_err}"
    );
}

#[cfg(unix)]
#[test]
fn workspace_load_and_strict_evidence_reject_symlinks_oversized_and_quarantine_bad_spools() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "sec-1b", "t1", VerificationMode::Hybrid).unwrap();
    create_card(root, "t1", "c1", "Claim One", CardKind::Claim).unwrap();

    // 1. Symlinked evidence file is recorded in parse_errors + invalid_evidence and rejected by read_evidence_strict.
    let outside = tempfile::tempdir().unwrap();
    let outside_ev = outside.path().join("fake.json");
    fs::write(&outside_ev, "{}\n").unwrap();
    fs::create_dir_all(root.join(".evidence/t1")).unwrap();
    symlink(&outside_ev, root.join(".evidence/t1/c1.json")).unwrap();

    let ws_sym = Workspace::load(root).unwrap();
    assert!(
        ws_sym.threads["t1"].invalid_evidence.contains_key("c1"),
        "symlinked evidence file must populate invalid_evidence"
    );
    assert!(
        read_evidence_strict(root, "t1", "c1").is_err(),
        "read_evidence_strict must fail closed on symlinked evidence file"
    );
    fs::remove_file(root.join(".evidence/t1/c1.json")).unwrap();

    // 2. Oversized (> 16 MiB) evidence file fails closed in BOTH Workspace::load and read_evidence_strict.
    let big_file = root.join(".evidence/t1/c1.json");
    let f = fs::File::create(&big_file).unwrap();
    f.set_len(crate::fsutil::MAX_WORKSPACE_TEXT_FILE_BYTES + 1024)
        .unwrap();
    drop(f);
    let ws_big = Workspace::load(root).unwrap();
    assert!(ws_big.threads["t1"].invalid_evidence.contains_key("c1"));
    assert!(
        read_evidence_strict(root, "t1", "c1").is_err(),
        "read_evidence_strict must enforce 16 MiB cap"
    );
    fs::remove_file(&big_file).unwrap();

    // 3. Symlinked card file records parse_error instead of silently disappearing.
    let outside_md = outside.path().join("evil.md");
    fs::write(
        &outside_md,
        "+++\ntitle = \"Evil\"\n+++\n## Statement\nHi\n",
    )
    .unwrap();
    symlink(&outside_md, root.join("threads/t1/cards/evil.md")).unwrap();
    let ws_card_sym = Workspace::load(root).unwrap();
    assert!(
        ws_card_sym.threads["t1"]
            .parse_errors
            .iter()
            .any(|e| e.contains("evil.md") && e.contains("symlink")),
        "symlinked card file must emit parse_error, got: {:?}",
        ws_card_sym.threads["t1"].parse_errors
    );
    fs::remove_file(root.join("threads/t1/cards/evil.md")).unwrap();

    // 4. Quarantined invalid mount in spools.toml preserves valid mounts and can be removed cleanly.
    let good_sha = "a".repeat(64);
    let good_ch = "b".repeat(64);
    fs::write(
        root.join("spools.toml"),
        format!(
            "[spools.good]\npack_name = \"good\"\nkind = \"library\"\nfile_sha256 = \"{good_sha}\"\ncontent_hash = \"{good_ch}\"\n\n[spools.\"../bad\"]\npack_name = \"bad\"\nkind = \"library\"\nfile_sha256 = \"not-hex\"\ncontent_hash = \"{good_ch}\"\n"
        ),
    )
    .unwrap();
    let ws_sp = Workspace::load(root).unwrap();
    assert!(ws_sp.spools.get_mount("good").is_some());
    assert!(ws_sp.spools.invalid_mounts.contains_key("../bad"));
    assert!(ws_sp.spools.config_error.is_some());
    crate::workspace_ops::spool_remove(root, "../bad", true).unwrap();
    let ws_sp_after = Workspace::load(root).unwrap();
    assert!(ws_sp_after.spools.get_mount("good").is_some());
    assert!(ws_sp_after.spools.invalid_mounts.is_empty());
    assert!(ws_sp_after.spools.config_error.is_none());
}
