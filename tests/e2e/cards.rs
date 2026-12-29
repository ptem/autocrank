use super::common::*;
use sha2::{Digest, Sha256};
use std::fs;
use std::io::Write;
use std::process::Stdio;
use tempfile::tempdir;

#[cfg(unix)]
#[test]
fn e2e_claim_merkle_excerpt_and_referee_demotion_workflow() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    // 1. Initialize workspace + claim + local scanned PDF + excerpt
    let init = ac_raw_cmd(root)
        .args([
            "init", "--name", "e2e", "--thread", "main", "--mode", "hybrid",
        ])
        .arg(root)
        .output()
        .unwrap();
    assert!(
        init.status.success(),
        "init failed: {}",
        String::from_utf8_lossy(&init.stderr)
    );

    let pdf = root.join("scan.pdf");
    fs::write(&pdf, b"%PDF-1.4\nscanned image only\n").unwrap();
    let add_src = run_ac(
        root,
        &[
            "source",
            "add",
            pdf.to_str().unwrap(),
            "--id",
            "book-scan",
            "--citation",
            "Classic Monograph (1975)",
        ],
    );
    assert!(
        add_src.status.success(),
        "source add failed: {}",
        String::from_utf8_lossy(&add_src.stderr)
    );

    let add_ex = run_ac(
        root,
        &[
            "source",
            "add-excerpt",
            "book-scan",
            "Theorem 1",
            "--page",
            "14",
            "--ocr",
        ],
    );
    assert!(
        add_ex.status.success(),
        "add-excerpt failed: {}",
        String::from_utf8_lossy(&add_ex.stderr)
    );
    fs::write(
        root.join("library/excerpts/book-scan/theorem-1.md"),
        "+++\ntitle = \"Theorem 1\"\npages = \"14\"\npage_start = 14\nstatus = \"ocr_unverified\"\n+++\n\nEvery finite connected regular graph satisfies $\\lambda_1 \\ge h(G)^2 / 2$.\n",
    )
    .unwrap();

    // Create a clean bound check + substantive claim referencing the excerpt
    write_exec_script(
        &root.join("threads/main/checks/bound.sh"),
        "#!/bin/sh\necho 'checked p=3,5,7'\nexit 0\n",
    );
    fs::write(
        root.join("threads/main/cards/gap-bound.md"),
        "+++\ntitle = \"Spectral gap bound\"\nsources = [\"book-scan#theorem-1\"]\n[[checks]]\nid = \"bound\"\nkind = \"falsification\"\npath = \"checks/bound.sh\"\nrunner = \"sh\"\n+++\n\n## Statement\n\nFor every finite connected $d$-regular graph $G$, the normalized Laplacian spectral gap satisfies $\\lambda_1(G) \\ge h(G)^2 / 2$.\n\n## Proof\n\nApply Theorem 1 of `book-scan#theorem-1` directly to the normalized adjacency operator of $G$. Since $G$ is connected and $d$-regular, every hypothesis of Theorem 1 holds, yielding $\\lambda_1(G) \\ge h(G)^2 / 2$ via the discrete coarea inequality and Cauchy-Schwarz.\n\n## Notes\n\nInitial draft.\n",
    )
    .unwrap();

    // 2. Unverified excerpt from ScannedPdf emits a single excerpt HumanSignoff taint (no duplicate
    //    `scanned_pdf source:` double-count); verifying the excerpt clears it cleanly.
    let st_tainted = run_ac(root, &["status"]);
    assert!(st_tainted.status.success());
    let st_tainted_out = String::from_utf8_lossy(&st_tainted.stdout);
    assert!(st_tainted_out.contains("ocr_unverified excerpt: book-scan#theorem-1"));
    assert!(
        !st_tainted_out.contains("scanned_pdf source: book-scan"),
        "pinned scanned_pdf excerpt must not double-count source taint, got:\n{st_tainted_out}"
    );

    // Non-TTY CLI invocation (and agent shells) must be rejected by the human-only gates
    // (`source verify-excerpt`, `source suspect --clear`, and `verify`).
    let verify_card_non_tty = run_ac(root, &["verify", "main", "gap-bound", "--note", "ok"]);
    assert!(
        !verify_card_non_tty.status.success(),
        "non-TTY `autocrank verify` must be rejected"
    );
    assert!(
        String::from_utf8_lossy(&verify_card_non_tty.stderr)
            .contains("without an interactive terminal (TTY)"),
        "expected TTY rejection on verify, got: {}",
        String::from_utf8_lossy(&verify_card_non_tty.stderr)
    );

    // Flagging suspect succeeds non-interactively; clearing suspect requires a human interactive TTY!
    assert!(
        run_ac(root, &["source", "suspect", "book-scan", "theorem-1"])
            .status
            .success()
    );
    let clear_sus_non_tty = run_ac(
        root,
        &["source", "suspect", "book-scan", "theorem-1", "--clear"],
    );
    assert!(
        !clear_sus_non_tty.status.success(),
        "non-TTY `source suspect --clear` must be rejected"
    );
    assert!(
        String::from_utf8_lossy(&clear_sus_non_tty.stderr)
            .contains("without an interactive terminal (TTY)"),
        "expected TTY rejection on suspect --clear, got: {}",
        String::from_utf8_lossy(&clear_sus_non_tty.stderr)
    );
    // Clear back via file write for rest of test (simulating human interactive clear)
    let ex_path = root.join("library/excerpts/book-scan/theorem-1.md");
    let ex_sus_raw = fs::read_to_string(&ex_path).unwrap();
    fs::write(&ex_path, ex_sus_raw.replace("suspect = true\n", "")).unwrap();

    let verify_ex_non_tty = run_ac(
        root,
        &["source", "verify-excerpt", "book-scan", "theorem-1"],
    );
    assert!(
        !verify_ex_non_tty.status.success(),
        "non-TTY source verify-excerpt must be rejected"
    );
    assert!(
        String::from_utf8_lossy(&verify_ex_non_tty.stderr)
            .contains("without an interactive terminal (TTY)"),
        "expected TTY rejection message, got: {}",
        String::from_utf8_lossy(&verify_ex_non_tty.stderr)
    );

    let verify_ex_agent = run_ac_with_env(
        root,
        &["source", "verify-excerpt", "book-scan", "theorem-1"],
        &[("CLAUDECODE", "1")],
    );
    assert!(!verify_ex_agent.status.success());
    assert!(
        String::from_utf8_lossy(&verify_ex_agent.stderr).contains("CLAUDECODE"),
        "expected agent env rejection message, got: {}",
        String::from_utf8_lossy(&verify_ex_agent.stderr)
    );

    // Flipping frontmatter to `status = "verified"` without a receipt MUST NOT clear taint,
    // and non-TTY / agent `migrate-hashes` must refuse to backfill unreceipted verified excerpts.
    let ex_raw = fs::read_to_string(&ex_path).unwrap();
    fs::write(
        &ex_path,
        ex_raw.replace("status = \"ocr_unverified\"", "status = \"verified\""),
    )
    .unwrap();
    let st_unreceipted = run_ac(root, &["status"]);
    let st_unreceipted_out = String::from_utf8_lossy(&st_unreceipted.stdout);
    assert!(
        st_unreceipted_out.contains("missing receipt: book-scan#theorem-1"),
        "unreceipted status=verified excerpt must fail closed with missing-receipt taint, got:\n{st_unreceipted_out}"
    );
    let mig_non_tty = run_ac(root, &["migrate-hashes"]);
    assert!(
        !mig_non_tty.status.success(),
        "non-TTY migrate-hashes must refuse to backfill unreceipted verified excerpts"
    );
    assert!(
        String::from_utf8_lossy(&mig_non_tty.stderr)
            .contains("without an interactive terminal (TTY)"),
        "expected TTY rejection on migrate-hashes, got: {}",
        String::from_utf8_lossy(&mig_non_tty.stderr)
    );
    let mig_agent = run_ac_with_env(root, &["migrate-hashes"], &[("CLAUDECODE", "1")]);
    assert!(!mig_agent.status.success());
    assert!(
        String::from_utf8_lossy(&mig_agent.stderr).contains("CLAUDECODE"),
        "expected agent env rejection on migrate-hashes, got: {}",
        String::from_utf8_lossy(&mig_agent.stderr)
    );
    assert!(
        !root
            .join(".evidence/_excerpts/book-scan/theorem-1.json")
            .exists(),
        "rejected migrate-hashes must not write an excerpt receipt"
    );

    // Simulate owner's interactive human verification receipt in `.evidence/_excerpts/`.
    let canonical_body =
        "Every finite connected regular graph satisfies $\\lambda_1 \\ge h(G)^2 / 2$.";
    let body_hash = format!("{:x}", Sha256::digest(canonical_body.as_bytes()));
    let receipt_path = root.join(".evidence/_excerpts/book-scan/theorem-1.json");
    fs::create_dir_all(receipt_path.parent().unwrap()).unwrap();
    fs::write(
        &receipt_path,
        format!(
            "{{\n  \"source_id\": \"book-scan\",\n  \"excerpt_slug\": \"theorem-1\",\n  \"body_hash\": \"{body_hash}\",\n  \"method\": \"human_verified\",\n  \"verified_at\": \"2026-01-01T00:00:00Z\",\n  \"signed_by\": \"Owner\"\n}}\n"
        ),
    )
    .unwrap();
    // With 0 unreceipted verified excerpts remaining, migrate-hashes runs cleanly for card-hash migration.
    let mig_ok = run_ac(root, &["migrate-hashes"]);
    assert!(
        mig_ok.status.success(),
        "migrate-hashes with no unreceipted excerpts failed: {}",
        String::from_utf8_lossy(&mig_ok.stderr)
    );

    let st_clean = run_ac(root, &["status"]);
    let st_clean_out = String::from_utf8_lossy(&st_clean.stdout);
    assert!(
        !st_clean_out.contains("FLAGS:"),
        "verified excerpt should clear scanned_pdf flag, got:\n{st_clean_out}"
    );

    // 3. Run falsification check & deterministic pre-check
    let rc = run_ac(root, &["run-check", "main", "gap-bound"]);
    assert!(
        rc.status.success(),
        "run-check failed: {}",
        String::from_utf8_lossy(&rc.stderr)
    );
    let pre = run_ac(root, &["referee", "precheck", "main", "gap-bound"]);
    assert!(
        pre.status.success(),
        "precheck failed: {}",
        String::from_utf8_lossy(&pre.stdout)
    );

    // 4. Configure deterministic mock CLI referee drivers in workspace drivers.toml
    let mock_bad = root.join("mock-ref-bad.sh");
    write_exec_script(
        &mock_bad,
        "#!/bin/sh\ncat >/dev/null\ncat <<'EOF'\n```autocrank-verdict\nVERDICT: PASS\nCRITICAL_ERRORS:\n- Sign error in the coarea inequality step.\nGAPS:\n- none\nUNUSED_HYPOTHESES:\n- none\nSUMMARY: Contradictory pass that must be auto-demoted.\n```\nEOF\n",
    );
    let mock_pass = root.join("mock-ref-pass.sh");
    write_exec_script(
        &mock_pass,
        "#!/bin/sh\ncat >/dev/null\ncat <<'EOF'\n```autocrank-verdict\nVERDICT: PASS\nPROOF_AUDIT: PASS\nCHECK_AUDIT: PASS\nEXCERPT_COVERAGE: PASS\nCRITICAL_ERRORS:\n- none\nGAPS:\n- none\nUNUSED_HYPOTHESES:\n- none\nSUMMARY: All steps and hypotheses verified.\n```\nEOF\n",
    );
    write_e2e_drivers(
        root,
        &format!(
            "[drivers.mock-bad]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n\n[drivers.mock-pass]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n",
            mock_bad.display(),
            mock_pass.display()
        ),
    );

    // Contradictory PASS with non-empty CRITICAL_ERRORS must deterministically demote to FAIL
    let ref_bad = run_ac(
        root,
        &[
            "referee",
            "run",
            "main",
            "gap-bound",
            "--driver",
            "mock-bad",
        ],
    );
    assert!(ref_bad.status.success());
    let st_fail = String::from_utf8_lossy(&run_ac(root, &["status"]).stdout).to_string();
    assert!(
        st_fail.contains("Falsified"),
        "expected Falsified after demotion, got:\n{st_fail}"
    );

    // Second opinion PASS on the SAME unmodified hash must NOT erase an unresolved FAIL!
    let ref_second_same_hash = run_ac(
        root,
        &[
            "referee",
            "run",
            "main",
            "gap-bound",
            "--driver",
            "mock-pass",
        ],
    );
    assert!(ref_second_same_hash.status.success());
    let ref_second_out = String::from_utf8_lossy(&ref_second_same_hash.stdout);
    assert!(
        ref_second_out.contains("governing=FAIL (2 passes)"),
        "expected conservative multi-verdict governing=FAIL, got:\n{ref_second_out}"
    );
    let st_still_fail = String::from_utf8_lossy(&run_ac(root, &["status"]).stdout).to_string();
    assert!(
        st_still_fail.contains("Falsified"),
        "PASS second opinion on unchanged hash must keep Falsified, got:\n{st_still_fail}"
    );

    // Fix the proof (producing a new Merkle hash), re-run check, and re-referee -> Refereed pass
    let claim_path = root.join("threads/main/cards/gap-bound.md");
    let fixed = fs::read_to_string(&claim_path).unwrap().replace(
        "Cauchy-Schwarz.",
        "Cauchy-Schwarz (sign checked explicitly).",
    );
    fs::write(&claim_path, fixed).unwrap();
    assert!(
        run_ac(root, &["run-check", "main", "gap-bound"])
            .status
            .success()
    );
    let ref_ok = run_ac(
        root,
        &[
            "referee",
            "run",
            "main",
            "gap-bound",
            "--driver",
            "mock-pass",
        ],
    );
    assert!(ref_ok.status.success());
    let st_pass = String::from_utf8_lossy(&run_ac(root, &["status"]).stdout).to_string();
    assert!(
        st_pass.contains("Refereed pass"),
        "expected Refereed pass on fixed revision, got:\n{st_pass}"
    );

    // 5. Editing `## Notes` preserves hash & verdict; editing `## Statement` marks Stale
    let orig = fs::read_to_string(&claim_path).unwrap();
    fs::write(
        &claim_path,
        format!("{orig}\nExtra informal intuition note.\n"),
    )
    .unwrap();
    let st_notes = String::from_utf8_lossy(&run_ac(root, &["status"]).stdout).to_string();
    assert!(
        st_notes.contains("Refereed pass"),
        "notes edit must preserve verdict:\n{st_notes}"
    );

    let mutated = orig.replace("h(G)^2 / 2", "h(G)^2 / 4");
    fs::write(&claim_path, mutated).unwrap();
    let st_stale = String::from_utf8_lossy(&run_ac(root, &["status"]).stdout).to_string();
    assert!(
        st_stale.contains("Stale"),
        "statement edit must mark claim Stale:\n{st_stale}"
    );

    // 6. Local run ledger (.ledger/runs/*.json) captured all 3 referee runs and `stats --json` summarizes them
    let stats_out = run_ac(root, &["stats", "--json"]);
    assert!(
        stats_out.status.success(),
        "stats failed: {}",
        String::from_utf8_lossy(&stats_out.stderr)
    );
    let stats_json: serde_json::Value =
        serde_json::from_slice(&stats_out.stdout).expect("valid stats json");
    assert_eq!(stats_json["total_runs"], 3);
    assert!(root.join(".ledger/runs").is_dir());
}

