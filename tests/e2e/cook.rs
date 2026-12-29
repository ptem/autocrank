use super::common::*;
use std::fs;
use std::path::Path;
use std::process::Command;
use tempfile::tempdir;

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
        "#!/bin/sh\ncat >/dev/null\ncat <<'EOF'\n```autocrank-verdict\nVERDICT: PASS\nPROOF_AUDIT: PASS\nCHECK_AUDIT: PASS\nEXCERPT_COVERAGE: N/A\nCRITICAL_ERRORS:\n- none\nGAPS:\n- none\nUNUSED_HYPOTHESES:\n- none\nSUMMARY: Clean proof.\n```\nEOF\n",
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
    let root_str = root.to_string_lossy().into_owned();

    let rc = run_ac_with_env(
        root,
        &["run-check", "main", "c1"],
        &[
            ("AUTOCRANK_COOK_WORKER", "1"),
            ("AUTOCRANK_COOK_WORKTREE", &root_str),
        ],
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
        &[
            ("AUTOCRANK_COOK_WORKER", "1"),
            ("AUTOCRANK_COOK_WORKTREE", &root_str),
        ],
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
        &[
            ("AUTOCRANK_COOK_WORKER", "1"),
            ("AUTOCRANK_COOK_WORKTREE", &root_str),
        ],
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
        &[
            ("AUTOCRANK_COOK_WORKER", "true"),
            ("AUTOCRANK_COOK_WORKTREE", &root_str),
        ],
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
        &[
            ("AUTOCRANK_COOK_WORKER", "true"),
            ("AUTOCRANK_COOK_WORKTREE", &root_str),
        ],
    );
    assert!(rrec_true.status.success());
    assert!(String::from_utf8_lossy(&rrec_true.stdout).contains("skipped `referee record`"));
    assert!(!ev_path.exists());

    let rrun_true = run_ac_with_env(
        root,
        &["referee", "run", "main", "c1"],
        &[
            ("AUTOCRANK_COOK_WORKER", "true"),
            ("AUTOCRANK_COOK_WORKTREE", &root_str),
        ],
    );
    assert!(rrun_true.status.success());
    assert!(String::from_utf8_lossy(&rrun_true.stdout).contains("skipped `referee run`"));
    assert!(!ev_path.exists());

    let sync_status_ok = run_ac_with_env(
        root,
        &["sync", "--status"],
        &[
            ("AUTOCRANK_COOK_WORKER", "true"),
            ("AUTOCRANK_COOK_WORKTREE", &root_str),
        ],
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
            let out = run_ac_with_env(
                root,
                blocked_args,
                &[
                    ("AUTOCRANK_COOK_WORKER", env_val),
                    ("AUTOCRANK_COOK_WORKTREE", &root_str),
                ],
            );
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

    // 1. Run `autocrank referee run` via `claude-code` demo shim (`--no-eval` exercises the
    // single-turn stateless path where `DISABLE_PROMPT_CACHING=1` must stay set even on hosts
    // with an OS sandbox and Python installed).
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
            "--no-eval",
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
fn e2e_cook_diff_and_merge_lands_branch_and_deletes_ref() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().join("ws");
    fs::create_dir_all(&root).unwrap();

    let init = ac_raw_cmd(&root)
        .args([
            "init",
            "--name",
            "cook-merge",
            "--thread",
            "main",
            "--mode",
            "informal",
            "--no-nix",
        ])
        .arg(&root)
        .output()
        .unwrap();
    assert!(init.status.success());

    fs::write(
        root.join("threads/main/cards/c1.md"),
        "+++\ntitle = \"Smoke Lemma\"\n+++\n\n## Statement\n\nFor every integer $n \\ge 1$, $n^2 \\ge n$.\n\n## Proof\n\nSince $n \\ge 1$, multiplying by $n > 0$ gives $n^2 \\ge n$.\n",
    )
    .unwrap();
    run_git(&root, &["config", "user.name", "autocrank-test"]);
    run_git(&root, &["config", "user.email", "test@autocrank.local"]);
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "-m", "initial workspace"]);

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
    assert!(String::from_utf8_lossy(&cook_diff.stdout).contains("main/c1"));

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

