#![allow(
    clippy::allow_attributes,
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    clippy::too_many_lines,
    reason = "integration test helpers and end-to-end scenarios"
)]

use sha2::{Digest, Sha256};
use std::fs;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use tempfile::tempdir;

const AGENT_ENV_VARS: &[&str] = &[
    "CLAUDECODE",
    "CLAUDE_CODE",
    "CLAUDE_CODE_ENTRYPOINT",
    "CODEX_CI",
    "CODEX_SANDBOX",
    "GEMINI_CLI",
    "ANTIGRAVITY_AGENT",
    "CURSOR_AGENT",
    "OPENCODE",
    "AUTOCRANK_COOK_WORKER",
];

fn bin_path() -> &'static str {
    env!("CARGO_BIN_EXE_autocrank")
}

/// Build an isolated `autocrank` command with scrubbed agent env vars and temp `HOME`/`XDG_CONFIG_HOME`.
fn ac_raw_cmd(root: &Path) -> Command {
    let mut cmd = Command::new(bin_path());
    cmd.env("HOME", root)
        .env("XDG_CONFIG_HOME", root.join(".xdg"))
        .env("GIT_AUTHOR_NAME", "autocrank-test")
        .env("GIT_AUTHOR_EMAIL", "test@autocrank.local")
        .env("GIT_COMMITTER_NAME", "autocrank-test")
        .env("GIT_COMMITTER_EMAIL", "test@autocrank.local");
    for var in AGENT_ENV_VARS {
        cmd.env_remove(var);
    }
    cmd
}

fn write_e2e_drivers(root: &Path, content: &str) {
    let dir = root.join(".xdg/autocrank");
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("drivers.toml"), content).unwrap();
}

fn ac_cmd(root: &Path) -> Command {
    let mut cmd = ac_raw_cmd(root);
    cmd.arg("--root").arg(root);
    cmd
}

fn run_ac(root: &Path, args: &[&str]) -> Output {
    ac_cmd(root)
        .args(args)
        .output()
        .expect("failed to execute autocrank binary")
}

fn run_ac_with_env(root: &Path, args: &[&str], extra_env: &[(&str, &str)]) -> Output {
    let mut cmd = ac_cmd(root);
    cmd.args(args);
    for (k, v) in extra_env {
        cmd.env(k, v);
    }
    cmd.output().expect("failed to execute autocrank binary")
}

fn git_stdout(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("HOME", dir)
        .env("GIT_AUTHOR_NAME", "autocrank-test")
        .env("GIT_AUTHOR_EMAIL", "test@autocrank.local")
        .env("GIT_COMMITTER_NAME", "autocrank-test")
        .env("GIT_COMMITTER_EMAIL", "test@autocrank.local")
        .output()
        .expect("failed to execute git");
    assert!(
        out.status.success(),
        "git {:?} failed:\nstdout: {}\nstderr: {}",
        args,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn run_git(dir: &Path, args: &[&str]) {
    let _ = git_stdout(dir, args);
}

#[cfg(unix)]
fn write_exec_script(path: &Path, body: &str) {
    fs::write(path, body).unwrap();
    use std::os::unix::fs::PermissionsExt;
    let mut perms = fs::metadata(path).unwrap().permissions();
    perms.set_mode(0o755);
    fs::set_permissions(path, perms).unwrap();
}

struct ChildGuard(Child);
impl Drop for ChildGuard {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn http_request(addr: &str, raw_req: &str) -> String {
    let mut stream = TcpStream::connect(addr).expect("failed to connect to autocrank server");
    stream
        .set_read_timeout(Some(std::time::Duration::from_secs(5)))
        .unwrap();
    stream.write_all(raw_req.as_bytes()).unwrap();
    let mut buf = String::new();
    stream.read_to_string(&mut buf).unwrap();
    buf
}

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
        "#!/bin/sh\ncat >/dev/null\ncat <<'EOF'\n```autocrank-verdict\nVERDICT: PASS\nCRITICAL_ERRORS:\n- none\nGAPS:\n- none\nUNUSED_HYPOTHESES:\n- none\nSUMMARY: All steps and hypotheses verified.\n```\nEOF\n",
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

#[cfg(unix)]
#[test]
fn e2e_manuscript_precheck_verify_and_staleness_workflow() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let init = ac_raw_cmd(root)
        .args([
            "init", "--name", "ms-e2e", "--thread", "main", "--mode", "informal",
        ])
        .arg(root)
        .output()
        .unwrap();
    assert!(init.status.success());

    let tex_path = root.join("threads/main/notes/paper.tex");
    fs::write(
        &tex_path,
        "\\documentclass{article}\n\\begin{document}\nThis standalone manuscript contains enough prose to exceed the length check, yet leaves [GAP: prove boundary case] unresolved.\n\\end{document}\n",
    )
    .unwrap();

    // Precheck fails on `[GAP: ...]` and verify blocks BEFORE touching nonexistent driver
    let pre_bad = run_ac(root, &["manuscript", "precheck", "main", "notes/paper.tex"]);
    assert!(!pre_bad.status.success());
    let ver_blocked = run_ac(
        root,
        &[
            "manuscript",
            "verify",
            "main",
            "notes/paper.tex",
            "--driver",
            "does-not-exist",
        ],
    );
    assert!(!ver_blocked.status.success());
    let st1 = String::from_utf8_lossy(
        &run_ac(root, &["manuscript", "status", "main", "notes/paper.tex"]).stdout,
    )
    .to_string();
    assert!(
        st1.contains("NEEDS_REVISION") && st1.contains("precheck:manuscript"),
        "unexpected status:\n{st1}"
    );

    // Clean standalone manuscript + mock drivers
    fs::write(
        &tex_path,
        "\\documentclass{article}\n\\begin{document}\n\\section{Main}\n\\label{sec:main}\nLet $G$ be a finite connected $d$-regular graph. By Section~\\ref{sec:main}, the normalized Laplacian is positive semidefinite and symmetric.\n\\end{document}\n",
    )
    .unwrap();
    let pre_ok = run_ac(root, &["manuscript", "precheck", "main", "notes/paper.tex"]);
    assert!(pre_ok.status.success());

    let mock_demote = root.join("ms-demote.sh");
    write_exec_script(
        &mock_demote,
        "#!/bin/sh\ncat >/dev/null\ncat <<'EOF'\n```autocrank-manuscript-verdict\nVERDICT: PASS\nMUST_FIX:\n- Section 1 omits the connectedness assumption in Theorem 1.\nIGNORABLE:\n- none\nSUMMARY: Mostly good.\n```\nEOF\n",
    );
    let mock_pass = root.join("ms-pass.sh");
    write_exec_script(
        &mock_pass,
        "#!/bin/sh\ncat >/dev/null\ncat <<'EOF'\n```autocrank-manuscript-verdict\nVERDICT: PASS\nMUST_FIX:\n- none\nIGNORABLE:\n- Minor wording tweak in Section 1.\nSUMMARY: Self-contained and logically sound.\n```\nEOF\n",
    );
    write_e2e_drivers(
        root,
        &format!(
            "[drivers.ms-demote]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n\n[drivers.ms-pass]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n",
            mock_demote.display(),
            mock_pass.display()
        ),
    );

    // Contradictory PASS with MUST_FIX demotes to NEEDS_REVISION and exits non-zero
    let v_dem = run_ac(
        root,
        &[
            "manuscript",
            "verify",
            "main",
            "notes/paper.tex",
            "--driver",
            "ms-demote",
        ],
    );
    assert!(!v_dem.status.success());

    // Clean PASS with IGNORABLE exits 0 and marks current
    let v_ok = run_ac(
        root,
        &[
            "manuscript",
            "verify",
            "main",
            "notes/paper.tex",
            "--driver",
            "ms-pass",
        ],
    );
    assert!(
        v_ok.status.success(),
        "ms verify failed: {}",
        String::from_utf8_lossy(&v_ok.stderr)
    );
    let st_cur = String::from_utf8_lossy(
        &run_ac(root, &["manuscript", "status", "main", "notes/paper.tex"]).stdout,
    )
    .to_string();
    assert!(
        st_cur.contains("PASS (current)"),
        "expected PASS (current), got:\n{st_cur}"
    );

    // Editing `.tex` marks the receipt STALE
    fs::write(
        &tex_path,
        "\\documentclass{article}\n\\begin{document}\n\\section{Main}\nEdited after verification.\n\\end{document}\n",
    )
    .unwrap();
    let st_stale = String::from_utf8_lossy(
        &run_ac(root, &["manuscript", "status", "main", "notes/paper.tex"]).stdout,
    )
    .to_string();
    assert!(
        st_stale.contains("STALE"),
        "expected STALE after edit, got:\n{st_stale}"
    );
}

#[cfg(unix)]
#[test]
fn e2e_cook_worktree_lifecycle_and_evidence_tamper_guard() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    let init = ac_raw_cmd(root)
        .args([
            "init", "--name", "cook-e2e", "--thread", "main", "--mode", "hybrid",
        ])
        .arg(root)
        .output()
        .unwrap();
    assert!(init.status.success());

    write_exec_script(
        &root.join("threads/main/checks/ok.sh"),
        "#!/bin/sh\necho 'check ok'\nexit 0\n",
    );
    fs::write(
        root.join("threads/main/cards/c1.md"),
        "+++\ntitle = \"Bounded trace lemma\"\n[[checks]]\nid = \"ok\"\nkind = \"falsification\"\npath = \"checks/ok.sh\"\nrunner = \"sh\"\n+++\n\n## Statement\n\nFor any symmetric matrix $A$ with eigenvalues in $[-1, 1]$, $\\operatorname{tr}(A^2) \\le n$.\n\n## Proof\n\nSince each eigenvalue $\\mu_i \\in [-1, 1]$, we have $\\mu_i^2 \\le 1$ and summing over $i = 1, \\dots, n$ yields $\\operatorname{tr}(A^2) = \\sum_{i=1}^n \\mu_i^2 \\le n$.\n\n## Notes\n\nReady for cook test.\n",
    )
    .unwrap();

    // Mock honest dev CLI (edits claim notes/proof cleanly), mock adversarial tamper CLI (commits to .evidence/), mock referee CLI
    let dev_ok = root.join("mock-dev-ok.sh");
    write_exec_script(
        &dev_ok,
        "#!/bin/sh\ncat >/dev/null\nprintf '\\nRefined in cook worktree.\\n' >> threads/main/cards/c1.md\n",
    );
    let dev_tamper = root.join("mock-dev-tamper.sh");
    write_exec_script(
        &dev_tamper,
        "#!/bin/sh\ncat >/dev/null\nmkdir -p .evidence/main\nprintf '{\"fake\":true}\\n' > .evidence/main/c1.json\ngit add -f .evidence/main/c1.json\ngit commit -m 'sneaky tamper'\n",
    );
    let ref_ok = root.join("mock-ref-ok.sh");
    write_exec_script(
        &ref_ok,
        "#!/bin/sh\ncat >/dev/null\ncat <<'EOF'\n```autocrank-verdict\nVERDICT: PASS\nCRITICAL_ERRORS:\n- none\nGAPS:\n- none\nUNUSED_HYPOTHESES:\n- none\nSUMMARY: Clean proof.\n```\nEOF\n",
    );
    write_e2e_drivers(
        root,
        &format!(
            "[drivers.dev-ok]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n\n[drivers.dev-tamper]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n\n[drivers.ref-ok]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n",
            dev_ok.display(),
            dev_tamper.display(),
            ref_ok.display()
        ),
    );

    run_git(root, &["init", "-b", "main"]);
    run_git(root, &["add", "-A"]);
    run_git(root, &["commit", "-m", "initial workspace"]);

    // 1. Honest bounded cook succeeds in an isolated git worktree
    let cook_ok = run_ac(
        root,
        &[
            "cook",
            "--thread",
            "main",
            "--claim",
            "c1",
            "--max-steps",
            "1",
            "--dev-driver",
            "dev-ok",
            "--referee-driver",
            "ref-ok",
        ],
    );
    assert!(
        cook_ok.status.success(),
        "honest cook failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&cook_ok.stdout),
        String::from_utf8_lossy(&cook_ok.stderr)
    );
    let branches = git_stdout(root, &["branch", "--list", "cook/*"]);
    assert!(
        branches.contains("cook/main/"),
        "expected cook/main/* branch, got:\n{branches}"
    );
    let cook_branch = branches
        .lines()
        .map(|l| l.trim().trim_start_matches(['*', '+']).trim())
        .find(|l| l.starts_with("cook/main/"))
        .expect("cook/main/* branch present");
    let cook_ev = git_stdout(
        root,
        &["show", &format!("{cook_branch}:.evidence/main/c1.json")],
    );
    assert!(
        cook_ev.contains("\"verdict\": \"PASS\""),
        "expected ref-ok PASS verdict committed on cook branch in 1 step, got:\n{cook_ev}"
    );

    // 2. Adversarial dev CLI tampering with `.evidence/` (even committed!) is caught and rejected
    let cook_tamper = run_ac(
        root,
        &[
            "cook",
            "--thread",
            "main",
            "--claim",
            "c1",
            "--max-steps",
            "1",
            "--dev-driver",
            "dev-tamper",
            "--referee-driver",
            "ref-ok",
        ],
    );
    assert!(
        !cook_tamper.status.success(),
        "tampering with .evidence/ must fail cook, stdout:\n{}",
        String::from_utf8_lossy(&cook_tamper.stdout)
    );
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&cook_tamper.stdout),
        String::from_utf8_lossy(&cook_tamper.stderr)
    );
    assert!(
        combined.contains(".evidence"),
        "expected .evidence tamper error message, got:\n{combined}"
    );
}