#[test]
fn e2e_cards_shared_conventions_cross_thread_lock_and_next_frontier() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    let init = ac_raw_cmd(root)
        .args([
            "init", "--name", "dag-e2e", "--thread", "t1", "--mode", "hybrid", "--no-nix",
            "--no-git",
        ])
        .arg(root)
        .output()
        .unwrap();
    assert!(init.status.success());

    // 1. Shared workspace convention + second thread
    assert!(
        run_ac(
            root,
            &[
                "convention",
                "add",
                "--shared",
                "g_grp",
                "--symbol",
                "$G$",
                "--def",
                "Connected reductive group over F"
            ]
        )
        .status
        .success()
    );
    assert!(
        run_ac(root, &["new-thread", "Second Thread", "--slug", "t2"])
            .status
            .success()
    );

    // 2. Definition, Example, and Claim cards across two threads
    assert!(
        run_ac(
            root,
            &[
                "new-card",
                "t1",
                "Ambient Setup",
                "--kind",
                "definition",
                "--slug",
                "setup"
            ]
        )
        .status
        .success()
    );
    assert!(
        run_ac(
            root,
            &[
                "new-card",
                "t1",
                "Toy Example",
                "--kind",
                "example",
                "--slug",
                "toy"
            ]
        )
        .status
        .success()
    );
    assert!(
        run_ac(
            root,
            &["new-card", "t1", "Base Lemma", "--slug", "base-lemma"]
        )
        .status
        .success()
    );
    assert!(
        run_ac(
            root,
            &["new-card", "t2", "Downstream Theorem", "--slug", "main-thm"]
        )
        .status
        .success()
    );

    // Wire t1/base-lemma -> setup + shared g_grp, and t2/main-thm -> t1/base-lemma
    assert!(
        run_ac(
            root,
            &[
                "link",
                "t1",
                "base-lemma",
                "--dep",
                "setup",
                "--conv",
                "g_grp"
            ]
        )
        .status
        .success()
    );
    assert!(
        run_ac(
            root,
            &[
                "link",
                "t2",
                "main-thm",
                "--dep",
                "t1/base-lemma",
                "--conv",
                "g_grp"
            ]
        )
        .status
        .success()
    );
    assert!(run_ac(root, &["check"]).status.success());

    // 3. `next --json` returns ONLY unblocked `t1/base-lemma` (unblocks_count = 1), NOT `setup`, `toy`, or blocked `t2/main-thm`!
    let next_out = run_ac(root, &["next", "--json"]);
    assert!(next_out.status.success());
    let next_json: serde_json::Value =
        serde_json::from_slice(&next_out.stdout).expect("valid next JSON");
    assert!(next_json["signoff"].is_array());
    let arr = next_json["frontier"].as_array().unwrap();
    assert_eq!(
        arr.len(),
        1,
        "expected only base-lemma on frontier: {arr:?}"
    );
    assert_eq!(arr[0]["thread"], "t1");
    assert_eq!(arr[0]["card"], "base-lemma");
    assert_eq!(arr[0]["unblocks_count"], 1);

    // 4. Lock statement, mutate it -> `check` fails & `next` marks `broken`
    assert!(
        run_ac(root, &["lock-statement", "t1", "base-lemma"])
            .status
            .success()
    );
    let bp = root.join("threads/t1/cards/base-lemma.md");
    let raw = fs::read_to_string(&bp).unwrap();
    fs::write(
        &bp,
        raw.replace("State the precise claim", "Silently altered claim"),
    )
    .unwrap();

    let chk_fail = run_ac(root, &["check"]);
    assert!(!chk_fail.status.success());
    assert!(
        String::from_utf8_lossy(&chk_fail.stderr).contains("statement lock broken"),
        "expected statement lock broken error"
    );

    let next_broken = run_ac(root, &["next", "--json"]);
    let arr2: serde_json::Value = serde_json::from_slice(&next_broken.stdout).unwrap();
    assert_eq!(arr2["frontier"][0]["reason"], "broken");

    // Non-TTY / agent shells must NOT be able to unlock or silently re-lock a broken statement lock
    let unlock_denied = run_ac(root, &["lock-statement", "t1", "base-lemma", "--unlock"]);
    assert!(!unlock_denied.status.success());
    assert!(
        String::from_utf8_lossy(&unlock_denied.stderr)
            .contains("without an interactive terminal (TTY)"),
        "expected human-only TTY error on unlock, got: {}",
        String::from_utf8_lossy(&unlock_denied.stderr)
    );

    let relock_denied = run_ac(root, &["lock-statement", "t1", "base-lemma"]);
    assert!(!relock_denied.status.success());
    assert!(
        String::from_utf8_lossy(&relock_denied.stderr)
            .contains("without an interactive terminal (TTY)"),
        "expected human-only TTY error on broken-lock re-lock, got: {}",
        String::from_utf8_lossy(&relock_denied.stderr)
    );

    let cook_env_denied = ac_raw_cmd(root)
        .args(["lock-statement", "t1", "base-lemma", "--unlock"])
        .current_dir(root)
        .env("AUTOCRANK_COOK_WORKER", "1")
        .output()
        .unwrap();
    assert!(!cook_env_denied.status.success());
    assert!(
        String::from_utf8_lossy(&cook_env_denied.stderr).contains("AUTOCRANK_COOK_WORKER"),
        "expected AUTOCRANK_COOK_WORKER gate error, got: {}",
        String::from_utf8_lossy(&cook_env_denied.stderr)
    );

    // Reverting the statement restores clean check and idempotent lock-statement still succeeds
    fs::write(&bp, &raw).unwrap();
    assert!(run_ac(root, &["check"]).status.success());
    assert!(
        run_ac(root, &["lock-statement", "t1", "base-lemma"])
            .status
            .success()
    );
}