#[cfg(unix)]
#[test]
fn e2e_telemetry_error_envelopes_manuscript_json_and_cook_json() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().join("ws");
    fs::create_dir_all(&root).unwrap();

    let init = ac_raw_cmd(&root)
        .args([
            "init",
            "--name",
            "telemetry-e2e",
            "--thread",
            "main",
            "--mode",
            "informal",
            "--no-nix",
        ])
        .arg(&root)
        .output()
        .unwrap();
    assert!(init.status.success());

    fs::write(
        root.join("threads/main/cards/c1.md"),
        "+++\ntitle = \"Monotone Square\"\n+++\n\n## Statement\n\nFor every integer $n \\ge 1$, $n^2 \\ge n$.\n\n## Proof\n\nSince $n \\ge 1$, multiplying both sides by $n > 0$ yields $n^2 \\ge n$.\n",
    )
    .unwrap();
    fs::write(
        root.join("threads/main/cards/c2.md"),
        "+++\ntitle = \"Monotone Cube\"\n+++\n\n## Statement\n\nFor every integer $n \\ge 1$, $n^3 \\ge n$.\n\n## Proof\n\nSince $n \\ge 1$, multiplying $n^2 \\ge 1$ by $n > 0$ yields $n^3 \\ge n$.\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("threads/main/notes")).unwrap();
    fs::write(
        root.join("threads/main/notes/paper.tex"),
        "\\documentclass{article}\n\\begin{document}\n\\section{Intro}\nSee Theorem~1 for the bound.\n\\end{document}\n",
    )
    .unwrap();

    let dev_ok = root.join("mock-dev-ok.sh");
    write_exec_script(
        &dev_ok,
        "#!/bin/sh\ncat >/dev/null\nprintf '\\nChecked in cook worktree.\\n' >> threads/main/cards/c2.md\n",
    );
    let ref_ok = root.join("mock-ref-ok.sh");
    write_exec_script(
        &ref_ok,
        "#!/bin/sh\ncat >/dev/null\ncat <<'EOF'\n```autocrank-verdict\nVERDICT: PASS\nPROOF_AUDIT: PASS\nCHECK_AUDIT: N/A\nEXCERPT_COVERAGE: N/A\nCRITICAL_ERRORS:\n- none\nGAPS:\n- none\nUNUSED_HYPOTHESES:\n- none\nSUMMARY: Sound proof.\n```\nEOF\n",
    );
    let ref_rev = root.join("mock-seam-rev.sh");
    write_exec_script(
        &ref_rev,
        "#!/bin/sh\ncat >/dev/null\ncat <<'EOF'\n```autocrank-manuscript-verdict\nVERDICT: NEEDS_REVISION\nMUST_FIX:\n- [MANUSCRIPT:4] Theorem~1 is referenced before being stated.\nIGNORABLE:\n- none\nSUMMARY: Forward reference requires restructuring.\n```\nEOF\n",
    );
    write_e2e_drivers(
        &root,
        &format!(
            "[drivers.dev-ok]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n\n[drivers.ref-ok]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n\n[drivers.ref-seam-rev]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n",
            dev_ok.display(),
            ref_ok.display(),
            ref_rev.display()
        ),
    );
    run_git(&root, &["config", "user.name", "autocrank-test"]);
    run_git(&root, &["config", "user.email", "test@autocrank.local"]);
    run_git(&root, &["add", "-A"]);
    run_git(&root, &["commit", "-m", "initial workspace"]);

    let shim_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/cli-shims");
    let shim_path = format!(
        "{}:{}",
        shim_dir.display(),
        std::env::var("PATH").unwrap_or_default()
    );

    // 1. Successful `referee run --json` emits schema_version = 1 + full telemetry.
    let ref_pass = ac_cmd(&root)
        .args([
            "referee",
            "run",
            "main",
            "c1",
            "--driver",
            "claude-code",
            "--no-eval",
            "--json",
        ])
        .env("PATH", &shim_path)
        .env_remove("ANTHROPIC_API_KEY")
        .env_remove("AUTOCRANK_SHIM_SCENARIO")
        .output()
        .unwrap();
    assert!(
        ref_pass.status.success(),
        "referee run --json failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&ref_pass.stdout),
        String::from_utf8_lossy(&ref_pass.stderr)
    );
    let pass_json: serde_json::Value = serde_json::from_slice(&ref_pass.stdout)
        .expect("referee run --json stdout must be a single valid JSON document");
    assert_eq!(pass_json["schema_version"], 1);
    assert_eq!(pass_json["verdict"], "PASS");
    assert_eq!(pass_json["telemetry"]["driver"], "claude-code");
    assert!(
        pass_json["telemetry"]["usage_totals"]["input_tokens"]
            .as_u64()
            .unwrap_or(0)
            > 0
    );
    assert_eq!(pass_json["telemetry"]["retries"]["parse"], 0);
    assert!(pass_json["telemetry"]["wall_ms"].is_u64());

    // 2. Malformed referee output under `--json` emits a single JSON error envelope + non-zero exit.
    let ref_err = ac_cmd(&root)
        .args([
            "referee",
            "run",
            "main",
            "c1",
            "--driver",
            "claude-code",
            "--no-eval",
            "--json",
        ])
        .env("PATH", &shim_path)
        .env_remove("ANTHROPIC_API_KEY")
        .env("AUTOCRANK_SHIM_SCENARIO", "malformed")
        .output()
        .unwrap();
    assert!(
        !ref_err.status.success(),
        "malformed referee output must exit non-zero"
    );
    let err_json: serde_json::Value = serde_json::from_slice(&ref_err.stdout).unwrap_or_else(|e| {
        panic!(
            "referee parse failure under --json must emit a single valid JSON envelope ({e}):\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&ref_err.stdout),
            String::from_utf8_lossy(&ref_err.stderr)
        )
    });
    assert_eq!(err_json["schema_version"], 1);
    assert_eq!(err_json["ok"], false);
    assert_eq!(err_json["error_kind"], "parse_error");
    assert!(
        err_json["telemetry"]["retries"]["parse"]
            .as_u64()
            .unwrap_or(0)
            >= 1
    );

    // 3. `manuscript verify --json` with non-PASS verdict exits non-zero and emits ONE JSON doc.
    let ms_rev = run_ac(
        &root,
        &[
            "manuscript",
            "verify",
            "main",
            "notes/paper.tex",
            "--driver",
            "ref-seam-rev",
            "--skip-prechecks",
            "--json",
        ],
    );
    assert!(
        !ms_rev.status.success(),
        "NEEDS_REVISION manuscript verify must exit non-zero"
    );
    let ms_json: serde_json::Value = serde_json::from_slice(&ms_rev.stdout).unwrap_or_else(|e| {
        panic!(
            "manuscript verify --json non-PASS must emit a single JSON doc ({e}):\nstdout:\n{}\nstderr:\n{}",
            String::from_utf8_lossy(&ms_rev.stdout),
            String::from_utf8_lossy(&ms_rev.stderr)
        )
    });
    assert_eq!(ms_json["schema_version"], 1);
    assert_eq!(ms_json["verdict"], "NEEDS_REVISION");
    assert_eq!(ms_json["telemetry"]["driver"], "ref-seam-rev");

    // 4. `cook --json` and `cook diff --json` emit strictly one JSON doc on stdout; logs on stderr.
    run_git(&root, &["add", "-A"]);
    run_git(
        &root,
        &["commit", "-m", "record audit receipts before cook"],
    );
    let cook_out = run_ac(
        &root,
        &[
            "cook",
            "--thread",
            "main",
            "--claim",
            "c2",
            "--max-steps",
            "1",
            "--dev-driver",
            "dev-ok",
            "--referee-driver",
            "ref-ok",
            "--json",
        ],
    );
    assert!(
        cook_out.status.success(),
        "cook --json failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&cook_out.stdout),
        String::from_utf8_lossy(&cook_out.stderr)
    );
    let cook_json: serde_json::Value = serde_json::from_slice(&cook_out.stdout).unwrap_or_else(
        |e| {
            panic!(
                "cook --json stdout must be strictly one JSON document ({e}):\nstdout:\n{}\nstderr:\n{}",
                String::from_utf8_lossy(&cook_out.stdout),
                String::from_utf8_lossy(&cook_out.stderr)
            )
        },
    );
    assert_eq!(cook_json["schema_version"], 1);
    assert_eq!(cook_json["ok"], true);
    assert_eq!(cook_json["outcome"]["final_phase"], "passed");
    assert!(
        String::from_utf8_lossy(&cook_out.stderr).contains("[cook]"),
        "expected [cook] progress logs routed to stderr under --json"
    );
    let branch = cook_json["outcome"]["branch"].as_str().unwrap();
    assert!(
        !cook_json["outcome"]["base_sha"]
            .as_str()
            .unwrap_or("")
            .is_empty()
    );
    assert!(
        !cook_json["outcome"]["head_sha"]
            .as_str()
            .unwrap_or("")
            .is_empty()
    );

    let diff_out = run_ac(&root, &["cook", "diff", branch, "--json"]);
    assert!(
        diff_out.status.success(),
        "cook diff --json failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&diff_out.stdout),
        String::from_utf8_lossy(&diff_out.stderr)
    );
    let diff_json: serde_json::Value = serde_json::from_slice(&diff_out.stdout)
        .expect("cook diff --json stdout must be a single valid JSON document");
    assert_eq!(diff_json["schema_version"], 1);
    assert_eq!(diff_json["inspection"]["info"]["branch"], branch);
    assert!(
        diff_json["inspection"]["card_summaries"]
            .as_array()
            .is_some_and(|a| !a.is_empty())
    );

    // 5. Pre-execution failures under `--json` emit a single `schema_version = 1, ok = false` envelope.
    let bad_ref = run_ac(
        &root,
        &[
            "referee",
            "run",
            "main",
            "c2",
            "--driver",
            "nonexistent-driver",
            "--json",
        ],
    );
    assert_eq!(bad_ref.status.code(), Some(1));
    let bad_ref_json: serde_json::Value = serde_json::from_slice(&bad_ref.stdout)
        .expect("unknown referee driver under --json must emit valid JSON error envelope");
    assert_eq!(bad_ref_json["schema_version"], 1);
    assert_eq!(bad_ref_json["ok"], false);
    assert_eq!(bad_ref_json["error_kind"], "config_error");
    assert!(
        bad_ref_json["error"]
            .as_str()
            .is_some_and(|s| s.contains("nonexistent-driver")),
        "unexpected error: {bad_ref_json}"
    );

    let bad_budget = run_ac(
        &root,
        &[
            "cook",
            "--thread",
            "main",
            "--claim",
            "c2",
            "--dev-driver",
            "dev-ok",
            "--referee-driver",
            "ref-ok",
            "--max-tokens",
            "0",
            "--json",
        ],
    );
    assert_eq!(bad_budget.status.code(), Some(1));
    let bad_budget_json: serde_json::Value = serde_json::from_slice(&bad_budget.stdout)
        .expect("--max-tokens 0 under --json must emit valid JSON error envelope");
    assert_eq!(bad_budget_json["schema_version"], 1);
    assert_eq!(bad_budget_json["ok"], false);
    assert_eq!(bad_budget_json["error_kind"], "config_error");
    assert!(
        bad_budget_json["error"]
            .as_str()
            .is_some_and(|s| s.contains("--max-tokens"))
    );
}