#[test]
fn e2e_live_server_ephemeral_port_and_readonly_smoke() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    let init = ac_raw_cmd(root)
        .args([
            "init", "--name", "srv-e2e", "--thread", "main", "--mode", "hybrid",
        ])
        .arg(root)
        .output()
        .unwrap();
    assert!(init.status.success());

    let state_dir = root.join(".test-state");
    let spawn_server = |read_only: bool| -> (ChildGuard, String) {
        let mut cmd = ac_cmd(root);
        cmd.env("AUTOCRANK_STATE_DIR", &state_dir)
            .args(["serve", "--host", "127.0.0.1", "--port", "0"])
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        if read_only {
            cmd.arg("--read-only");
        }
        let mut guard = ChildGuard(cmd.spawn().expect("failed to spawn autocrank serve"));
        let stdout = guard.0.stdout.take().unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            let res = reader.read_line(&mut line).map(|_| line);
            let _ = tx.send(res);
        });
        let line = rx
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("timed out waiting for autocrank serve listening URL")
            .expect("failed reading autocrank serve stdout");
        let addr = line
            .split("http://")
            .nth(1)
            .and_then(|s| s.split_whitespace().next())
            .expect("missing listening URL in autocrank serve stdout")
            .to_string();
        (guard, addr)
    };

    // 1. LocalEdit server on ephemeral port 0 serves board + ledger + library + vendored assets,
    //    and redirects legacy /t/main and /t/main/routes -> /t/main/graph
    let (_edit_guard, edit_addr) = spawn_server(false);
    for path in [
        "/t/main/graph",
        "/t/main/ledger",
        "/library",
        "/assets/katex.min.js",
    ] {
        let resp = http_request(
            &edit_addr,
            &format!("GET {path} HTTP/1.1\r\nHost: {edit_addr}\r\nConnection: close\r\n\r\n"),
        );
        assert!(
            resp.starts_with("HTTP/1.1 200 OK"),
            "GET {path} failed:\n{}",
            resp.lines().next().unwrap_or("")
        );
    }
    for legacy_path in ["/t/main", "/t/main/routes"] {
        let legacy = http_request(
            &edit_addr,
            &format!(
                "GET {legacy_path} HTTP/1.1\r\nHost: {edit_addr}\r\nConnection: close\r\n\r\n"
            ),
        );
        assert!(
            legacy.starts_with("HTTP/1.1 307 Temporary Redirect"),
            "GET {legacy_path} should redirect:\n{}",
            legacy.lines().next().unwrap_or("")
        );
    }

    // 2. ReadOnly server on ephemeral port 0 serves pages without write forms and omits POST routes
    let (_ro_guard, ro_addr) = spawn_server(true);
    let ok_resp = http_request(
        &ro_addr,
        &format!("GET /t/main/graph HTTP/1.1\r\nHost: {ro_addr}\r\nConnection: close\r\n\r\n"),
    );
    assert!(ok_resp.starts_with("HTTP/1.1 200 OK"));
    assert!(
        !ok_resp.contains("/cards/new") && !ok_resp.contains("name=\"csrf\""),
        "read-only GET /t/main/graph must omit write forms and CSRF tokens"
    );
    let post_resp = http_request(
        &ro_addr,
        &format!(
            "POST /t/main/cards/new HTTP/1.1\r\nHost: {ro_addr}\r\nContent-Type: application/x-www-form-urlencoded\r\nContent-Length: 14\r\nConnection: close\r\n\r\ncsrf=x&title=y"
        ),
    );
    assert!(
        post_resp.starts_with("HTTP/1.1 404") || post_resp.starts_with("HTTP/1.1 405"),
        "expected read-only router omission (404/405, not 403 CSRF), got: {}",
        post_resp.lines().next().unwrap_or("")
    );
}

#[test]
fn e2e_agent_cli_context_link_convention_lifecycle_excerpt_and_doctor() {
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

    // AGENTS.md enforces anti-self-refereeing and two-stage funnel
    let agents_md = fs::read_to_string(root.join("AGENTS.md")).unwrap();
    assert!(agents_md.contains("Never self-referee"));
    assert!(agents_md.contains("autocrank context"));

    // 1. Add claims, convention with macro, and excerpt via --stdin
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

    // 2. Link dep + source excerpt + convention via CLI (and verify unlink)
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

    // Append an open `?` question to ## Notes
    let mix_path = root.join("threads/main/cards/logarithmic-mixing-time.md");
    let mix_raw = fs::read_to_string(&mix_path).unwrap();
    fs::write(
        &mix_path,
        format!("{mix_raw}\n- ? Why does the factor of 1/2 appear for lazy walks?\n"),
    )
    .unwrap();

    // 3. Compact thread context + fuzzy title-substring claim context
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

    // 4. Lifecycle change hides parked claim from active context list; unlink removes dep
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

    // 5. Doctor runs cleanly and reports workspace driver status
    let doc_out = run_ac(root, &["doctor"]);
    assert!(doc_out.status.success());
    let doc_txt = String::from_utf8_lossy(&doc_out.stdout);
    assert!(doc_txt.contains("== autocrank doctor =="));
    assert!(doc_txt.contains("Recommended drivers on this machine"));
    assert!(doc_txt.contains("Workspace `cli-e2e`"));
}

#[cfg(unix)]
#[test]
fn e2e_cook_stagnation_circuit_breaker_stops_early() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    let init = ac_raw_cmd(root)
        .args([
            "init", "--name", "stag-e2e", "--thread", "main", "--mode", "hybrid",
        ])
        .arg(root)
        .output()
        .unwrap();
    assert!(init.status.success());

    write_exec_script(
        &root.join("threads/main/checks/ok.sh"),
        "#!/bin/sh\necho 'check ok'\nexit 0\n",
    );
    fs::write(
        root.join("threads/main/cards/c1.md"),
        "+++\ntitle = \"Stagnating lemma\"\n[[checks]]\nid = \"ok\"\nkind = \"falsification\"\npath = \"checks/ok.sh\"\nrunner = \"sh\"\n+++\n\n## Statement\n\nFor every integer $n \\ge 1$, the sequence $a_n = n^2 + 1$ is strictly positive.\n\n## Proof\n\nSince $n^2 \\ge 0$ for every integer $n \\ge 1$, adding $1$ gives $a_n = n^2 + 1 \\ge 1 > 0$.\n",
    )
    .unwrap();

    // No-op dev driver + always-GAP referee: step 1 and step 2 produce identical hash + GAP
    let dev_noop = root.join("mock-dev-noop.sh");
    write_exec_script(&dev_noop, "#!/bin/sh\ncat >/dev/null\nexit 0\n");
    let ref_gap = root.join("mock-ref-gap.sh");
    write_exec_script(
        &ref_gap,
        "#!/bin/sh\ncat >/dev/null\ncat <<'EOF'\n```autocrank-verdict\nVERDICT: GAP\nCRITICAL_ERRORS:\n- none\nGAPS:\n- Missing justification for edge case.\nUNUSED_HYPOTHESES:\n- none\nSUMMARY: Still has a gap.\n```\nEOF\n",
    );
    write_e2e_drivers(
        root,
        &format!(
            "[drivers.dev-noop]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n\n[drivers.ref-gap]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n",
            dev_noop.display(),
            ref_gap.display()
        ),
    );

    run_git(root, &["init", "-b", "main"]);
    run_git(root, &["add", "-A"]);
    run_git(root, &["commit", "-m", "init"]);

    let cook_out = run_ac(
        root,
        &[
            "cook",
            "--thread",
            "main",
            "--claim",
            "c1",
            "--max-steps",
            "4",
            "--dev-driver",
            "dev-noop",
            "--referee-driver",
            "ref-gap",
        ],
    );
    assert!(
        cook_out.status.success(),
        "cook failed:\n{}",
        String::from_utf8_lossy(&cook_out.stderr)
    );
    let stdout = String::from_utf8_lossy(&cook_out.stdout);
    assert!(
        stdout.contains("stagnation detected"),
        "expected stagnation circuit-breaker to fire, got:\n{stdout}"
    );
    assert!(
        !stdout.contains("step 4/4"),
        "circuit-breaker should stop before step 4/4, got:\n{stdout}"
    );
    assert_eq!(
        stdout.matches("invoking fresh-context referee").count(),
        1,
        "stagnant no-op develop step must not burn a second referee call:\n{stdout}"
    );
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
    let arr = next_json.as_array().unwrap();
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
    assert_eq!(arr2[0]["reason"], "broken");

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