#[test]
fn e2e_card_set_kind_and_from_excerpt_workflow() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    let init = ac_raw_cmd(root)
        .args([
            "init",
            "--name",
            "bridge-e2e",
            "--thread",
            "main",
            "--mode",
            "hybrid",
        ])
        .arg(root)
        .output()
        .unwrap();
    assert!(init.status.success());

    // Add a shared convention + a thread-local shadowing convention
    assert!(
        run_ac(
            root,
            &[
                "convention",
                "add",
                "--shared",
                "g-group",
                "--symbol",
                "$G$",
                "--def",
                "Finite group",
            ],
        )
        .status
        .success()
    );
    assert!(
        run_ac(
            root,
            &[
                "convention",
                "add",
                "main",
                "g-group",
                "--symbol",
                "$G$",
                "--def",
                "Local shadowed group",
            ],
        )
        .status
        .success()
    );

    // Register a local PDF and add prerequisite + main excerpts
    let pdf = root.join("paper.pdf");
    fs::write(&pdf, b"%PDF-1.4\nbody").unwrap();
    assert!(
        run_ac(
            root,
            &[
                "source",
                "add",
                pdf.to_str().unwrap(),
                "--id",
                "sample-paper",
                "--citation",
                "Sample Paper (2025)",
            ],
        )
        .status
        .success()
    );
    let sid = "sample-paper".to_string();

    let mut ex_ctx = ac_cmd(root)
        .args([
            "source",
            "add-excerpt",
            &sid,
            "Setup Definition",
            "--pages",
            "1",
            "--stdin",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    use std::io::Write as _;
    ex_ctx
        .stdin
        .take()
        .unwrap()
        .write_all(b"Let $G$ be a finite group.\n")
        .unwrap();
    assert!(ex_ctx.wait_with_output().unwrap().status.success());

    let ctx_ref = format!("{sid}#setup-definition");
    let mut ex_main = ac_cmd(root)
        .args([
            "source",
            "add-excerpt",
            &sid,
            "Main Lemma",
            "--pages",
            "2",
            "--context",
            &ctx_ref,
            "--conv",
            "g-group",
            "--stdin",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    ex_main
        .stdin
        .take()
        .unwrap()
        .write_all(b"Every finite group $G$ has order $|G| \\ge 1$.\n")
        .unwrap();
    assert!(ex_main.wait_with_output().unwrap().status.success());

    let main_ref = format!("{sid}#main-lemma");

    // 1. `card from-excerpt --lock` is blocked under AUTOCRANK_COOK_WORKER=1
    let cook_lock = run_ac_with_env(
        root,
        &[
            "card",
            "from-excerpt",
            "main",
            &main_ref,
            "--slug",
            "audit-blocked",
            "--lock",
        ],
        &[("AUTOCRANK_COOK_WORKER", "1")],
    );
    assert!(!cook_lock.status.success());
    assert!(
        String::from_utf8_lossy(&cook_lock.stderr).contains("AUTOCRANK_COOK_WORKER"),
        "expected cook worker refusal, got: {}",
        String::from_utf8_lossy(&cook_lock.stderr)
    );

    // 2. `card from-excerpt` succeeds, warns about shadowed convention, wires context into sources (not self), and supports --lock
    let from_out = run_ac(
        root,
        &[
            "card",
            "from-excerpt",
            "main",
            &main_ref,
            "--slug",
            "audit-main",
            "--lock",
        ],
    );
    assert!(
        from_out.status.success(),
        "card from-excerpt failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&from_out.stdout),
        String::from_utf8_lossy(&from_out.stderr)
    );
    let from_stderr = String::from_utf8_lossy(&from_out.stderr);
    assert!(
        from_stderr.contains("is shadowed in"),
        "expected thread-shadow convention warning on stderr:\n{from_stderr}"
    );
    let card_raw = fs::read_to_string(root.join("threads/main/cards/audit-main.md")).unwrap();
    assert!(card_raw.contains(&format!("audited_excerpt = \"{main_ref}\"")));
    assert!(card_raw.contains(&format!("\"{ctx_ref}\"")));

    // 3. Flagging the audited excerpt as suspect does NOT taint the audit card (unlike a card citing it in sources)
    assert!(
        run_ac(root, &["source", "suspect", &sid, "main-lemma"])
            .status
            .success()
    );
    assert!(
        run_ac(root, &["new-card", "main", "Downstream Consumer"])
            .status
            .success()
    );
    assert!(
        run_ac(
            root,
            &["link", "main", "downstream-consumer", "--source", &main_ref,],
        )
        .status
        .success()
    );
    let audit_json = run_ac(root, &["audit", "--thread", "main", "--json"]);
    assert!(audit_json.status.success());
    let parsed: serde_json::Value = serde_json::from_slice(&audit_json.stdout).unwrap();
    let excerpts = parsed["excerpts"].as_array().unwrap();
    let main_ex_row = excerpts
        .iter()
        .find(|e| e["source_id"] == sid && e["excerpt_slug"] == "main-lemma")
        .expect("expected sample-paper#main-lemma in audit excerpts");
    assert_eq!(main_ex_row["dependent_count"], 1);
    let affected: Vec<&str> = main_ex_row["affected_cards"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(
        affected.contains(&"main/downstream-consumer"),
        "dependent card citing suspect excerpt must be in affected cards: {affected:?}"
    );
    assert!(
        !affected.contains(&"main/audit-main"),
        "audit card must NOT be in affected cards of its own audited_excerpt: {affected:?}"
    );
    let next_out = String::from_utf8_lossy(&run_ac(root, &["next"]).stdout).to_string();
    let frontier_block = next_out
        .split("== Human sign-off queue")
        .next()
        .unwrap_or(&next_out);
    assert!(
        frontier_block.contains("audit-main"),
        "audit-main should remain unpaused on frontier:\n{next_out}"
    );
    assert!(
        !frontier_block.contains("downstream-consumer"),
        "downstream-consumer should be paused off frontier by suspect excerpt:\n{next_out}"
    );
    assert!(
        next_out.contains("[suspect source] main/downstream-consumer"),
        "downstream-consumer should show [suspect source] in sign-off queue:\n{next_out}"
    );
    assert!(
        !next_out.contains("[suspect source] main/audit-main"),
        "audit-main must NOT show [suspect source] from its own audited_excerpt:\n{next_out}"
    );

    // 4. `card set-kind`: Claim -> Definition fails non-TTY; locked Definition -> Claim hits the
    //    statement-lock guard directly; unlocked Definition -> Claim succeeds even with CLAUDECODE=1;
    //    Claim -> Definition fails under CLAUDECODE=1; ALL set-kind fails under AUTOCRANK_COOK_WORKER=1.
    let non_tty_downgrade = run_ac(
        root,
        &["card", "set-kind", "main", "audit-main", "definition"],
    );
    assert!(!non_tty_downgrade.status.success());
    assert!(
        String::from_utf8_lossy(&non_tty_downgrade.stderr)
            .contains("without an interactive terminal (TTY)"),
        "expected non-TTY human-gate rejection on Claim -> Definition downgrade, got: {}",
        String::from_utf8_lossy(&non_tty_downgrade.stderr)
    );

    assert!(
        run_ac(
            root,
            &["new-card", "main", "Locked Def", "--kind", "definition"]
        )
        .status
        .success()
    );
    assert!(
        run_ac(root, &["lock-statement", "main", "locked-def"])
            .status
            .success()
    );
    let locked_promote = run_ac(root, &["card", "set-kind", "main", "locked-def", "claim"]);
    assert!(!locked_promote.status.success());
    assert!(
        String::from_utf8_lossy(&locked_promote.stderr).contains("locked statement"),
        "expected statement-lock rejection on locked Definition -> Claim promotion, got: {}",
        String::from_utf8_lossy(&locked_promote.stderr)
    );

    assert!(
        run_ac(
            root,
            &["new-card", "main", "Promotable Def", "--kind", "definition"]
        )
        .status
        .success()
    );
    let cook_promote = run_ac_with_env(
        root,
        &["card", "set-kind", "main", "promotable-def", "claim"],
        &[("AUTOCRANK_COOK_WORKER", "1")],
    );
    assert!(!cook_promote.status.success());

    let agent_promote = run_ac_with_env(
        root,
        &["card", "set-kind", "main", "promotable-def", "claim"],
        &[("CLAUDECODE", "1")],
    );
    assert!(
        agent_promote.status.success(),
        "Definition -> Claim promotion should succeed even under CLAUDECODE=1:\n{}",
        String::from_utf8_lossy(&agent_promote.stderr)
    );
    let promoted_raw =
        fs::read_to_string(root.join("threads/main/cards/promotable-def.md")).unwrap();
    assert!(!promoted_raw.contains("kind = \"definition\""));
    assert!(promoted_raw.contains("## Statement"));
    assert!(promoted_raw.contains("## Proof"));

    let agent_downgrade = run_ac_with_env(
        root,
        &["card", "set-kind", "main", "promotable-def", "definition"],
        &[("CLAUDECODE", "1")],
    );
    assert!(!agent_downgrade.status.success());
    assert!(
        String::from_utf8_lossy(&agent_downgrade.stderr).contains("CLAUDECODE"),
        "expected human-only gate error mentioning CLAUDECODE"
    );
}

#[cfg(unix)]
#[test]
fn e2e_blind_statement_fidelity_cli_and_audit_workflow() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    let init = ac_raw_cmd(root)
        .args([
            "init", "--name", "fid-e2e", "--thread", "main", "--mode", "hybrid",
        ])
        .arg(root)
        .output()
        .unwrap();
    assert!(init.status.success());

    let card_path = root.join("threads/main/cards/c1.md");
    fs::write(
        &card_path,
        "+++\ntitle = \"Main Claim\"\n+++\n\n## Statement\n\nFor all integers $n \\ge 1$, $n^2 \\ge n$.\n\n## Proof\n\nSECRET_PROOF_TEXT.\n\n## Notes\n\nSECRET_NOTES_TEXT.\n",
    )
    .unwrap();
    run_git(root, &["init", "-b", "main"]);
    run_git(root, &["add", "-A"]);
    run_git(root, &["commit", "-m", "v1 statement"]);

    // Weaken the statement (add extra restriction n >= 2)
    fs::write(
        &card_path,
        "+++\ntitle = \"Main Claim\"\n+++\n\n## Statement\n\nFor all integers $n \\ge 2$, $n^2 \\ge n$.\n\n## Proof\n\nSECRET_PROOF_TEXT.\n\n## Notes\n\nSECRET_NOTES_TEXT.\n",
    )
    .unwrap();
    run_git(root, &["add", "-A"]);
    run_git(root, &["commit", "-m", "v2 weakened statement"]);

    // 1. `prompt fidelity` exports isolated blind prompt without proof/notes;
    //    `--against` on non-fidelity role is rejected.
    let bad_flag = run_ac(
        root,
        &["prompt", "referee", "main", "c1", "--against", "HEAD~1"],
    );
    assert!(!bad_flag.status.success());

    let prompt_out = run_ac(
        root,
        &["prompt", "fidelity", "main", "c1", "--against", "HEAD~1"],
    );
    assert!(
        prompt_out.status.success(),
        "prompt fidelity failed:\n{}",
        String::from_utf8_lossy(&prompt_out.stderr)
    );
    let prompt_txt = String::from_utf8_lossy(&prompt_out.stdout);
    assert!(prompt_txt.contains("[BEFORE:1] For all integers $n \\ge 1$"));
    assert!(prompt_txt.contains("[AFTER:1] For all integers $n \\ge 2$"));
    assert!(!prompt_txt.contains("SECRET_PROOF_TEXT"));
    assert!(!prompt_txt.contains("SECRET_NOTES_TEXT"));

    // 2. `referee fidelity` is blocked inside AUTOCRANK_COOK_WORKER=1
    let worker_blocked = run_ac_with_env(
        root,
        &["referee", "fidelity", "main", "c1"],
        &[("AUTOCRANK_COOK_WORKER", "1")],
    );
    assert!(!worker_blocked.status.success());
    assert!(String::from_utf8_lossy(&worker_blocked.stderr).contains("AUTOCRANK_COOK_WORKER"));

    // 3. Configure a local stub CLI driver and run `autocrank referee fidelity main c1`
    let shim = root.join("stub-fid.sh");
    write_exec_script(
        &shim,
        "#!/bin/sh\ncat >/dev/null\nprintf '```autocrank-fidelity\\nVERDICT: WEAKENED\\nCHANGES: [BEFORE:1] \"n \\\\ge 1\" vs [AFTER:1] \"n \\\\ge 2\" — dropped n=1\\nABSTAIN_REASON: none\\nSUMMARY: Statement weakened by restricting n >= 2.\\n```\\n'\n",
    );
    let xdg_dir = root.join(".xdg/autocrank");
    fs::create_dir_all(&xdg_dir).unwrap();
    fs::write(
        xdg_dir.join("drivers.toml"),
        format!(
            "[drivers.fid-stub]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n",
            shim.display()
        ),
    )
    .unwrap();

    let fid_run = run_ac(
        root,
        &["referee", "fidelity", "main", "c1", "--driver", "fid-stub"],
    );
    assert!(
        fid_run.status.success(),
        "referee fidelity failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&fid_run.stdout),
        String::from_utf8_lossy(&fid_run.stderr)
    );
    assert!(String::from_utf8_lossy(&fid_run.stdout).contains("Statement fidelity `WEAKENED`"));

    // 4. `audit --json` surfaces the recorded fidelity_check transition
    let audit_out = run_ac(root, &["audit", "--thread", "main", "--json"]);
    assert!(audit_out.status.success());
    let parsed: serde_json::Value = serde_json::from_slice(&audit_out.stdout).unwrap();
    let revs = parsed["statement_revisions"].as_array().unwrap();
    assert_eq!(revs.len(), 1);
    let transitions = revs[0]["transitions"].as_array().unwrap();
    assert!(
        transitions.iter().any(|t| t
            .as_str()
            .is_some_and(|s| s.contains("fidelity_check, fidelity=weakened"))),
        "expected fidelity_check transition in audit JSON: {transitions:?}"
    );
}

#[test]
fn e2e_lifecycle_guard_and_from_excerpt_citer_rewire_cli() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    let init = ac_raw_cmd(root)
        .args([
            "init",
            "--name",
            "cli-guards",
            "--thread",
            "main",
            "--mode",
            "informal",
            "--no-nix",
            "--no-git",
        ])
        .arg(root)
        .output()
        .unwrap();
    assert!(init.status.success());

    let pdf = root.join("paper.pdf");
    fs::write(&pdf, b"%PDF-1.4\nbody").unwrap();
    let add_src = run_ac(
        root,
        &[
            "source",
            "add",
            pdf.to_str().unwrap(),
            "--id",
            "paper",
            "--citation",
            "Paper (2025)",
        ],
    );
    assert!(
        add_src.status.success(),
        "source add failed:\n{}",
        String::from_utf8_lossy(&add_src.stderr)
    );
    fs::create_dir_all(root.join("library/excerpts/paper")).unwrap();
    fs::write(
        root.join("library/excerpts/paper/thm1.md"),
        "+++\ntitle = \"Theorem 1\"\nstatus = \"draft\"\n+++\n\nFor all $x$, $x^2 \\ge 0$.\n",
    )
    .unwrap();
    fs::write(
        root.join("threads/main/cards/base.md"),
        "+++\ntitle = \"Base\"\nsources = [\"paper#thm1\"]\n+++\n\n## Statement\n\nUses Theorem 1.\n",
    )
    .unwrap();
    fs::write(
        root.join("threads/main/cards/top.md"),
        "+++\ntitle = \"Top\"\ndeps = [\"base\"]\n+++\n\n## Statement\n\nUses base.\n",
    )
    .unwrap();

    // 1. AUTOCRANK_COOK_WORKER=1 blocks `card set-lifecycle`.
    let blocked = run_ac_with_env(
        root,
        &["card", "set-lifecycle", "main", "base", "parked"],
        &[("AUTOCRANK_COOK_WORKER", "1")],
    );
    assert!(!blocked.status.success());
    assert!(String::from_utf8_lossy(&blocked.stderr).contains("AUTOCRANK_COOK_WORKER"));

    // 2. Normal `card set-lifecycle` succeeds and warns about active dependent `main/top`.
    let parked = run_ac(root, &["card", "set-lifecycle", "main", "base", "parked"]);
    assert!(parked.status.success());
    let park_err = String::from_utf8_lossy(&parked.stderr);
    assert!(
        park_err.contains("[warn]") && park_err.contains("main/top"),
        "expected active dependent warning on stderr, got:\n{park_err}"
    );
    // Restore `base` to active before testing `from-excerpt` citer printout.
    assert!(
        run_ac(root, &["card", "set-lifecycle", "main", "base", "active"])
            .status
            .success()
    );

    // 3. `card from-excerpt` reports direct + transitive citers and exact link rewire commands.
    let fe1 = run_ac(
        root,
        &[
            "card",
            "from-excerpt",
            "main",
            "paper#thm1",
            "--slug",
            "audit-thm1",
        ],
    );
    assert!(
        fe1.status.success(),
        "from-excerpt failed:\n{}",
        String::from_utf8_lossy(&fe1.stderr)
    );
    let fe1_out = String::from_utf8_lossy(&fe1.stdout);
    assert!(
        fe1_out.contains("direct citers (1): main/base")
            && fe1_out.contains("autocrank link main base --dep audit-thm1")
            && fe1_out.contains("autocrank link main base --source paper#thm1 --unlink")
            && fe1_out.contains("transitive dependents (1): main/top"),
        "expected direct/transitive citer instructions:\n{fe1_out}"
    );

    // 4. Duplicate `card from-excerpt` fails without `--force`, succeeds with `--force`.
    let fe_dup = run_ac(
        root,
        &[
            "card",
            "from-excerpt",
            "main",
            "paper#thm1",
            "--slug",
            "audit-thm1-second",
        ],
    );
    assert!(!fe_dup.status.success());
    assert!(String::from_utf8_lossy(&fe_dup.stderr).contains("already audited"));

    let fe_force = run_ac(
        root,
        &[
            "card",
            "from-excerpt",
            "main",
            "paper#thm1",
            "--slug",
            "audit-thm1-second",
            "--force",
        ],
    );
    assert!(
        fe_force.status.success(),
        "from-excerpt --force failed:\n{}",
        String::from_utf8_lossy(&fe_force.stderr)
    );
}

#[test]
fn e2e_next_for_prereqs_priority_and_source_edit_cli() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let init = ac_raw_cmd(root)
        .args([
            "init",
            "--name",
            "e2e-prereqs",
            "--thread",
            "main",
            "--mode",
            "informal",
            "--no-nix",
            "--no-git",
        ])
        .arg(root)
        .output()
        .unwrap();
    assert!(
        init.status.success(),
        "init failed:\n{}",
        String::from_utf8_lossy(&init.stderr)
    );

    // Add a second thread + a book source + 3 cards (cross-thread prereqs + unrelated card)
    assert!(
        run_ac(root, &["new-thread", "Thread Two", "--slug", "t2"])
            .status
            .success()
    );
    assert!(
        run_ac(
            root,
            &[
                "source",
                "add",
                "--kind",
                "book",
                "--id",
                "hartshorne",
                "--citation",
                "R. Hartshorne, Algebraic Geometry (1977)",
            ],
        )
        .status
        .success()
    );

    fs::write(
        root.join("threads/main/cards/leaf.md"),
        "+++\ntitle = \"Leaf Lemma\"\nsources = [\"hartshorne\"]\n+++\n\n## Statement\n\nFor every integer $n \\ge 1$, the sum $1 + 1 = 2$ holds.\n\n## Proof\n\nBy direct arithmetic computation from the Peano successor axioms, $1 + 1 = 2$.\n",
    )
    .unwrap();

    fs::write(
        root.join("threads/t2/cards/goal.md"),
        "+++\ntitle = \"Target Theorem\"\ndeps = [\"main/leaf\"]\n+++\n\n## Statement\n\nUses leaf.\n\n## Proof\n\nBy leaf.\n",
    )
    .unwrap();
    fs::write(
        root.join("threads/t2/cards/unrelated.md"),
        "+++\ntitle = \"Unrelated High\"\npriority = \"high\"\n+++\n\n## Statement\n\nOutside prerequisites.\n\n## Proof\n\nTODO.\n",
    )
    .unwrap();

    // 1. `card set-priority` updates frontmatter & is refused inside cook worker
    let sp = run_ac(root, &["card", "set-priority", "t2", "goal", "high"]);
    assert!(
        sp.status.success(),
        "set-priority failed:\n{}",
        String::from_utf8_lossy(&sp.stderr)
    );
    let sp_worker = run_ac_with_env(
        root,
        &["card", "set-priority", "t2", "goal", "low"],
        &[("AUTOCRANK_COOK_WORKER", "1")],
    );
    assert!(
        !sp_worker.status.success(),
        "cook worker must not run card set-priority"
    );

    // 2. `next --for t2/goal --json` returns only `main/leaf` with inherited `high` priority
    let nxt = run_ac(root, &["next", "--for", "t2/goal", "--json"]);
    assert!(
        nxt.status.success(),
        "next --for failed:\n{}",
        String::from_utf8_lossy(&nxt.stderr)
    );
    let parsed: serde_json::Value = serde_json::from_slice(&nxt.stdout).unwrap();
    assert!(parsed["signoff"].is_array());
    let arr = parsed["frontier"].as_array().unwrap();
    assert_eq!(arr.len(), 1, "expected only main/leaf in prereqs: {parsed}");
    assert_eq!(arr[0]["thread"], "main");
    assert_eq!(arr[0]["card"], "leaf");
    assert_eq!(arr[0]["priority"], "high");

    let aud = run_ac(root, &["audit", "--json"]);
    assert!(aud.status.success());
    let aud_json: serde_json::Value = serde_json::from_slice(&aud.stdout).unwrap();
    let aud_cards = aud_json["cards"].as_array().unwrap();
    assert!(
        aud_cards.iter().any(|c| {
            c["card"] == "main/leaf" && c["interface_hash"].as_str().is_some_and(|h| h.len() == 64)
        }),
        "audit --json must expose per-card interface_hash: {aud_cards:?}"
    );

    // 3. Non-TTY piped `referee record --stdin` with `VERDICT: PASS` must be refused, while
    //    `VERDICT: GAP` records cleanly without a TTY; then test `source edit` dependent-card guard.
    let rc_pass_blocked = run_ac_stdin(
        root,
        &["referee", "record", "main", "leaf", "--reviewer", "e2e-ref"],
        "```autocrank-verdict\nVERDICT: PASS\nPROOF_AUDIT: PASS\nCHECK_AUDIT: N/A\nEXCERPT_COVERAGE: PASS\nCRITICAL_ERRORS: none\nGAPS: none\nSUMMARY: Verified.\n```\n",
    );
    assert!(
        !rc_pass_blocked.status.success(),
        "non-TTY piped `referee record` with VERDICT: PASS must fail closed"
    );
    let rc = run_ac_stdin(
        root,
        &["referee", "record", "main", "leaf", "--reviewer", "e2e-ref"],
        "```autocrank-verdict\nVERDICT: GAP\nPROOF_AUDIT: FAIL\nCHECK_AUDIT: N/A\nEXCERPT_COVERAGE: PASS\nCRITICAL_ERRORS: none\nGAPS:\n- Missing boundary case in [P:1].\nSUMMARY: Needs boundary case.\n```\n",
    );
    assert!(
        rc.status.success(),
        "referee record GAP failed:\n{}",
        String::from_utf8_lossy(&rc.stderr)
    );

    // Non-citation metadata edit succeeds without `--force`
    let ed_note = run_ac(root, &["source", "edit", "hartshorne", "--note", "GTM 52"]);
    assert!(
        ed_note.status.success(),
        "source edit --note failed:\n{}",
        String::from_utf8_lossy(&ed_note.stderr)
    );

    // Citation edit fails without `--force` when citing card has receipts, then succeeds with `--force`
    let ed_cit_block = run_ac(
        root,
        &[
            "source",
            "edit",
            "hartshorne",
            "--citation",
            "R. Hartshorne, Algebraic Geometry, GTM 52 (1977)",
        ],
    );
    assert!(
        !ed_cit_block.status.success(),
        "citation edit with existing receipts must require --force"
    );
    assert!(
        String::from_utf8_lossy(&ed_cit_block.stderr).contains("--force"),
        "expected --force hint:\n{}",
        String::from_utf8_lossy(&ed_cit_block.stderr)
    );

    let ed_cit_force = run_ac(
        root,
        &[
            "source",
            "edit",
            "hartshorne",
            "--citation",
            "R. Hartshorne, Algebraic Geometry, GTM 52 (1977)",
            "--force",
        ],
    );
    assert!(
        ed_cit_force.status.success(),
        "source edit --citation --force failed:\n{}",
        String::from_utf8_lossy(&ed_cit_force.stderr)
    );

    // Cook worker refused on `source edit` and `source attach-transcript`
    let ed_worker = run_ac_with_env(
        root,
        &["source", "edit", "hartshorne", "--note", "blocked"],
        &[("AUTOCRANK_COOK_WORKER", "1")],
    );
    assert!(
        !ed_worker.status.success(),
        "cook worker must not run source edit"
    );

    let tr_tmp = root.join("tr_tmp.md");
    fs::write(&tr_tmp, "# Transcript\n").unwrap();
    let att_worker = run_ac_with_env(
        root,
        &[
            "source",
            "attach-transcript",
            "hartshorne",
            tr_tmp.to_str().unwrap(),
        ],
        &[("AUTOCRANK_COOK_WORKER", "1")],
    );
    assert!(
        !att_worker.status.success(),
        "cook worker must not run source attach-transcript"
    );

    // `source add --citation ... --doi ... --url ... --identifier ... --note ...` preserves every flag
    let add_full = run_ac(
        root,
        &[
            "source",
            "add",
            "--id",
            "serre-fac",
            "--kind",
            "book",
            "--citation",
            "J.-P. Serre, FAC (1955)",
            "--doi",
            "10.2307/1969915",
            "--url",
            "https://example.org/serre-fac",
            "--identifier",
            "MR0068874",
            "--note",
            "Custom offline note",
        ],
    );
    assert!(
        add_full.status.success(),
        "source add --citation --doi failed:\n{}",
        String::from_utf8_lossy(&add_full.stderr)
    );
    let idx_raw = fs::read_to_string(root.join("library/index.toml")).unwrap();
    assert!(idx_raw.contains("url = \"https://example.org/serre-fac\""));
    assert!(idx_raw.contains("identifier = \"MR0068874\""));
    assert!(idx_raw.contains("ref_note = \"Custom offline note\""));
}

#[test]
fn e2e_multi_thread_lifecycle_and_refactor() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    // 1. Init workspace + create second thread with `--import` + cards + thread-local convention.
    let init = ac_raw_cmd(root)
        .args([
            "init", "--name", "mt-e2e", "--thread", "main", "--mode", "informal", "--no-nix",
        ])
        .arg(root)
        .output()
        .unwrap();
    assert!(
        init.status.success(),
        "init failed: {}",
        String::from_utf8_lossy(&init.stderr)
    );

    assert!(
        run_ac(
            root,
            &[
                "new-thread",
                "Scratch inquiry",
                "--slug",
                "scratch",
                "--mode",
                "informal",
                "--import",
                "main",
            ],
        )
        .status
        .success()
    );
    assert!(
        run_ac(
            root,
            &[
                "new-card",
                "main",
                "Core setup",
                "--kind",
                "definition",
                "--slug",
                "setup",
            ],
        )
        .status
        .success()
    );
    assert!(
        run_ac(
            root,
            &[
                "new-card",
                "main",
                "Foundation lemma",
                "--slug",
                "lem1",
                "--dep",
                "setup",
            ],
        )
        .status
        .success()
    );
    assert!(
        run_ac(
            root,
            &[
                "new-card",
                "main",
                "Main application",
                "--slug",
                "thm1",
                "--dep",
                "lem1",
            ],
        )
        .status
        .success()
    );
    assert!(
        run_ac(
            root,
            &[
                "convention",
                "add",
                "main",
                "ring_r",
                "--symbol",
                "$R$",
                "--def",
                "Commutative unital ring",
            ],
        )
        .status
        .success()
    );
    assert!(
        run_ac(root, &["convention", "promote", "main", "ring_r"])
            .status
            .success()
    );

    // 2. Dry-run and real `card move --json` into `scratch`, then back to `main`.
    assert!(
        run_ac(
            root,
            &[
                "card",
                "move",
                "main",
                "thm1",
                "--to",
                "scratch",
                "--dry-run",
                "--json"
            ],
        )
        .status
        .success()
    );
    assert!(root.join("threads/main/cards/thm1.md").is_file());
    let mv_out = run_ac(
        root,
        &["card", "move", "main", "thm1", "--to", "scratch", "--json"],
    );
    assert!(
        mv_out.status.success(),
        "card move failed: {}",
        String::from_utf8_lossy(&mv_out.stderr)
    );
    let mv_json: serde_json::Value = serde_json::from_slice(&mv_out.stdout).unwrap();
    assert_eq!(mv_json["plan"]["cards"], serde_json::json!(["thm1"]));
    assert!(root.join("threads/scratch/cards/thm1.md").is_file());

    // 3. Extract `lem1` + upstream `setup` into settled `foundation` thread (`--json`).
    let ext_out = run_ac(
        root,
        &[
            "thread",
            "extract",
            "main",
            "lem1",
            "--into",
            "foundation",
            "--title",
            "Foundation",
            "--with-upstream",
            "--settle",
            "--allow-unrefereed",
            "--json",
        ],
    );
    assert!(
        ext_out.status.success(),
        "thread extract failed: {}",
        String::from_utf8_lossy(&ext_out.stderr)
    );
    let ext_json: serde_json::Value = serde_json::from_slice(&ext_out.stdout).unwrap();
    assert_eq!(
        ext_json["plan"]["dst_thread"],
        serde_json::json!("foundation")
    );
    let mut extracted_cards: Vec<String> = ext_json["plan"]["cards"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap().to_string())
        .collect();
    extracted_cards.sort();
    assert_eq!(extracted_cards, vec!["lem1", "setup"]);
    assert!(
        fs::read_to_string(root.join("threads/foundation/thread.toml"))
            .unwrap()
            .contains("status = \"settled\"")
    );

    // 4. Settled thread allows `thread export` but refuses `thread edit --mode` and non-TTY `thread reopen`.
    assert!(
        run_ac(root, &["thread", "export", "foundation", "setup"])
            .status
            .success(),
        "thread export must remain allowed on settled threads"
    );
    let bad_mode = run_ac(root, &["thread", "edit", "foundation", "--mode", "formal"]);
    assert!(
        !bad_mode.status.success(),
        "thread edit --mode must fail on settled thread"
    );
    let bad_reopen = run_ac(root, &["thread", "reopen", "foundation"]);
    assert!(
        !bad_reopen.status.success(),
        "non-TTY thread reopen must fail human-only gate"
    );

    // 5. Park and unpark `main`, then merge empty `main` into `scratch` with `--delete-src --json`.
    assert!(run_ac(root, &["thread", "park", "main"]).status.success());
    let parked_toml = fs::read_to_string(root.join("threads/main/thread.toml")).unwrap();
    assert!(
        parked_toml.contains(r#"status = "parked""#),
        "expected parked status in thread.toml:\n{parked_toml}"
    );
    assert!(run_ac(root, &["thread", "unpark", "main"]).status.success());
    let unparked_toml = fs::read_to_string(root.join("threads/main/thread.toml")).unwrap();
    assert!(
        !unparked_toml.contains(r#"status = "parked""#),
        "expected parked status cleared after unpark:\n{unparked_toml}"
    );
    let merge_out = run_ac(
        root,
        &[
            "thread",
            "merge",
            "main",
            "scratch",
            "--delete-src",
            "--json",
        ],
    );
    assert!(
        merge_out.status.success(),
        "thread merge failed: {}",
        String::from_utf8_lossy(&merge_out.stderr)
    );
    let merge_json: serde_json::Value = serde_json::from_slice(&merge_out.stdout).unwrap();
    assert_eq!(merge_json["deleted_src"], serde_json::json!(true));
    assert!(!root.join("threads/main").exists());

    // 6. Inspect `thread list`, `thread deps --json`, zero-arg `context`, slash `context`, and `check`.
    let list_out = run_ac(root, &["thread", "list"]);
    assert!(list_out.status.success());
    let list_txt = String::from_utf8_lossy(&list_out.stdout);
    assert!(
        list_txt
            .lines()
            .any(|l| l.contains("foundation") && l.contains("[SETTLED]") && l.contains("1 def")),
        "expected foundation [SETTLED] with separated def count, got:\n{list_txt}"
    );
    assert!(
        list_txt
            .lines()
            .any(|l| l.contains("scratch") && !l.contains("blocked")),
        "scratch waiting on unrefereed upstream should not be flagged as hard-blocked:\n{list_txt}"
    );

    let deps_out = run_ac(root, &["thread", "deps", "--json"]);
    assert!(deps_out.status.success());
    let deps_json: serde_json::Value = serde_json::from_slice(&deps_out.stdout).unwrap();
    assert_eq!(deps_json["layers"]["foundation"], serde_json::json!(0));
    assert_eq!(deps_json["layers"]["scratch"], serde_json::json!(1));

    let ctx_ws = run_ac(root, &["context"]);
    assert!(ctx_ws.status.success());
    let ctx_ws_txt = String::from_utf8_lossy(&ctx_ws.stdout);
    assert!(ctx_ws_txt.contains("foundation"));
    assert!(ctx_ws_txt.contains("scratch"));

    let ctx_slash = run_ac(root, &["context", "scratch/thm1"]);
    assert!(ctx_slash.status.success());
    assert!(String::from_utf8_lossy(&ctx_slash.stdout).contains("Main application"));

    let chk = run_ac(root, &["check"]);
    assert!(
        chk.status.success(),
        "autocrank check failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&chk.stdout),
        String::from_utf8_lossy(&chk.stderr)
    );

    let aud = run_ac(root, &["audit", "--json"]);
    assert!(
        aud.status.success(),
        "autocrank audit --json failed: {}",
        String::from_utf8_lossy(&aud.stderr)
    );
    let aud_json: serde_json::Value = serde_json::from_slice(&aud.stdout).unwrap();
    assert!(
        aud_json["integrity_errors"].as_array().unwrap().is_empty(),
        "expected zero audit integrity errors, got: {}",
        aud_json["integrity_errors"]
    );
}

#[test]
fn e2e_context_link_convention_and_lifecycle_cli() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    let init = ac_raw_cmd(root)
        .args([
            "init", "--name", "cli-e2e", "--thread", "main", "--mode", "hybrid",
        ])
        .arg(root)
        .output()
        .unwrap();
    assert!(init.status.success());

    let agents_md = fs::read_to_string(root.join("AGENTS.md")).unwrap();
    assert!(agents_md.contains("Never self-referee"));
    assert!(agents_md.contains("autocrank context"));

    assert!(
        run_ac(root, &["new-claim", "main", "Cheeger base lemma"])
            .status
            .success()
    );
    assert!(
        run_ac(root, &["new-claim", "main", "Logarithmic mixing time"])
            .status
            .success()
    );
    assert!(
        run_ac(
            root,
            &[
                "convention",
                "add",
                "main",
                "laplacian",
                "--symbol",
                "$\\mathcal{L}_G$",
                "--def",
                "Normalized graph Laplacian",
                "--macro",
                "\\cL=\\mathcal{L}"
            ]
        )
        .status
        .success()
    );
    let conv_list =
        String::from_utf8_lossy(&run_ac(root, &["convention", "list", "main"]).stdout).to_string();
    assert!(conv_list.contains("laplacian") && conv_list.contains("\\cL -> \\mathcal{L}"));

    let pdf = root.join("paper.pdf");
    fs::write(&pdf, b"%PDF-1.4\nscan\n").unwrap();
    assert!(
        run_ac(
            root,
            &[
                "source",
                "add",
                pdf.to_str().unwrap(),
                "--id",
                "bg-2008",
                "--citation",
                "Bourgain-Gamburd (2008)"
            ]
        )
        .status
        .success()
    );

    let mut ex_child = ac_cmd(root)
        .args([
            "source",
            "add-excerpt",
            "bg-2008",
            "Theorem 1",
            "--page",
            "3",
            "--stdin",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    ex_child
        .stdin
        .take()
        .unwrap()
        .write_all(b"Uniform spectral gap $\\lambda_1 \\ge c > 0$ for $SL_2(F_p)$.\n")
        .unwrap();
    let ex_out = ex_child.wait_with_output().unwrap();
    assert!(ex_out.status.success());

    assert!(
        run_ac(
            root,
            &[
                "link",
                "main",
                "logarithmic-mixing-time",
                "--dep",
                "cheeger-base-lemma",
                "--source",
                "bg-2008#theorem-1",
                "--conv",
                "laplacian"
            ]
        )
        .status
        .success()
    );

    let mix_path = root.join("threads/main/cards/logarithmic-mixing-time.md");
    let mix_raw = fs::read_to_string(&mix_path).unwrap();
    fs::write(
        &mix_path,
        format!("{mix_raw}\n- ? Why does the factor of 1/2 appear for lazy walks?\n"),
    )
    .unwrap();

    let ctx_thread =
        String::from_utf8_lossy(&run_ac(root, &["context", "main"]).stdout).to_string();
    assert!(ctx_thread.contains("## Active Cards"));
    assert!(ctx_thread.contains("## Open Questions"));
    assert!(ctx_thread.contains("factor of 1/2"));
    assert!(ctx_thread.contains("## Conventions"));

    let ctx_claim =
        String::from_utf8_lossy(&run_ac(root, &["context", "main", "mixing time"]).stdout)
            .to_string();
    assert!(ctx_claim.contains("Target Card: `main/logarithmic-mixing-time`"));
    assert!(ctx_claim.contains("cheeger-base-lemma"));
    assert!(ctx_claim.contains("Uniform spectral gap"));
    assert!(ctx_claim.contains("Normalized graph Laplacian"));

    assert!(
        run_ac(
            root,
            &[
                "claim",
                "set-lifecycle",
                "main",
                "cheeger-base-lemma",
                "parked"
            ]
        )
        .status
        .success()
    );
    let ctx_after_park =
        String::from_utf8_lossy(&run_ac(root, &["context", "main"]).stdout).to_string();
    assert!(!ctx_after_park.contains("- `cheeger-base-lemma`"));

    assert!(
        run_ac(
            root,
            &[
                "link",
                "main",
                "logarithmic-mixing-time",
                "--dep",
                "cheeger-base-lemma",
                "--unlink"
            ]
        )
        .status
        .success()
    );
    let unlinked_md =
        fs::read_to_string(root.join("threads/main/cards/logarithmic-mixing-time.md")).unwrap();
    assert!(
        !unlinked_md.contains("cheeger-base-lemma"),
        "expected --unlink to remove cheeger-base-lemma dep:\n{unlinked_md}"
    );
}

#[test]
fn e2e_doctor_reports_workspace_and_driver_status() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let init = ac_raw_cmd(root)
        .args([
            "init", "--name", "cli-e2e", "--thread", "main", "--mode", "hybrid", "--no-nix",
            "--no-git",
        ])
        .arg(root)
        .output()
        .unwrap();
    assert!(init.status.success());

    let doc_out = run_ac(root, &["doctor"]);
    assert!(doc_out.status.success());
    let doc_txt = String::from_utf8_lossy(&doc_out.stdout);
    assert!(doc_txt.contains("== autocrank doctor =="));
    assert!(doc_txt.contains("Recommended drivers on this machine"));
    assert!(doc_txt.contains("Workspace `cli-e2e`"));
}
