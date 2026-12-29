use super::common::*;
use std::fs;
use tempfile::tempdir;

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
    assert!(md_txt.contains("# Audit Report: `audit-e2e` (all)"));
    assert!(md_txt.contains("Math Merkle root:"));
    assert!(md_txt.contains("## 0. Integrity & Open Blockers"));
    assert!(!md_txt.contains(&root.display().to_string()));

    let strict_fail = run_ac(root, &["audit", "main", "--strict"]);
    assert!(!strict_fail.status.success());

    let unknown_thread = run_ac(root, &["audit", "--thread", "nope"]);
    assert!(!unknown_thread.status.success());

    // 2. Run bound check + verify reserved `driver:` / `precheck:` prefixes and non-TTY piped
    //    `PASS` are rejected on manual `referee record`, then certify via isolated `referee run`.
    assert!(run_ac(root, &["run-check", "main", "c1"]).status.success());
    for (prefix, reviewer) in [
        ("driver:", "driver:claude-code"),
        ("precheck:", "precheck:deterministic"),
    ] {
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
                reviewer,
                "--notes",
                "Verified.",
            ],
        );
        assert!(
            !rec_forged.status.success()
                && String::from_utf8_lossy(&rec_forged.stderr).contains(prefix),
            "manual referee record must reject reserved `{prefix}` prefix"
        );
    }
    let rec_piped_pass = run_ac_stdin(
        root,
        &[
            "referee",
            "record",
            "main",
            "c1",
            "--reviewer",
            "manual-referee",
        ],
        "```autocrank-verdict\nVERDICT: PASS\nPROOF_AUDIT: PASS\nCHECK_AUDIT: PASS\nEXCERPT_COVERAGE: PASS\nCRITICAL_ERRORS: none\nGAPS: none\nSUMMARY: Verified.\n```\n",
    );
    assert!(
        !rec_piped_pass.status.success(),
        "non-TTY piped `referee record` with VERDICT: PASS must fail closed"
    );
    let mock_ref = root.join("mock_audit_ref.sh");
    write_exec_script(
        &mock_ref,
        "#!/bin/sh\ncat >/dev/null\ncat <<'EOF'\n```autocrank-verdict\nVERDICT: PASS\nPROOF_AUDIT: PASS\nCHECK_AUDIT: PASS\nEXCERPT_COVERAGE: PASS\nCRITICAL_ERRORS: none\nGAPS: none\nSUMMARY: Verified.\n```\nEOF\n",
    );
    write_e2e_drivers(
        root,
        &format!(
            "[drivers.mockref]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n",
            mock_ref.display()
        ),
    );
    let rec = run_ac(
        root,
        &[
            "referee",
            "run",
            "main",
            "c1",
            "--driver",
            "mockref",
            "--no-eval",
        ],
    );
    assert!(
        rec.status.success(),
        "referee run failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&rec.stdout),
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

#[cfg(unix)]
#[test]
fn e2e_compile_pdf_requires_trust_approval_for_custom_compiler() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().join("ws");
    fs::create_dir_all(&root).unwrap();
    let init = ac_raw_cmd(&root)
        .args([
            "init",
            "--name",
            "pdf-trust",
            "--thread",
            "main",
            "--mode",
            "informal",
            "--no-nix",
            "--no-git",
        ])
        .arg(&root)
        .output()
        .unwrap();
    assert!(init.status.success());

    let stub_pdf_compiler = tmp.path().join("stub-pdflatex.sh");
    write_exec_script(
        &stub_pdf_compiler,
        "#!/bin/sh\nset -e\nout=\"$(basename \"$1\" .tex).pdf\"\nprintf '%%PDF-1.4\\n%%%%EOF\\n' > \"$out\"\n",
    );
    let thread_toml_path = root.join("threads/main/thread.toml");
    let orig_thread_toml = fs::read_to_string(&thread_toml_path).unwrap();
    fs::write(
        &thread_toml_path,
        format!(
            "pdf_compiler = [\"{}\"]\n{}",
            stub_pdf_compiler.display(),
            orig_thread_toml
        ),
    )
    .unwrap();
    fs::create_dir_all(root.join("threads/main/notes")).unwrap();
    fs::write(
        root.join("threads/main/notes/draft.tex"),
        "\\documentclass{article}\n\\begin{document}\nHello.\n\\end{document}\n",
    )
    .unwrap();

    let blocked = run_ac(&root, &["compile-pdf", "main", "notes/draft.tex"]);
    assert!(
        !blocked.status.success()
            && String::from_utf8_lossy(&blocked.stderr).contains("untrusted custom pdf_compiler"),
        "expected untrusted pdf_compiler refusal, got:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&blocked.stdout),
        String::from_utf8_lossy(&blocked.stderr)
    );
    // Non-TTY `autocrank trust approve` must fail closed (human-only gate).
    let non_tty_approve = run_ac(&root, &["trust", "approve"]);
    assert!(
        !non_tty_approve.status.success(),
        "expected non-TTY trust approve refusal, got stdout:\n{}",
        String::from_utf8_lossy(&non_tty_approve.stdout)
    );
    let show = run_ac(&root, &["trust", "show", "--json"]);
    assert!(show.status.success());
    let show_json: serde_json::Value = serde_json::from_slice(&show.stdout).unwrap();
    let trust_file = std::path::PathBuf::from(show_json["trust_file"].as_str().unwrap());
    fs::create_dir_all(trust_file.parent().unwrap()).unwrap();
    fs::write(
        &trust_file,
        format!("pdf_compilers = [[\"{}\"]]\n", stub_pdf_compiler.display()),
    )
    .unwrap();
    let compiled = run_ac(&root, &["compile-pdf", "main", "notes/draft.tex"]);
    assert!(
        compiled.status.success(),
        "compile-pdf failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&compiled.stdout),
        String::from_utf8_lossy(&compiled.stderr)
    );
    assert!(root.join("threads/main/notes/draft.pdf").is_file());
}