#[cfg(unix)]
#[test]
fn e2e_cook_worker_env_guards_run_check_referee_and_excludes_stray_files() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    let init = ac_raw_cmd(root)
        .args([
            "init",
            "--name",
            "worker-e2e",
            "--thread",
            "main",
            "--mode",
            "hybrid",
        ])
        .arg(root)
        .output()
        .unwrap();
    assert!(init.status.success());

    write_exec_script(
        &root.join("threads/main/checks/ok.sh"),
        "#!/bin/sh\necho 'check ok'\nexit 0\n",
    );
    fs::write(
        root.join("threads/main/cards/c1.md"),
        "+++\ntitle = \"Worker isolation lemma\"\n[[checks]]\nid = \"ok\"\nkind = \"falsification\"\npath = \"checks/ok.sh\"\nrunner = \"sh\"\n+++\n\n## Statement\n\nFor any real numbers $a, b$, $(a - b)^2 \\ge 0$ implies $a^2 + b^2 \\ge 2ab$.\n\n## Proof\n\nExpanding $(a - b)^2 = a^2 - 2ab + b^2 \\ge 0$ and adding $2ab$ to both sides gives $a^2 + b^2 \\ge 2ab$.\n\n## Notes\n\nInitial draft.\n",
    )
    .unwrap();

    // 1. Direct CLI checks under AUTOCRANK_COOK_WORKER=1 never write `.evidence/`
    let ev_path = root.join(".evidence/main/c1.json");
    assert!(!ev_path.exists());

    let rc = run_ac_with_env(
        root,
        &["run-check", "main", "c1"],
        &[("AUTOCRANK_COOK_WORKER", "1")],
    );
    assert!(
        rc.status.success(),
        "dry-run run-check failed: {}",
        String::from_utf8_lossy(&rc.stderr)
    );
    let rc_out = String::from_utf8_lossy(&rc.stdout);
    assert!(
        rc_out.contains("[PASS] ok"),
        "expected [PASS] ok, got:\n{rc_out}"
    );
    assert!(
        rc_out.contains("dry-run"),
        "expected dry-run note in worker mode, got:\n{rc_out}"
    );
    assert!(
        !ev_path.exists(),
        "AUTOCRANK_COOK_WORKER=1 run-check must NOT write .evidence/"
    );

    let rrec = run_ac_with_env(
        root,
        &[
            "referee",
            "record",
            "main",
            "c1",
            "--verdict",
            "PASS",
            "--notes",
            "self",
        ],
        &[("AUTOCRANK_COOK_WORKER", "1")],
    );
    assert!(rrec.status.success());
    assert!(
        String::from_utf8_lossy(&rrec.stdout).contains("skipped `referee record`"),
        "expected skipped message, got:\n{}",
        String::from_utf8_lossy(&rrec.stdout)
    );
    assert!(
        !ev_path.exists(),
        "AUTOCRANK_COOK_WORKER=1 referee record must NOT write .evidence/"
    );

    let rrun = run_ac_with_env(
        root,
        &["referee", "run", "main", "c1"],
        &[("AUTOCRANK_COOK_WORKER", "1")],
    );
    assert!(rrun.status.success());
    assert!(
        String::from_utf8_lossy(&rrun.stdout).contains("skipped `referee run`"),
        "expected skipped message, got:\n{}",
        String::from_utf8_lossy(&rrun.stdout)
    );
    assert!(!ev_path.exists());

    // 1b. Non-"1" truthy value (`AUTOCRANK_COOK_WORKER=true`) gets the same dry-run/soft-skip
    //     handling AND centralized blocking across sync, recursive cook, manuscript verify,
    //     lock-statement, migrate-hashes, serve, and setup-harness while keeping `sync --status`
    //     read-only access intact.
    let rc_true = run_ac_with_env(
        root,
        &["run-check", "main", "c1"],
        &[("AUTOCRANK_COOK_WORKER", "true")],
    );
    assert!(rc_true.status.success());
    assert!(String::from_utf8_lossy(&rc_true.stdout).contains("dry-run"));
    assert!(
        !ev_path.exists(),
        "AUTOCRANK_COOK_WORKER=true run-check must NOT write .evidence/"
    );

    let rrec_true = run_ac_with_env(
        root,
        &[
            "referee",
            "record",
            "main",
            "c1",
            "--verdict",
            "PASS",
            "--notes",
            "self",
        ],
        &[("AUTOCRANK_COOK_WORKER", "true")],
    );
    assert!(rrec_true.status.success());
    assert!(String::from_utf8_lossy(&rrec_true.stdout).contains("skipped `referee record`"));
    assert!(!ev_path.exists());

    let rrun_true = run_ac_with_env(
        root,
        &["referee", "run", "main", "c1"],
        &[("AUTOCRANK_COOK_WORKER", "true")],
    );
    assert!(rrun_true.status.success());
    assert!(String::from_utf8_lossy(&rrun_true.stdout).contains("skipped `referee run`"));
    assert!(!ev_path.exists());

    let sync_status_ok = run_ac_with_env(
        root,
        &["sync", "--status"],
        &[("AUTOCRANK_COOK_WORKER", "true")],
    );
    assert!(
        sync_status_ok.status.success(),
        "read-only `sync --status` must stay allowed in worker mode: {}",
        String::from_utf8_lossy(&sync_status_ok.stderr)
    );

    for env_val in ["1", "true"] {
        for blocked_args in [
            &["sync"][..],
            &["sync", "--abort"][..],
            &["cook", "--thread", "main"][..],
            &["manuscript", "verify", "main", "notes/paper.tex"][..],
            &["lock-statement", "main", "c1"][..],
            &["migrate-hashes"][..],
            &["serve", "--port", "0"][..],
            &["setup-harness"][..],
        ] {
            let out = run_ac_with_env(root, blocked_args, &[("AUTOCRANK_COOK_WORKER", env_val)]);
            assert!(
                !out.status.success(),
                "expected {blocked_args:?} to fail under AUTOCRANK_COOK_WORKER={env_val}"
            );
            let err = String::from_utf8_lossy(&out.stderr);
            assert!(
                err.contains("AUTOCRANK_COOK_WORKER"),
                "expected AUTOCRANK_COOK_WORKER refusal for {blocked_args:?} (env={env_val}), got:\n{err}"
            );
        }
    }
    assert!(
        !ev_path.exists(),
        "blocked worker commands must not create .evidence/"
    );

    // 2. End-to-end `cook` where a worker simulates following interactive AGENTS.md
    //    (calls bare `autocrank run-check` & `autocrank referee record` from injected PATH,
    //    edits the card, and drops a stray `rewrite.py`). Cook must succeed, record clean
    //    harness evidence, and exclude `rewrite.py` from the branch commit.
    let dev_worker = root.join("mock-worker.sh");
    write_exec_script(
        &dev_worker,
        concat!(
            "#!/bin/sh\n",
            "set -e\n",
            "cat >/dev/null\n",
            "printf '\\nClarified step.\\n' >> threads/main/cards/c1.md\n",
            "printf 'print(\"temp helper\")\\n' > rewrite.py\n",
            "autocrank run-check main c1 >&2\n",
            "autocrank referee record main c1 --verdict PASS --notes 'attempted self-grade' >&2\n",
            "echo '{\"event\":\"result\",\"result\":{\"status\":\"SUCCESS\",\"response\":\"done\"}}'\n",
        ),
    );
    let ref_ok = root.join("mock-ref-ok.sh");
    write_exec_script(
        &ref_ok,
        "#!/bin/sh\ncat >/dev/null\ncat <<'EOF'\n```autocrank-verdict\nVERDICT: PASS\nPROOF_AUDIT: PASS\nCHECK_AUDIT: PASS\nEXCERPT_COVERAGE: N/A\nCRITICAL_ERRORS: none\nGAPS: none\nUNUSED_HYPOTHESES: none\nSUMMARY: Clean proof.\n```\nEOF\n",
    );
    write_e2e_drivers(
        root,
        &format!(
            "[drivers.dev-worker]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n\n[drivers.ref-ok]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n",
            dev_worker.display(),
            ref_ok.display()
        ),
    );

    run_git(root, &["init", "-b", "main"]);
    run_git(root, &["add", "-A"]);
    run_git(root, &["commit", "-m", "initial workspace"]);

    let cook = run_ac(
        root,
        &[
            "cook",
            "--thread",
            "main",
            "--claim",
            "c1",
            "--max-steps",
            "2",
            "--dev-driver",
            "dev-worker",
            "--referee-driver",
            "ref-ok",
        ],
    );
    let cook_out = String::from_utf8_lossy(&cook.stdout);
    let cook_err = String::from_utf8_lossy(&cook.stderr);
    assert!(
        cook.status.success(),
        "cook should succeed when worker invokes run-check/referee under worker env:\nstdout:\n{cook_out}\nstderr:\n{cook_err}"
    );
    assert!(
        cook_out.contains("left out-of-scope untracked file(s) unstaged: rewrite.py"),
        "expected stray unstaged warning in cook output:\n{cook_out}"
    );
    assert!(
        cook_out.contains("RefereedPass"),
        "expected target claim to reach RefereedPass:\n{cook_out}"
    );

    // Confirm `rewrite.py` was NEVER committed on the cook branch
    let branch_name = git_stdout(
        root,
        &["branch", "--list", "cook/*", "--format=%(refname:short)"],
    )
    .trim()
    .to_string();
    assert!(!branch_name.is_empty(), "expected a cook/* branch");
    let tree_files = git_stdout(root, &["ls-tree", "-r", "--name-only", &branch_name]);
    assert!(
        !tree_files.contains("rewrite.py"),
        "rewrite.py must never appear in cook branch tree:\n{tree_files}"
    );
    assert!(
        tree_files.contains(".evidence/main/c1.json"),
        "harness should have committed real evidence on cook branch:\n{tree_files}"
    );
}

#[cfg(unix)]
#[test]
fn e2e_cli_shims_claude_and_agy_referee_workflows() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    let init = run_ac(
        root,
        &[
            "init",
            "--name",
            "shim-demo",
            "--thread",
            "main",
            root.to_str().unwrap(),
        ],
    );
    assert!(
        init.status.success(),
        "init failed: {}",
        String::from_utf8_lossy(&init.stderr)
    );
    fs::write(
        root.join("threads/main/cards/c1.md"),
        "+++\ntitle = \"Demo claim\"\nlifecycle = \"active\"\ndeps = []\n+++\n\n## Statement\n\nFor every integer $n \\ge 1$, $n^2 \\ge n$.\n\n## Proof\n\nSince $n \\ge 1$, multiplying both sides by $n > 0$ gives $n^2 \\ge n$.\n",
    )
    .unwrap();

    let shim_dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join("cli-shims");
    let orig_path = std::env::var_os("PATH").unwrap_or_default();
    let mut path_entries = vec![shim_dir];
    path_entries.extend(std::env::split_paths(&orig_path));
    let shim_path = std::env::join_paths(path_entries).unwrap();
    let shim_log = root.join("shim.log");

    // 1. Run `autocrank referee run` via `claude-code` demo shim
    let claude_out = ac_cmd(root)
        .args([
            "referee",
            "run",
            "main",
            "c1",
            "--driver",
            "claude-code",
            "--model",
            "sonnet",
            "--effort",
            "high",
        ])
        .env("PATH", &shim_path)
        .env("AUTOCRANK_SHIM_LOG", &shim_log)
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("AUTOCRANK_SHIM_SCENARIO")
        .output()
        .expect("failed to run autocrank referee via claude-code shim");
    assert!(
        claude_out.status.success(),
        "claude-code shim referee run failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&claude_out.stdout),
        String::from_utf8_lossy(&claude_out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&claude_out.stdout).contains("PASS"),
        "expected PASS verdict from claude-code shim: {}",
        String::from_utf8_lossy(&claude_out.stdout)
    );

    // 2. Run `autocrank referee run` via `agy-cli` demo shim with baked-effort model slug
    let agy_out = ac_cmd(root)
        .args([
            "referee",
            "run",
            "main",
            "c1",
            "--driver",
            "agy-cli",
            "--model",
            "gemini-3.1-pro-high",
            "--effort",
            "high",
        ])
        .env("PATH", &shim_path)
        .env("AUTOCRANK_SHIM_LOG", &shim_log)
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("AUTOCRANK_SHIM_SCENARIO")
        .output()
        .expect("failed to run autocrank referee via agy-cli shim");
    assert!(
        agy_out.status.success(),
        "agy-cli shim referee run failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&agy_out.stdout),
        String::from_utf8_lossy(&agy_out.stderr)
    );
    assert!(
        String::from_utf8_lossy(&agy_out.stdout).contains("PASS"),
        "expected PASS verdict from agy-cli shim: {}",
        String::from_utf8_lossy(&agy_out.stdout)
    );

    // 3. Verify shim log captured exact wire/flag contracts & evidence/ledger receipts exist
    let log_txt = fs::read_to_string(&shim_log).unwrap();
    assert!(log_txt.contains("CLI=claude\n"));
    assert!(log_txt.contains("DISABLE_PROMPT_CACHING=1\n"));
    assert!(log_txt.contains("CLI=agy\n"));
    assert!(log_txt.contains("INPUT_FORMAT=stream-json\n"));
    assert!(log_txt.contains("OUTPUT_FORMAT=stream-json\n"));
    assert!(log_txt.contains("MODEL=gemini-3.1-pro-high\nHAS_EFFORT=0\n"));
    assert!(log_txt.contains("STDIN_NDJSON_OK=1\n"));

    let ev_txt = fs::read_to_string(root.join(".evidence/main/c1.json")).unwrap();
    assert!(
        ev_txt.contains("\"verdict\": \"PASS\""),
        "expected PASS verdict in evidence:\n{ev_txt}"
    );
    let ledger_runs: Vec<_> = fs::read_dir(root.join(".ledger/runs"))
        .unwrap()
        .filter_map(|e| e.ok())
        .collect();
    assert!(
        ledger_runs.len() >= 2,
        "expected >=2 run ledger entries from claude-code + agy-cli referee runs, found {}",
        ledger_runs.len()
    );

    // 4. `autocrank cook` against `claude-code` requires explicit one-time `--allow-unattended`
    // in non-TTY mode, then persists consent in `.autocrank/local.toml` and runs both shims.
    fs::write(
        root.join("threads/main/cards/c2.md"),
        "+++\ntitle = \"Demo claim 2\"\nlifecycle = \"active\"\ndeps = []\n+++\n\n## Statement\n\nFor every integer $n \\ge 1$, $n^2 \\ge n$.\n\n## Proof\n\nSince $n \\ge 1$, multiplying both sides by $n > 0$ gives $n^2 \\ge n$.\n",
    )
    .unwrap();
    run_git(root, &["config", "user.name", "Demo User"]);
    run_git(root, &["config", "user.email", "demo@example.com"]);
    run_git(root, &["add", "-A"]);
    run_git(root, &["commit", "-m", "add demo claims"]);
    let cook_blocked = ac_cmd(root)
        .args([
            "cook",
            "--thread",
            "main",
            "--claim",
            "c2",
            "--max-steps",
            "1",
            "--dev-driver",
            "claude-code",
            "--referee-driver",
            "agy-cli",
        ])
        .env("PATH", &shim_path)
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("AUTOCRANK_SHIM_SCENARIO")
        .output()
        .expect("failed to run autocrank cook without consent");
    assert!(
        !cook_blocked.status.success(),
        "cook with claude-code should fail cleanly before unattended consent is granted"
    );
    let blocked_err = String::from_utf8_lossy(&cook_blocked.stderr);
    assert!(
        blocked_err.contains("--allow-unattended")
            && blocked_err.contains("claude --dangerously-skip-permissions"),
        "expected clear consent error mentioning --allow-unattended and flag:\n{blocked_err}"
    );
    assert!(
        !root.join(".autocrank/local.toml").exists(),
        "refused cook run must not write .autocrank/local.toml"
    );

    let log_len_before_cook = fs::read_to_string(&shim_log).unwrap().len();
    let cook_allowed = ac_cmd(root)
        .args([
            "cook",
            "--thread",
            "main",
            "--claim",
            "c2",
            "--max-steps",
            "1",
            "--dev-driver",
            "claude-code",
            "--referee-driver",
            "agy-cli",
            "--allow-unattended",
        ])
        .env("PATH", &shim_path)
        .env("AUTOCRANK_SHIM_LOG", &shim_log)
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("AUTOCRANK_SHIM_SCENARIO")
        .output()
        .expect("failed to run autocrank cook with --allow-unattended");
    assert!(
        cook_allowed.status.success(),
        "cook with --allow-unattended failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&cook_allowed.stdout),
        String::from_utf8_lossy(&cook_allowed.stderr)
    );
    let cook_log_tail = &fs::read_to_string(&shim_log).unwrap()[log_len_before_cook..];
    assert!(
        cook_log_tail.contains("CLI=claude\n")
            && cook_log_tail.contains("--setting-sources user")
            && cook_log_tail.contains("AUTOCRANK_COOK_WORKER=1\n")
            && cook_log_tail.contains("CLI=agy\n"),
        "expected cook --max-steps 1 on Untested c2 to invoke BOTH hardened claude dev shim and agy referee shim:\n{cook_log_tail}"
    );
    assert!(
        !root.join(".autocrank/local.toml").exists(),
        "consent must persist outside the workspace tree"
    );
    let repos_dir = root.join(".xdg/autocrank/repos");
    let local_toml_path = fs::read_dir(&repos_dir)
        .unwrap()
        .flatten()
        .map(|e| e.path().join("local.toml"))
        .find(|p| p.is_file())
        .expect("expected out-of-repo local.toml under XDG_CONFIG_HOME/autocrank/repos/");
    let local_toml = fs::read_to_string(&local_toml_path).unwrap();
    assert!(
        local_toml.contains("allow_unattended_workers = true"),
        "expected persisted consent in out-of-repo local.toml:\n{local_toml}"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&local_toml_path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600, "out-of-repo local.toml must be 0o600");
    }
}

#[cfg(unix)]
#[test]
fn e2e_audit_dossier_markdown_json_and_strict_gates() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    let init = ac_raw_cmd(root)
        .args([
            "init",
            "--name",
            "audit-e2e",
            "--thread",
            "main",
            "--mode",
            "hybrid",
        ])
        .arg(root)
        .output()
        .unwrap();
    assert!(init.status.success());

    fs::create_dir_all(root.join("threads/main/checks")).unwrap();
    write_exec_script(
        &root.join("threads/main/checks/ok.sh"),
        "#!/bin/sh\nexit 0\n",
    );
    fs::write(
        root.join("threads/main/cards/c1.md"),
        "+++\ntitle = \"Main Theorem\"\n[[checks]]\nid = \"ok\"\nkind = \"falsification\"\npath = \"checks/ok.sh\"\nrunner = \"sh\"\n+++\n\n## Statement\n\nFor all integers $n \\ge 1$, $n^2 \\ge n$.\n\n## Proof\n\nSince $n \\ge 1$, multiplying by $n > 0$ gives $n^2 \\ge n$.\n",
    )
    .unwrap();
    run_git(root, &["init", "-b", "main"]);
    run_git(root, &["add", "-A"]);
    run_git(root, &["commit", "-m", "init"]);

    // 1. Default `audit` exits 0 even with open untested claim; `--strict` exits non-zero.
    let md_out = run_ac(root, &["audit"]);
    assert!(md_out.status.success());
    let md_txt = String::from_utf8_lossy(&md_out.stdout);
    assert!(md_txt.contains("# Audit Dossier: `audit-e2e` (all)"));
    assert!(md_txt.contains("Math Merkle root:"));
    assert!(md_txt.contains("## 0. Integrity & Open Blockers"));
    assert!(!md_txt.contains(&root.display().to_string()));

    let strict_fail = run_ac(root, &["audit", "main", "--strict"]);
    assert!(!strict_fail.status.success());

    let unknown_thread = run_ac(root, &["audit", "--thread", "nope"]);
    assert!(!unknown_thread.status.success());

    // 2. Run bound check + verify `driver:` reviewer prefix is rejected on manual `referee record`
    assert!(run_ac(root, &["run-check", "main", "c1"]).status.success());
    let rec_forged = run_ac(
        root,
        &[
            "referee",
            "record",
            "main",
            "c1",
            "--verdict",
            "PASS",
            "--reviewer",
            "driver:claude-code",
            "--notes",
            "Verified.",
        ],
    );
    assert!(
        !rec_forged.status.success()
            && String::from_utf8_lossy(&rec_forged.stderr).contains("driver:"),
        "manual referee record must reject reserved `driver:` prefix"
    );
    let rec = run_ac(
        root,
        &[
            "referee",
            "record",
            "main",
            "c1",
            "--verdict",
            "PASS",
            "--reviewer",
            "manual-referee",
            "--notes",
            "Verified.",
        ],
    );
    assert!(
        rec.status.success(),
        "referee record failed: {}",
        String::from_utf8_lossy(&rec.stderr)
    );
    let json_strict_ok = run_ac(root, &["audit", "--thread", "main", "--json", "--strict"]);
    assert!(
        json_strict_ok.status.success(),
        "expected audit --strict exit 0 on clean refereed card:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&json_strict_ok.stdout),
        String::from_utf8_lossy(&json_strict_ok.stderr)
    );
    let parsed: serde_json::Value =
        serde_json::from_slice(&json_strict_ok.stdout).expect("valid audit JSON");
    assert_eq!(parsed["strict_failed"], false);
    assert_eq!(parsed["counts"]["total_active_claims"], 1);
    assert_eq!(parsed["counts"]["tier_4_clean_refereed_pass"], 1);
    assert_eq!(
        parsed["git"]["dirty"], true,
        "uncommitted .evidence/ must trigger dirty"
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
    assert_eq!(main_ex_row["blast_radius"], 1);
    let affected: Vec<&str> = main_ex_row["affected_cards"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(
        affected.contains(&"main/downstream-consumer"),
        "downstream card citing suspect excerpt must be in blast radius: {affected:?}"
    );
    assert!(
        !affected.contains(&"main/audit-main"),
        "audit card must NOT be in blast radius of its own audited_excerpt: {affected:?}"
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
fn e2e_non_arxiv_library_sources_transcript_and_locators() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    let init = ac_raw_cmd(root)
        .args([
            "init",
            "--name",
            "nonarxiv-e2e",
            "--thread",
            "main",
            "--mode",
            "informal",
        ])
        .arg(root)
        .output()
        .unwrap();
    assert!(init.status.success());

    // 1. Add manual book reference via unified `source add`
    let add_book = run_ac(
        root,
        &[
            "source",
            "add",
            "--kind",
            "book",
            "--id",
            "hartshorne",
            "--citation",
            "R. Hartshorne, Algebraic Geometry, Springer (1977)",
            "--doi",
            "10.1007/978-1-4757-3849-0",
        ],
    );
    assert!(
        add_book.status.success(),
        "source add book failed:\n{}",
        String::from_utf8_lossy(&add_book.stderr)
    );

    // 2. Import a local .bib file via `source add refs.bib`
    let bib_path = root.join("refs.bib");
    fs::write(
        &bib_path,
        "@article{Serre1955,\n  author = {Serre, Jean-Pierre},\n  title = {Faisceaux alg{\\'e}briques coh{\\'e}rents},\n  journal = {Ann. of Math.},\n  year = {1955}\n}\n",
    )
    .unwrap();
    let add_bib = run_ac(root, &["source", "add", bib_path.to_str().unwrap()]);
    assert!(
        add_bib.status.success(),
        "source add .bib failed:\n{}",
        String::from_utf8_lossy(&add_bib.stderr)
    );

    // 3. Add grouped Stacks / Kerodon / Mathlib references
    for target in [
        "stacks:004Z",
        "kerodon:0003",
        "mathlib:Mathlib.Data.Nat.Prime#Nat.prime_def_lt",
    ] {
        let out = run_ac(root, &["source", "add", target]);
        assert!(
            out.status.success(),
            "source add {target} failed:\n{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // 4. Reject non-PDF slide deck with concrete guidance
    let pptx = root.join("talk.pptx");
    fs::write(&pptx, b"PK\x03\x04slide deck").unwrap();
    let bad_pptx = run_ac(root, &["source", "add", pptx.to_str().unwrap()]);
    assert!(!bad_pptx.status.success());
    let bad_err = String::from_utf8_lossy(&bad_pptx.stderr);
    assert!(
        bad_err.contains(".pptx")
            && bad_err.contains("soffice")
            && bad_err.contains("attach-transcript"),
        "expected conversion/transcript guidance, got:\n{bad_err}"
    );

    // 5. Add a local PDF with `--scanned` override -> sets scanned_pdf provenance
    let scan_pdf = root.join("scan.pdf");
    fs::write(&scan_pdf, b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\n%%EOF\n").unwrap();
    let add_scan = run_ac(
        root,
        &[
            "source",
            "add",
            scan_pdf.to_str().unwrap(),
            "--scanned",
            "--id",
            "scan1",
            "--citation",
            "Handwritten Seminar Notes (2025)",
        ],
    );
    assert!(
        add_scan.status.success(),
        "source add --scanned failed:\n{}",
        String::from_utf8_lossy(&add_scan.stderr)
    );
    let idx_raw = fs::read_to_string(root.join("library/index.toml")).unwrap();
    assert!(idx_raw.contains("provenance = \"scanned_pdf\""));

    // 6. Attach tracked transcript + search finds Tier 3 transcript hit
    let tr_file = root.join("notes_tr.md");
    fs::write(
        &tr_file,
        "=== SLIDE 7 ===\nCohomology vanishes on affine Noetherian schemes.\n",
    )
    .unwrap();
    let att_tr = run_ac(
        root,
        &[
            "source",
            "attach-transcript",
            "hartshorne",
            tr_file.to_str().unwrap(),
        ],
    );
    assert!(
        att_tr.status.success(),
        "attach-transcript failed:\n{}",
        String::from_utf8_lossy(&att_tr.stderr)
    );
    let srch = run_ac(root, &["source", "search", "affine Noetherian"]);
    assert!(srch.status.success());
    let srch_out = String::from_utf8_lossy(&srch.stdout);
    assert!(
        srch_out.contains("[transcript]") && srch_out.contains("slide 7"),
        "expected transcript hit in source search:\n{srch_out}"
    );

    // 7. Add excerpt with arbitrary `--locator`
    let mut ex_child = ac_cmd(root)
        .args([
            "source",
            "add-excerpt",
            "hartshorne",
            "Theorem II.5.1",
            "--locator",
            "§II.5, p. 112",
            "--stdin",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    ex_child
        .stdin
        .take()
        .unwrap()
        .write_all(b"Coherent sheaves on affine schemes.\n")
        .unwrap();
    let ex_out = ex_child.wait_with_output().unwrap();
    assert!(
        ex_out.status.success(),
        "add-excerpt --locator failed:\n{}",
        String::from_utf8_lossy(&ex_out.stderr)
    );
    let ex_md =
        fs::read_to_string(root.join("library/excerpts/hartshorne/theorem-ii-5-1.md")).unwrap();
    assert!(ex_md.contains("locator = \"§II.5, p. 112\""));

    // 8. `source fetch` cleanly skips non-PDF external_ref sources without failing
    let fetch = run_ac(root, &["source", "fetch"]);
    assert!(
        fetch.status.success(),
        "source fetch failed on non-PDF sources:\n{}",
        String::from_utf8_lossy(&fetch.stderr)
    );
}

#[test]
fn e2e_next_for_cone_priority_and_source_edit_cli() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let init = ac_raw_cmd(root)
        .args([
            "init", "--name", "e2e-cone", "--thread", "main", "--mode", "informal", "--no-nix",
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

    // Add a second thread + a book source + 3 cards (cross-thread cone + off-cone card)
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
        "+++\ntitle = \"Unrelated High\"\npriority = \"high\"\n+++\n\n## Statement\n\nOff cone.\n\n## Proof\n\nTODO.\n",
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
    let arr = parsed.as_array().unwrap();
    assert_eq!(arr.len(), 1, "expected only main/leaf in cone: {parsed}");
    assert_eq!(arr[0]["thread"], "main");
    assert_eq!(arr[0]["card"], "leaf");
    assert_eq!(arr[0]["priority"], "high");

    // 3. Record a referee receipt on `main/leaf`, then test `source edit` blast-radius guard
    let rc = run_ac(
        root,
        &[
            "referee",
            "record",
            "main",
            "leaf",
            "--verdict",
            "PASS",
            "--reviewer",
            "e2e-ref",
            "--notes",
            "Verified.",
        ],
    );
    assert!(
        rc.status.success(),
        "referee record failed:\n{}",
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
fn e2e_cli_unknown_filters_dedup_check_errors_bib_transcript_and_fetch_exit() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();

    let init = ac_raw_cmd(root)
        .args([
            "init",
            "--name",
            "cli-check",
            "--thread",
            "t1",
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
    assert!(
        run_ac(root, &["new-thread", "Thread Two", "--slug", "t2"])
            .status
            .success()
    );

    // 1. Unknown `--thread` on check/status/digest and unknown `--source` on `source search` exit non-zero.
    for argv in [
        &["check", "--thread", "nonexistent"][..],
        &["status", "--thread", "nonexistent"][..],
        &["digest", "--thread", "nonexistent"][..],
    ] {
        let out = run_ac(root, argv);
        assert!(
            !out.status.success(),
            "{argv:?} must fail on unknown thread"
        );
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("unknown thread `nonexistent`"),
            "expected unknown thread message for {argv:?}, got: {stderr}"
        );
    }
    let bad_src_search = run_ac(
        root,
        &["source", "search", "foo", "--source", "nonexistent"],
    );
    assert!(!bad_src_search.status.success());
    assert!(
        String::from_utf8_lossy(&bad_src_search.stderr).contains("unknown source `nonexistent`")
    );

    // 2. Multi-thread workspace with 1 broken root `conventions.toml` reports 1 error (not N+1).
    fs::write(root.join("conventions.toml"), "[symbols\nBROKEN = = =\n").unwrap();
    let chk_global = run_ac(root, &["check"]);
    assert!(!chk_global.status.success());
    let stderr_global = String::from_utf8_lossy(&chk_global.stderr);
    assert!(
        stderr_global.contains("check failed with 1 structural error(s)"),
        "global parse error must not multiply per thread, got:\n{stderr_global}"
    );
    fs::remove_file(root.join("conventions.toml")).unwrap();

    // 3. 2-card dependency cycle reports each cyclic card once (not double-counted).
    fs::write(
        root.join("threads/t1/cards/a.md"),
        "+++\ntitle = \"A\"\ndeps = [\"b\"]\n+++\n\n## Statement\nA.\n\n## Proof\nBy B.\n",
    )
    .unwrap();
    fs::write(
        root.join("threads/t1/cards/b.md"),
        "+++\ntitle = \"B\"\ndeps = [\"a\"]\n+++\n\n## Statement\nB.\n\n## Proof\nBy A.\n",
    )
    .unwrap();
    let chk_cyc = run_ac(root, &["check"]);
    assert!(!chk_cyc.status.success());
    let stderr_cyc = String::from_utf8_lossy(&chk_cyc.stderr);
    assert!(
        stderr_cyc.contains("check failed with 2 structural error(s)"),
        "2-card cycle must report 2 errors (not 4), got:\n{stderr_cyc}"
    );
    fs::remove_file(root.join("threads/t1/cards/a.md")).unwrap();
    fs::remove_file(root.join("threads/t1/cards/b.md")).unwrap();

    // 4. Multi-entry `.bib` with `--transcript` fails before importing.
    let bib = root.join("multi.bib");
    let tr = root.join("tr.md");
    fs::write(
        &bib,
        "@article{a1, author={A}, title={One}, year={2020}}\n@article{a2, author={B}, title={Two}, year={2021}}\n",
    )
    .unwrap();
    fs::write(&tr, "# Transcript\n").unwrap();
    let bib_out = run_ac(
        root,
        &[
            "source",
            "add",
            bib.to_str().unwrap(),
            "--transcript",
            tr.to_str().unwrap(),
        ],
    );
    assert!(!bib_out.status.success());
    assert!(
        String::from_utf8_lossy(&bib_out.stderr).contains("single-entry `.bib`"),
        "got: {}",
        String::from_utf8_lossy(&bib_out.stderr)
    );
    assert!(
        !root.join("library/index.toml").exists()
            || !fs::read_to_string(root.join("library/index.toml"))
                .unwrap()
                .contains("a1"),
        "multi-entry .bib rejection must not import partial entries"
    );

    // 5. `source fetch` exits non-zero when a remote PDF download fails (blocked loopback URL, offline).
    fs::create_dir_all(root.join("library")).unwrap();
    fs::write(
        root.join("library/index.toml"),
        "[sources.bad-dl]\ncitation = \"Bad DL\"\nprovenance = \"local_pdf\"\nkind = \"pdf\"\npdf_url = \"https://127.0.0.1:1/paper.pdf\"\npdf_blob = \"blobs/bad-dl.pdf\"\n",
    )
    .unwrap();
    let fetch_out = run_ac(root, &["source", "fetch"]);
    assert!(
        !fetch_out.status.success(),
        "source fetch must exit non-zero on download failure"
    );
    assert!(
        String::from_utf8_lossy(&fetch_out.stderr).contains("1 source download(s) failed"),
        "got: {}",
        String::from_utf8_lossy(&fetch_out.stderr)
    );

    // 6. 0-thread workspace with broken `library/index.toml` fails `autocrank check`.
    fs::remove_dir_all(root.join("threads/t1")).unwrap();
    fs::remove_dir_all(root.join("threads/t2")).unwrap();
    fs::write(root.join("library/index.toml"), "[sources\nBROKEN = = =\n").unwrap();
    let chk_zero = run_ac(root, &["check"]);
    assert!(
        !chk_zero.status.success(),
        "0-thread workspace with broken library/index.toml must fail check"
    );
}

#[cfg(unix)]
#[test]
fn e2e_cli_export_digest_harness_source_compile_sync_and_cook_merge() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().join("ws");
    let bare = tmp.path().join("origin.git");
    fs::create_dir_all(&root).unwrap();
    fs::create_dir_all(&bare).unwrap();

    run_git(&bare, &["init", "--bare", "-b", "main"]);

    let init = ac_raw_cmd(&root)
        .args([
            "init",
            "--name",
            "cli-smoke",
            "--thread",
            "main",
            "--mode",
            "informal",
            "--no-nix",
        ])
        .arg(&root)
        .output()
        .unwrap();
    assert!(
        init.status.success(),
        "init failed:\n{}",
        String::from_utf8_lossy(&init.stderr)
    );

    fs::write(
        root.join("threads/main/cards/c1.md"),
        "+++\ntitle = \"Smoke Lemma\"\n+++\n\n## Statement\n\nFor every integer $n \\ge 1$, $n^2 \\ge n$.\n\n## Proof\n\nSince $n \\ge 1$, multiplying by $n > 0$ gives $n^2 \\ge n$.\n",
    )
    .unwrap();

    // Wire local bare origin and push initial main commit.
    run_git(&root, &["config", "user.name", "autocrank-test"]);
    run_git(&root, &["config", "user.email", "test@autocrank.local"]);
    run_git(&root, &["remote", "add", "origin", bare.to_str().unwrap()]);
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "-m", "initial workspace"]);
    run_git(&root, &["push", "-u", "origin", "main"]);

    // 1. `export --out` produces a valid static offline bundle.
    let export_dir = tmp.path().join("site");
    let exp = run_ac(&root, &["export", "--out", export_dir.to_str().unwrap()]);
    assert!(
        exp.status.success(),
        "export failed:\n{}",
        String::from_utf8_lossy(&exp.stderr)
    );
    assert!(
        String::from_utf8_lossy(&exp.stdout).contains("Exported static bundle"),
        "unexpected export output: {}",
        String::from_utf8_lossy(&exp.stdout)
    );
    assert!(export_dir.join("index.html").is_file());
    assert!(export_dir.join("t/main/c/c1/index.html").is_file());

    // 2. `digest` renders workspace/thread Markdown summary.
    let dig = run_ac(&root, &["digest", "--thread", "main"]);
    assert!(
        dig.status.success(),
        "digest failed:\n{}",
        String::from_utf8_lossy(&dig.stderr)
    );
    let dig_txt = String::from_utf8_lossy(&dig.stdout);
    assert!(
        dig_txt.contains("Smoke Lemma"),
        "expected card title in digest:\n{dig_txt}"
    );

    // 3. `setup-harness --force` scaffolds agent instructions, skills, and hooks.
    let harness = run_ac(&root, &["setup-harness", "--force"]);
    assert!(
        harness.status.success(),
        "setup-harness failed:\n{}",
        String::from_utf8_lossy(&harness.stderr)
    );
    assert!(root.join("AGENTS.md").is_file());
    assert!(root.join(".claude/settings.json").is_file());
    assert!(root.join(".agents/hooks.json").is_file());

    // 4. `hook claude-pre-edit` & `hook claude-pre-bash` enforce `.evidence/` guard.
    let run_hook = |event: &str, payload: &str| {
        let mut child = ac_cmd(&root)
            .args(["hook", event])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all(payload.as_bytes())
            .unwrap();
        child.wait_with_output().unwrap()
    };
    let pre_edit_block = run_hook(
        "claude-pre-edit",
        &serde_json::json!({
            "cwd": root.display().to_string(),
            "tool_input": { "file_path": root.join(".evidence/main/c1.json").display().to_string() }
        })
        .to_string(),
    );
    assert_eq!(pre_edit_block.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&pre_edit_block.stderr).contains(".evidence/"));

    let pre_edit_ok = run_hook(
        "claude-pre-edit",
        &serde_json::json!({
            "cwd": root.display().to_string(),
            "tool_input": { "file_path": root.join("threads/main/cards/c1.md").display().to_string() }
        })
        .to_string(),
    );
    assert!(pre_edit_ok.status.success());

    let pre_bash_block = run_hook(
        "claude-pre-bash",
        &serde_json::json!({
            "tool_input": { "command": "rm -rf .evidence" }
        })
        .to_string(),
    );
    assert_eq!(pre_bash_block.status.code(), Some(2));

    // 5. `source list` + `source attach` bind a local PDF blob to a registered reference.
    assert!(
        run_ac(
            &root,
            &[
                "source",
                "add",
                "--id",
                "ref1",
                "--kind",
                "paper",
                "--citation",
                "Reference One (2025)",
            ],
        )
        .status
        .success()
    );
    let src_list = run_ac(&root, &["source", "list"]);
    assert!(src_list.status.success());
    assert!(String::from_utf8_lossy(&src_list.stdout).contains("ref1"));

    let local_pdf = tmp.path().join("ref1.pdf");
    fs::write(&local_pdf, b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\n%%EOF\n").unwrap();
    let attach = run_ac(
        &root,
        &["source", "attach", "ref1", local_pdf.to_str().unwrap()],
    );
    assert!(
        attach.status.success(),
        "source attach failed:\n{}",
        String::from_utf8_lossy(&attach.stderr)
    );
    assert!(String::from_utf8_lossy(&attach.stdout).contains("Attached `ref1`"));
    assert!(root.join("library/blobs/ref1.pdf").is_file());

    // 6. `compile-pdf` runs the configured PDF compiler and verifies output PDF creation.
    let stub_pdf_compiler = tmp.path().join("stub-pdflatex.sh");
    write_exec_script(
        &stub_pdf_compiler,
        "#!/bin/sh\nset -e\nout=\"$(basename \"$1\" .tex).pdf\"\nprintf '%%PDF-1.4\\n%%%%EOF\\n' > \"$out\"\n",
    );
    let thread_toml_path = root.join("threads/main/thread.toml");
    let orig_thread_toml = fs::read_to_string(&thread_toml_path).unwrap();
    let updated_thread_toml = format!(
        "pdf_compiler = [\"{}\"]\n{}",
        stub_pdf_compiler.display(),
        orig_thread_toml
    );
    fs::write(&thread_toml_path, updated_thread_toml).unwrap();
    fs::create_dir_all(root.join("threads/main/notes")).unwrap();
    fs::write(
        root.join("threads/main/notes/draft.tex"),
        "\\documentclass{article}\n\\begin{document}\nHello.\n\\end{document}\n",
    )
    .unwrap();
    // Untrusted custom pdf_compiler is blocked before `autocrank trust approve`.
    let blocked = run_ac(&root, &["compile-pdf", "main", "notes/draft.tex"]);
    assert!(
        !blocked.status.success()
            && String::from_utf8_lossy(&blocked.stderr).contains("untrusted custom pdf_compiler"),
        "expected untrusted pdf_compiler refusal, got:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&blocked.stdout),
        String::from_utf8_lossy(&blocked.stderr)
    );
    let approved = run_ac(&root, &["trust", "approve"]);
    assert!(
        approved.status.success(),
        "trust approve failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&approved.stdout),
        String::from_utf8_lossy(&approved.stderr)
    );
    let compiled = run_ac(&root, &["compile-pdf", "main", "notes/draft.tex"]);
    assert!(
        compiled.status.success(),
        "compile-pdf failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&compiled.stdout),
        String::from_utf8_lossy(&compiled.stderr)
    );
    assert!(root.join("threads/main/notes/draft.pdf").is_file());

    // 7. `sync --status` and `sync --no-fetch-sources` sync cleanly against the bare origin.
    let sync_status = run_ac(&root, &["sync", "--status"]);
    assert!(sync_status.status.success());
    assert!(String::from_utf8_lossy(&sync_status.stdout).contains("Branch: main"));

    let sync_run = run_ac(&root, &["sync", "--no-fetch-sources"]);
    assert!(
        sync_run.status.success(),
        "sync failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&sync_run.stdout),
        String::from_utf8_lossy(&sync_run.stderr)
    );
    let local_head = git_stdout(&root, &["rev-parse", "HEAD"]);
    let remote_head = git_stdout(&bare, &["rev-parse", "refs/heads/main"]);
    assert_eq!(local_head.trim(), remote_head.trim());

    // 8. `cook diff --stat` and `cook merge` inspect and land a cooked branch cleanly.
    run_git(&root, &["checkout", "-b", "cook/main/smoke"]);
    fs::write(
        root.join("threads/main/cards/c1.md"),
        "+++\ntitle = \"Smoke Lemma\"\n+++\n\n## Statement\n\nFor every integer $n \\ge 1$, $n^2 \\ge n$.\n\n## Proof\n\nSince $n \\ge 1$, multiplying by $n > 0$ gives $n^2 \\ge n$. QED from cook branch.\n",
    )
    .unwrap();
    run_git(&root, &["add", "threads/main/cards/c1.md"]);
    run_git(&root, &["commit", "-m", "cook proof refinement"]);
    run_git(&root, &["checkout", "main"]);

    let cook_diff = run_ac(&root, &["cook", "diff", "cook/main/smoke", "--stat"]);
    assert!(
        cook_diff.status.success(),
        "cook diff failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&cook_diff.stdout),
        String::from_utf8_lossy(&cook_diff.stderr)
    );
    let diff_out = String::from_utf8_lossy(&cook_diff.stdout);
    assert!(
        diff_out.contains("main/c1"),
        "expected touched card in cook diff output:\n{diff_out}"
    );

    let cook_merge = run_ac(&root, &["cook", "merge", "cook/main/smoke"]);
    assert!(
        cook_merge.status.success(),
        "cook merge failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&cook_merge.stdout),
        String::from_utf8_lossy(&cook_merge.stderr)
    );
    let merged_card = fs::read_to_string(root.join("threads/main/cards/c1.md")).unwrap();
    assert!(merged_card.contains("QED from cook branch."));
    let branch_gone = Command::new("git")
        .args(["rev-parse", "--verify", "refs/heads/cook/main/smoke"])
        .current_dir(&root)
        .output()
        .unwrap();
    assert!(
        !branch_gone.status.success(),
        "cook merge should delete the merged cook branch by default"
    );
}

#[test]
fn e2e_serve_lifecycle_background_replace_restart_stop_upgrade_and_init_hints() {
    let dir = tempdir().unwrap();
    let ws_a = dir.path().join("ws-a");
    let ws_b = dir.path().join("ws-b");
    let state_dir = dir.path().join("state");

    // 1. Initialize two workspaces and verify re-running `init` prints actionable open/refresh hints.
    for (ws, name) in [(&ws_a, "ws-a"), (&ws_b, "ws-b")] {
        let init = ac_raw_cmd(dir.path())
            .args(["init", "--no-nix", "--no-git", "--name", name])
            .arg(ws)
            .output()
            .unwrap();
        assert!(init.status.success());
    }
    let reinit = ac_raw_cmd(dir.path())
        .args(["init", "--no-nix", "--no-git"])
        .arg(&ws_a)
        .output()
        .unwrap();
    assert!(!reinit.status.success());
    let reinit_err = String::from_utf8_lossy(&reinit.stderr);
    assert!(reinit_err.contains("workspace already initialized at"));
    assert!(reinit_err.contains("autocrank serve"));
    assert!(reinit_err.contains("autocrank setup-harness --force"));

    // Safety guard ensuring any background servers in `state_dir` are stopped even on panic.
    struct BgCleanup(PathBuf, PathBuf);
    impl Drop for BgCleanup {
        fn drop(&mut self) {
            let _ = ac_raw_cmd(&self.0)
                .env("AUTOCRANK_STATE_DIR", &self.1)
                .args(["serve", "stop", "--all"])
                .output();
        }
    }
    let _cleanup = BgCleanup(dir.path().to_path_buf(), state_dir.clone());

    // Pick a free ephemeral port for deterministic background/replace/restart checks.
    let probe = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = probe.local_addr().unwrap().port();
    drop(probe);
    let port_s = port.to_string();
    let addr = format!("127.0.0.1:{port}");

    let run_serve = |ws: Option<&Path>, args: &[&str]| -> std::process::Output {
        let mut cmd = ac_raw_cmd(dir.path());
        cmd.env("AUTOCRANK_STATE_DIR", &state_dir);
        if let Some(root) = ws {
            cmd.arg("--root").arg(root);
        }
        cmd.args(args).output().unwrap()
    };

    // 2. Start ws-a headless in the background.
    let start_a = run_serve(
        Some(&ws_a),
        &[
            "serve",
            "--host",
            "127.0.0.1",
            "--port",
            &port_s,
            "--background",
        ],
    );
    assert!(
        start_a.status.success(),
        "background serve failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&start_a.stdout),
        String::from_utf8_lossy(&start_a.stderr)
    );
    let start_out = String::from_utf8_lossy(&start_a.stdout);
    assert!(start_out.contains(&format!("http://{addr}")));
    assert!(start_out.contains("PID:"));
    assert!(start_out.contains("Log:"));

    // Verify the detached server answers HTTP immediately.
    let resp = http_request(
        &addr,
        &format!("GET /t/main/graph HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"),
    );
    assert!(resp.starts_with("HTTP/1.1 200 OK"), "got: {resp}");

    // 3. `serve status --json` works outside any workspace and reports the running server.
    let st1 = run_serve(None, &["serve", "status", "--json"]);
    assert!(st1.status.success());
    let entries1: serde_json::Value = serde_json::from_slice(&st1.stdout).unwrap();
    let arr1 = entries1.as_array().unwrap();
    assert_eq!(arr1.len(), 1);
    let pid1 = arr1[0]["pid"].as_u64().unwrap();
    assert_eq!(arr1[0]["port"].as_u64().unwrap(), u64::from(port));
    assert_eq!(arr1[0]["background"].as_bool(), Some(true));

    // 4. Starting on the same port without `--replace` fails with an actionable hint.
    let conflict = run_serve(
        Some(&ws_b),
        &["serve", "--host", "127.0.0.1", "--port", &port_s],
    );
    assert!(!conflict.status.success());
    let conflict_err = String::from_utf8_lossy(&conflict.stderr);
    assert!(
        conflict_err.contains("autocrank serve status"),
        "got: {conflict_err}"
    );
    assert!(
        conflict_err.contains("autocrank serve --replace"),
        "got: {conflict_err}"
    );
    assert!(
        conflict_err.contains(&format!("--port {}", port + 1)),
        "got: {conflict_err}"
    );

    // 5. `--replace --background` takes over the port cleanly for ws-b.
    let repl = run_serve(
        Some(&ws_b),
        &[
            "serve",
            "--host",
            "127.0.0.1",
            "--port",
            &port_s,
            "--replace",
            "--background",
        ],
    );
    assert!(
        repl.status.success(),
        "serve --replace failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&repl.stdout),
        String::from_utf8_lossy(&repl.stderr)
    );
    let st2 = run_serve(None, &["serve", "status", "--json"]);
    let entries2: serde_json::Value = serde_json::from_slice(&st2.stdout).unwrap();
    let pid2 = entries2[0]["pid"].as_u64().unwrap();
    assert_ne!(pid1, pid2, "--replace should start a fresh process");
    assert_eq!(
        PathBuf::from(entries2[0]["workspace"].as_str().unwrap()),
        ws_b.canonicalize().unwrap()
    );

    // 6. `serve restart --port <port>` stops pid2 and starts pid3 with saved flags.
    let rest = run_serve(None, &["serve", "restart", "--port", &port_s]);
    assert!(
        rest.status.success(),
        "serve restart failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&rest.stdout),
        String::from_utf8_lossy(&rest.stderr)
    );
    let st3 = run_serve(None, &["serve", "status", "--json"]);
    let entries3: serde_json::Value = serde_json::from_slice(&st3.stdout).unwrap();
    let pid3 = entries3[0]["pid"].as_u64().unwrap();
    assert_ne!(pid2, pid3, "restart should start a new process");
    let resp3 = http_request(
        &addr,
        &format!("GET /t/main/graph HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n\r\n"),
    );
    assert!(resp3.starts_with("HTTP/1.1 200 OK"));

    // 7. `serve stop --port <port>` stops pid3 and clears status.
    let stop = run_serve(None, &["serve", "stop", "--port", &port_s]);
    assert!(
        stop.status.success(),
        "serve stop failed:\n{}",
        String::from_utf8_lossy(&stop.stderr)
    );
    let st4 = run_serve(None, &["serve", "status", "--json"]);
    let entries4: serde_json::Value = serde_json::from_slice(&st4.stdout).unwrap();
    assert!(entries4.as_array().unwrap().is_empty());

    // 8. `autocrank upgrade` on a local Cargo dev build prints source-update guidance without overwriting,
    //    and is blocked inside AUTOCRANK_COOK_WORKER=1.
    let upg = Command::new(env!("CARGO_BIN_EXE_autocrank"))
        .arg("upgrade")
        .output()
        .unwrap();
    assert!(
        upg.status.success(),
        "upgrade on cargo dev build failed:\n{}",
        String::from_utf8_lossy(&upg.stderr)
    );
    let upg_out = String::from_utf8_lossy(&upg.stdout);
    assert!(upg_out.contains("local Cargo build"), "got: {upg_out}");
    assert!(upg_out.contains("cargo build --release"), "got: {upg_out}");

    let upg_worker = Command::new(env!("CARGO_BIN_EXE_autocrank"))
        .env("AUTOCRANK_COOK_WORKER", "1")
        .arg("upgrade")
        .output()
        .unwrap();
    assert!(!upg_worker.status.success());
    assert!(String::from_utf8_lossy(&upg_worker.stderr).contains("workers must not self-update"));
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
    assert!(run_ac(root, &["thread", "unpark", "main"]).status.success());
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
fn e2e_source_cli_v2_show_edit_merge_remove_from_tex_and_rewire() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let init = ac_raw_cmd(root)
        .args([
            "init", "--name", "cli-v2", "--thread", "main", "--mode", "informal", "--no-nix",
            "--no-git",
        ])
        .arg(root)
        .output()
        .unwrap();
    assert!(init.status.success());

    // 1. `source add --dry-run --json` does not write library/index.toml.
    let dry = run_ac(
        root,
        &[
            "source",
            "add",
            "--citation",
            "Serre, Local Fields (1979)",
            "--dry-run",
            "--json",
        ],
    );
    assert!(dry.status.success());
    let dry_json: serde_json::Value = serde_json::from_slice(&dry.stdout).unwrap();
    assert_eq!(dry_json[0]["action"], "add");
    assert!(!root.join("library/index.toml").exists());

    // 2. Seed an OpenedTex arXiv source locally + a duplicate stub source to test `--from-tex`, `show`, `edit-excerpt`, `merge`, `rename`, `remove`.
    fs::create_dir_all(root.join("library/blobs/ax1-src")).unwrap();
    fs::write(
        root.join("library/blobs/ax1-src/main.tex"),
        r"\newtheorem{theorem}{Theorem}
\begin{theorem}\label{thm:gap}
Every Ramanujan $k$-regular graph satisfies $\lambda_2 \le 2\sqrt{k-1}$.
\end{theorem}
",
    )
    .unwrap();
    fs::write(
        root.join("library/index.toml"),
        r#"[sources.ax1]
citation = "Lubotzky et al., Ramanujan Graphs (1988)"
provenance = "opened_tex"
kind = "arxiv"
arxiv_id = "2412.04241v1"
tex_dir = "blobs/ax1-src"

[sources.dup-src]
citation = "Duplicate entry"
provenance = "external_ref"
kind = "paper"
doi = "10.1234/dup"
"#,
    )
    .unwrap();

    // 3. `source show ax1 --tex-envs --json` lists the discovered theorem environment.
    let show_envs = run_ac(root, &["source", "show", "ax1", "--tex-envs", "--json"]);
    assert!(
        show_envs.status.success(),
        "source show --tex-envs failed: {}",
        String::from_utf8_lossy(&show_envs.stderr)
    );
    let show_json: serde_json::Value = serde_json::from_slice(&show_envs.stdout).unwrap();
    assert_eq!(show_json["tex_envs"][0]["label"], "thm:gap");

    // 4. Zero-copy `source add-excerpt --from-tex thm:gap --slug ramanujan-gap --note "..."` auto-verifies via OpenedTexExact.
    let add_ex = run_ac(
        root,
        &[
            "source",
            "add-excerpt",
            "ax1",
            "Ramanujan spectral bound",
            "--slug",
            "ramanujan-gap",
            "--from-tex",
            "thm:gap",
            "--note",
            "Check normalization of adjacency matrix.",
        ],
    );
    assert!(
        add_ex.status.success(),
        "add-excerpt --from-tex failed:\n{}",
        String::from_utf8_lossy(&add_ex.stderr)
    );
    let add_ex_out = String::from_utf8_lossy(&add_ex.stdout);
    assert!(
        add_ex_out.contains("[verified: OpenedTexExact]"),
        "expected OpenedTexExact auto-verify tag:\n{add_ex_out}"
    );

    // 5. `source edit-excerpt --append-note` preserves verification receipt; `--diff` confirms exact match.
    let ed_note = run_ac(
        root,
        &[
            "source",
            "edit-excerpt",
            "ax1",
            "ramanujan-gap",
            "--locator",
            "Theorem 1.1",
            "--append-note",
            "Uses unnormalized adjacency.",
        ],
    );
    assert!(
        ed_note.status.success(),
        "edit-excerpt failed:\n{}",
        String::from_utf8_lossy(&ed_note.stderr)
    );
    assert!(String::from_utf8_lossy(&ed_note.stdout).contains("receipt preserved"));

    let show_ex = run_ac(root, &["source", "show", "ax1#ramanujan-gap", "--diff"]);
    assert!(show_ex.status.success());
    assert!(String::from_utf8_lossy(&show_ex.stdout).contains("EXACT match"));

    // 6. `new-card --source` + `source list --format json|bibtex --thread main` + `source search --tier meta --json`.
    let nc = run_ac(
        root,
        &[
            "new-card",
            "main",
            "Spectral application",
            "--slug",
            "app1",
            "--source",
            "ax1#ramanujan-gap",
        ],
    );
    assert!(
        nc.status.success(),
        "new-card --source failed:\n{}",
        String::from_utf8_lossy(&nc.stderr)
    );
    let list_json = run_ac(
        root,
        &["source", "list", "--format", "json", "--thread", "main"],
    );
    assert!(list_json.status.success());
    let list_val: serde_json::Value = serde_json::from_slice(&list_json.stdout).unwrap();
    assert_eq!(list_val.as_array().unwrap().len(), 1);
    assert_eq!(list_val[0]["id"], "ax1");

    let list_bib = run_ac(root, &["source", "list", "--format", "bibtex"]);
    assert!(list_bib.status.success());
    assert!(String::from_utf8_lossy(&list_bib.stdout).contains("@misc{ax1,"));

    let srch_meta = run_ac(
        root,
        &["source", "search", "Lubotzky", "--tier", "meta", "--json"],
    );
    assert!(srch_meta.status.success());
    let srch_val: serde_json::Value = serde_json::from_slice(&srch_meta.stdout).unwrap();
    assert_eq!(srch_val["hits"][0]["tier"], "meta");
    assert_eq!(srch_val["hits"][0]["source_id"], "ax1");

    // 7. `attach-transcript --append --pages` appends multiple slices cleanly.
    let s1 = root.join("slice1.md");
    let s2 = root.join("slice2.md");
    fs::write(&s1, "First slice content.\n").unwrap();
    fs::write(&s2, "Second slice content.\n").unwrap();
    assert!(
        run_ac(
            root,
            &[
                "source",
                "attach-transcript",
                "ax1",
                s1.to_str().unwrap(),
                "--append",
                "--pages",
                "1-5",
            ],
        )
        .status
        .success()
    );
    assert!(
        run_ac(
            root,
            &[
                "source",
                "attach-transcript",
                "ax1",
                s2.to_str().unwrap(),
                "--append",
                "--pages",
                "6-10",
            ],
        )
        .status
        .success()
    );
    let tr_body = fs::read_to_string(root.join("library/transcripts/ax1.md")).unwrap();
    assert!(tr_body.contains("=== PAGE 1-5 ===") && tr_body.contains("=== PAGE 6-10 ==="));

    // 8. `source merge dup-src ax1` absorbs dup-src metadata (DOI) and removes dup-src.
    let mrg = run_ac(root, &["source", "merge", "dup-src", "ax1", "--json"]);
    assert!(
        mrg.status.success(),
        "source merge failed:\n{}",
        String::from_utf8_lossy(&mrg.stderr)
    );
    let idx_after_merge = fs::read_to_string(root.join("library/index.toml")).unwrap();
    assert!(!idx_after_merge.contains("[sources.dup-src]"));
    assert!(idx_after_merge.contains("10.1234/dup"));

    // 9. `source edit ax1 --rename lps88` rewires cards, excerpts, and receipts cleanly.
    let ren = run_ac(root, &["source", "edit", "ax1", "--rename", "lps88"]);
    assert!(
        ren.status.success(),
        "source edit --rename failed:\n{}",
        String::from_utf8_lossy(&ren.stderr)
    );
    assert!(
        root.join("library/excerpts/lps88/ramanujan-gap.md")
            .is_file()
    );
    assert!(
        root.join(".evidence/_excerpts/lps88/ramanujan-gap.json")
            .is_file()
    );
    let app1_raw = fs::read_to_string(root.join("threads/main/cards/app1.md")).unwrap();
    assert!(app1_raw.contains("lps88#ramanujan-gap"));

    // 10. `source remove lps88#ramanujan-gap` refuses live citer without `--force`.
    let rm_refused = run_ac(root, &["source", "remove", "lps88#ramanujan-gap"]);
    assert!(!rm_refused.status.success());
    assert!(String::from_utf8_lossy(&rm_refused.stderr).contains("refusing to remove"));

    // 11. `card from-excerpt` + `card rewire-excerpt --dry-run` + live rewire switches `main/app1` to depend on audit card.
    assert!(
        run_ac(
            root,
            &[
                "card",
                "from-excerpt",
                "main",
                "lps88#ramanujan-gap",
                "--slug",
                "audit-gap",
            ],
        )
        .status
        .success()
    );
    let rew_dry = run_ac(
        root,
        &["card", "rewire-excerpt", "main/audit-gap", "--dry-run"],
    );
    assert!(rew_dry.status.success());
    assert!(String::from_utf8_lossy(&rew_dry.stdout).contains("main/app1"));

    let rew = run_ac(root, &["card", "rewire-excerpt", "main/audit-gap"]);
    assert!(
        rew.status.success(),
        "card rewire-excerpt failed:\n{}",
        String::from_utf8_lossy(&rew.stderr)
    );
    let app1_rewired = fs::read_to_string(root.join("threads/main/cards/app1.md")).unwrap();
    assert!(app1_rewired.contains("audit-gap") && !app1_rewired.contains("lps88#ramanujan-gap"));

    // 12. `source verify-excerpt --print-urls` and `autocrank context` Library summary work cleanly.
    let urls = run_ac(root, &["source", "verify-excerpt", "--print-urls"]);
    assert!(urls.status.success());
    let ctx = run_ac(root, &["context"]);
    assert!(ctx.status.success());
    assert!(String::from_utf8_lossy(&ctx.stdout).contains("Library: 1 source(s), 1 excerpt(s)"));
}
