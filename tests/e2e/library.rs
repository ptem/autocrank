use super::common::*;
use std::fs;
use std::io::Write;
use std::process::Stdio;
use tempfile::tempdir;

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

fn seed_opened_tex_ax1_files(root: &std::path::Path) {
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
}

fn seed_opened_tex_ax1_workspace(root: &std::path::Path) {
    let init = ac_raw_cmd(root)
        .args([
            "init", "--name", "cli-v2", "--thread", "main", "--mode", "informal", "--no-nix",
            "--no-git",
        ])
        .arg(root)
        .output()
        .unwrap();
    assert!(init.status.success());
    seed_opened_tex_ax1_files(root);
}

#[test]
fn e2e_source_list_and_attach_local_pdf_cli() {
    let tmp = tempdir().unwrap();
    let root = tmp.path().join("ws");
    fs::create_dir_all(&root).unwrap();
    let init = ac_raw_cmd(&root)
        .args([
            "init", "--name", "src-att", "--thread", "main", "--mode", "informal", "--no-nix",
            "--no-git",
        ])
        .arg(&root)
        .output()
        .unwrap();
    assert!(init.status.success());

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
}

#[test]
fn e2e_source_add_dry_run_tex_envs_from_tex_and_edit_excerpt() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    let init = ac_raw_cmd(root)
        .args([
            "init", "--name", "cli-dry", "--thread", "main", "--mode", "informal", "--no-nix",
            "--no-git",
        ])
        .arg(root)
        .output()
        .unwrap();
    assert!(init.status.success());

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

    seed_opened_tex_ax1_files(root);

    let show_envs = run_ac(root, &["source", "show", "ax1", "--tex-envs", "--json"]);
    assert!(show_envs.status.success());
    let show_json: serde_json::Value = serde_json::from_slice(&show_envs.stdout).unwrap();
    assert_eq!(show_json["tex_envs"][0]["label"], "thm:gap");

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
    assert!(add_ex.status.success());
    assert!(String::from_utf8_lossy(&add_ex.stdout).contains("[verified: OpenedTexExact]"));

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
    assert!(ed_note.status.success());
    assert!(String::from_utf8_lossy(&ed_note.stdout).contains("receipt preserved"));

    let show_ex = run_ac(root, &["source", "show", "ax1#ramanujan-gap", "--diff"]);
    assert!(show_ex.status.success());
    assert!(String::from_utf8_lossy(&show_ex.stdout).contains("EXACT match"));
}

#[test]
fn e2e_source_list_search_and_transcript_append_cli() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    seed_opened_tex_ax1_workspace(root);

    assert!(
        run_ac(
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
                "Spectral application",
                "--slug",
                "app1",
                "--source",
                "ax1#ramanujan-gap",
            ],
        )
        .status
        .success()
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
}

#[test]
fn e2e_source_merge_rename_remove_guard_and_rewire_excerpt_cli() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    seed_opened_tex_ax1_workspace(root);

    assert!(
        run_ac(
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
                "Spectral application",
                "--slug",
                "app1",
                "--source",
                "ax1#ramanujan-gap",
            ],
        )
        .status
        .success()
    );

    let mrg = run_ac(root, &["source", "merge", "dup-src", "ax1", "--json"]);
    assert!(mrg.status.success());
    let idx_after_merge = fs::read_to_string(root.join("library/index.toml")).unwrap();
    assert!(!idx_after_merge.contains("[sources.dup-src]"));
    assert!(idx_after_merge.contains("10.1234/dup"));

    let ren = run_ac(root, &["source", "edit", "ax1", "--rename", "lps88"]);
    assert!(ren.status.success());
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

    let rm_refused = run_ac(root, &["source", "remove", "lps88#ramanujan-gap"]);
    assert!(!rm_refused.status.success());
    assert!(String::from_utf8_lossy(&rm_refused.stderr).contains("refusing to remove"));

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
    assert!(rew.status.success());
    let app1_rewired = fs::read_to_string(root.join("threads/main/cards/app1.md")).unwrap();
    assert!(app1_rewired.contains("audit-gap") && !app1_rewired.contains("lps88#ramanujan-gap"));

    let urls = run_ac(root, &["source", "verify-excerpt", "--print-urls"]);
    assert!(urls.status.success());
    assert!(
        String::from_utf8_lossy(&urls.stdout).contains("No pending excerpts to verify."),
        "expected no pending excerpts before adding draft: {}",
        String::from_utf8_lossy(&urls.stdout)
    );
    let ctx = run_ac(root, &["context"]);
    assert!(ctx.status.success());
    assert!(String::from_utf8_lossy(&ctx.stdout).contains("Library: 1 source(s), 1 excerpt(s)"));

    // Add a draft excerpt so `--print-urls` exercises pending URL formatting.
    let add_draft = run_ac(
        root,
        &[
            "source",
            "add-excerpt",
            "lps88",
            "Draft Corollary",
            "--locator",
            "Cor. 2.2",
            "--body",
            "Every Ramanujan graph has optimal spectral expansion.",
        ],
    );
    assert!(add_draft.status.success());
    let pending_urls = run_ac(root, &["source", "verify-excerpt", "--print-urls"]);
    assert!(pending_urls.status.success());
    let pending_stdout = String::from_utf8_lossy(&pending_urls.stdout);
    assert!(
        pending_stdout.contains("/library/lps88/e/draft-corollary"),
        "expected pending verify URL in stdout, got:\n{pending_stdout}"
    );
}

#[test]
fn e2e_pdf_hydrate_and_attach_without_pdftotext_preserves_blobs() {
    let dir = tempdir().unwrap();
    let root = dir.path();

    assert!(
        ac_raw_cmd(root)
            .args([
                "init",
                "--name",
                "pdf-probe-e2e",
                "--thread",
                "main",
                "--no-nix",
                "--no-git"
            ])
            .arg(root)
            .output()
            .unwrap()
            .status
            .success()
    );

    let pdf_dir = tempdir().unwrap();
    let pdf_a = pdf_dir.path().join("paper-a.pdf");
    let pdf_a_bytes = b"%PDF-1.4\n1 0 obj<<>>endobj\ntrailer<<>>\n%%EOF\n";
    fs::write(&pdf_a, pdf_a_bytes).unwrap();
    let sha_a = {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        h.update(pdf_a_bytes);
        format!("{:x}", h.finalize())
    };

    // 1. Already-classified `local_pdf` source missing its local blob: `source fetch --from`
    //    must hydrate cleanly even when `pdftotext` is absent from PATH and leave `index.toml` verbatim.
    let index_before = format!(
        "[sources.already-local]\ncitation = \"Hydrated Paper\"\nprovenance = \"local_pdf\"\nkind = \"pdf\"\nsha256 = \"{sha_a}\"\npdf_blob = \"blobs/already-local.pdf\"\n"
    );
    fs::create_dir_all(root.join("library")).unwrap();
    fs::write(root.join("library/index.toml"), &index_before).unwrap();

    let hydrate_out = ac_cmd(root)
        .env("PATH", "")
        .args([
            "source",
            "fetch",
            "--from",
            pdf_dir.path().to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        hydrate_out.status.success(),
        "source fetch --from must hydrate already-classified local_pdf without pdftotext:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&hydrate_out.stdout),
        String::from_utf8_lossy(&hydrate_out.stderr)
    );
    assert_eq!(
        fs::read(root.join("library/blobs/already-local.pdf")).unwrap(),
        pdf_a_bytes
    );
    assert_eq!(
        fs::read_to_string(root.join("library/index.toml")).unwrap(),
        index_before,
        "hash-matched hydration without pdftotext must keep library/index.toml verbatim"
    );

    // 2. Adding and attaching PDFs without `pdftotext` must succeed with a clear warning, store
    //    conservatively as `scanned_pdf`, and surface an unindexed-PDF note during `source search`.
    let pdf_b = pdf_dir.path().join("paper-b.pdf");
    let pdf_b_bytes = {
        let stream = b"BT /F1 12 Tf 72 720 Td (Theorem 9. Spectral Expansion on Cayley Graphs.) Tj 0 -16 Td (Let G be a finite group with symmetric generating set S of degree d.) Tj 0 -16 Td (Then every non-trivial eigenvalue of the normalized adjacency operator is bounded away from 1.) Tj 0 -16 Td (This extra sentence ensures pdftotext extracts well over the born-digital character threshold.) Tj ET\n";
        let objs: Vec<Vec<u8>> = vec![
            b"1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n".to_vec(),
            b"2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n".to_vec(),
            b"3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >> endobj\n".to_vec(),
            [
                format!("4 0 obj << /Length {} >> stream\n", stream.len()).into_bytes(),
                stream.to_vec(),
                b"endstream endobj\n".to_vec(),
            ]
            .concat(),
            b"5 0 obj << /Type /Font /Subtype /Type1 /BaseFont /Helvetica >> endobj\n".to_vec(),
        ];
        let mut out = b"%PDF-1.4\n".to_vec();
        let mut offsets = Vec::new();
        for obj in &objs {
            offsets.push(out.len());
            out.extend_from_slice(obj);
        }
        let xref_pos = out.len();
        out.extend_from_slice(
            format!("xref\n0 {}\n0000000000 65535 f \n", objs.len() + 1).as_bytes(),
        );
        for off in offsets {
            out.extend_from_slice(format!("{off:010} 00000 n \n").as_bytes());
        }
        out.extend_from_slice(
            format!(
                "trailer << /Size {} /Root 1 0 R >>\nstartxref\n{xref_pos}\n%%EOF\n",
                objs.len() + 1
            )
            .as_bytes(),
        );
        out
    };
    fs::write(&pdf_b, &pdf_b_bytes).unwrap();

    assert!(
        run_ac(
            root,
            &[
                "source",
                "add",
                "--id",
                "ext-book",
                "--kind",
                "book",
                "--citation",
                "External Book",
            ],
        )
        .status
        .success()
    );

    let attach_ok = ac_cmd(root)
        .env("PATH", "")
        .args(["source", "attach", "ext-book", pdf_b.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(
        attach_ok.status.success(),
        "attach on external_ref without pdftotext must succeed with warning:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&attach_ok.stdout),
        String::from_utf8_lossy(&attach_ok.stderr)
    );
    let stderr = String::from_utf8_lossy(&attach_ok.stderr);
    assert!(
        stderr.contains("pdftotext not found"),
        "expected missing-pdftotext warning, got:\n{stderr}"
    );
    let idx_after_attach = fs::read_to_string(root.join("library/index.toml")).unwrap();
    assert!(
        idx_after_attach.contains("provenance = \"scanned_pdf\""),
        "unprobed attach without pdftotext must store conservatively as scanned_pdf:\n{idx_after_attach}"
    );
    assert!(
        !root.join("library/cache/ext-book.pages.txt").exists(),
        "no text cache should exist when pdftotext was absent"
    );

    // Searching body text surfaces the unindexed PDF notice BOTH while `pdftotext` is absent
    // AND after `pdftotext` is installed (until `--rescan` or `--force` indexes it).
    let search_unindexed = ac_cmd(root)
        .env("PATH", "")
        .args(["source", "search", "Cayley", "--source", "ext-book"])
        .output()
        .unwrap();
    assert!(search_unindexed.status.success());
    let search_out = String::from_utf8_lossy(&search_unindexed.stdout);
    assert!(
        search_out.contains("have no text cache") && search_out.contains("source fetch --rescan"),
        "expected unindexed PDF notice in source search output without pdftotext, got:\n{search_out}"
    );
    let search_after_install = run_ac(
        root,
        &["source", "search", "Cayley", "--source", "ext-book"],
    );
    assert!(search_after_install.status.success());
    assert!(
        String::from_utf8_lossy(&search_after_install.stdout).contains("have no text cache"),
        "pending PDF must still show --rescan notice after pdftotext is installed"
    );

    // 3. Both newly added `--scanned` PDFs AND legacy pre-v0.5.3 `scanned_pdf` entries (without
    //    `text_index_pending`) must stay protected from OCR indexing on `--rescan` and `source search`.
    let pdf_scan = pdf_dir.path().join("noisy-ocr-scan.pdf");
    let mut pdf_scan_bytes = pdf_b_bytes.clone();
    pdf_scan_bytes.extend_from_slice(b"% distinct sha for --scanned test\n");
    fs::write(&pdf_scan, &pdf_scan_bytes).unwrap();
    let add_scan = run_ac(
        root,
        &[
            "source",
            "add",
            pdf_scan.to_str().unwrap(),
            "--id",
            "explicit-scan",
            "--scanned",
            "--citation",
            "Noisy OCR Scan",
        ],
    );
    assert!(
        add_scan.status.success(),
        "source add --scanned failed:\n{}",
        String::from_utf8_lossy(&add_scan.stderr)
    );
    let legacy_scan_sha = {
        use sha2::{Digest, Sha256};
        let mut h = Sha256::new();
        let mut legacy_bytes = pdf_b_bytes.clone();
        legacy_bytes.extend_from_slice(b"% legacy scanned_pdf sha\n");
        fs::write(root.join("library/blobs/legacy-scan.pdf"), &legacy_bytes).unwrap();
        h.update(&legacy_bytes);
        format!("{:x}", h.finalize())
    };
    let mut idx_with_legacy = fs::read_to_string(root.join("library/index.toml")).unwrap();
    idx_with_legacy.push_str(&format!(
        "\n[sources.legacy-scan]\ncitation = \"Legacy Scanned Book\"\nprovenance = \"scanned_pdf\"\nkind = \"pdf\"\nsha256 = \"{legacy_scan_sha}\"\npdf_blob = \"blobs/legacy-scan.pdf\"\n"
    ));
    fs::write(root.join("library/index.toml"), &idx_with_legacy).unwrap();

    let pdf_unref_scan = pdf_dir.path().join("unref-noisy-scan.pdf");
    let mut pdf_unref_bytes = pdf_b_bytes.clone();
    pdf_unref_bytes.extend_from_slice(b"% distinct sha for --scanned --unrefereed\n");
    fs::write(&pdf_unref_scan, &pdf_unref_bytes).unwrap();
    let add_unref_scan = run_ac(
        root,
        &[
            "source",
            "add",
            pdf_unref_scan.to_str().unwrap(),
            "--id",
            "unref-scan",
            "--scanned",
            "--unrefereed",
            "--citation",
            "Unrefereed Noisy Scan",
        ],
    );
    assert!(
        add_unref_scan.status.success(),
        "source add --scanned --unrefereed failed:\n{}",
        String::from_utf8_lossy(&add_unref_scan.stderr)
    );

    for sid in ["explicit-scan", "legacy-scan", "unref-scan"] {
        let search_scan = ac_cmd(root)
            .env("PATH", "")
            .args(["source", "search", "Cayley", "--source", sid])
            .output()
            .unwrap();
        assert!(search_scan.status.success());
        assert!(
            !String::from_utf8_lossy(&search_scan.stdout).contains("have no text cache"),
            "{sid} must not trigger unindexed PDF notice"
        );
    }

    // 4. When `pdftotext` IS on PATH:
    //    - `source fetch --rescan` builds the local text cache for `ext-book` without mutating
    //      tracked `library/index.toml`, while leaving `explicit-scan` and `legacy-scan` unindexed.
    //    - `source edit --rename` relocates the unrecorded `library/cache/<slug>.pages.txt`,
    //      `source attach --force` promotes a pending `scanned_pdf` to `local_pdf`, and
    //      `source remove` deletes the cache cleanly.
    if std::process::Command::new("pdftotext")
        .arg("-v")
        .output()
        .is_ok()
    {
        let idx_before_rescan = fs::read_to_string(root.join("library/index.toml")).unwrap();
        let rescan_out = run_ac(root, &["source", "fetch", "--rescan"]);
        assert!(
            rescan_out.status.success(),
            "source fetch --rescan failed:\n{}",
            String::from_utf8_lossy(&rescan_out.stderr)
        );
        assert!(
            root.join("library/cache/ext-book.pages.txt").is_file(),
            "source fetch --rescan must populate git-ignored local text cache"
        );
        assert!(
            !root.join("library/cache/explicit-scan.pages.txt").exists(),
            "source fetch --rescan must NOT resurrect OCR text cache on explicit --scanned source"
        );
        assert!(
            !root.join("library/cache/legacy-scan.pages.txt").exists(),
            "source fetch --rescan must NOT OCR-index pre-v0.5.3 legacy scanned_pdf entries"
        );
        assert!(
            !root.join("library/cache/unref-scan.pages.txt").exists(),
            "source fetch --rescan must NOT OCR-index --scanned --unrefereed entries"
        );
        assert_eq!(
            fs::read_to_string(root.join("library/index.toml")).unwrap(),
            idx_before_rescan,
            "source fetch --rescan must not dirty tracked library/index.toml when indexing cache"
        );
        let search_indexed = run_ac(
            root,
            &["source", "search", "Cayley", "--source", "ext-book"],
        );
        assert!(search_indexed.status.success());
        let search_indexed_out = String::from_utf8_lossy(&search_indexed.stdout);
        assert!(
            search_indexed_out.contains("[pdf-cache] ext-book"),
            "expected pdf-cache hit after --rescan, got:\n{search_indexed_out}"
        );
        assert!(
            !search_indexed_out.contains("have no text cache"),
            "unindexed notice should disappear once local cache exists:\n{search_indexed_out}"
        );

        // Rename relocates the decoupled cache file cleanly; `--force` attach stays human-only
        // (enforces TTY gate); remove deletes the cache cleanly.
        assert!(
            run_ac(
                root,
                &["source", "edit", "ext-book", "--rename", "ext-renamed"]
            )
            .status
            .success()
        );
        assert!(
            !root.join("library/cache/ext-book.pages.txt").exists(),
            "old unrecorded text cache must be moved on rename"
        );
        assert!(
            root.join("library/cache/ext-renamed.pages.txt").is_file(),
            "renamed source must keep its local text cache"
        );
        let promote_non_tty = run_ac(
            root,
            &[
                "source",
                "attach",
                "ext-renamed",
                pdf_b.to_str().unwrap(),
                "--force",
            ],
        );
        assert!(
            !promote_non_tty.status.success()
                && String::from_utf8_lossy(&promote_non_tty.stderr).contains("human-only"),
            "source attach --force must remain human-only without a TTY"
        );
        assert!(
            run_ac(root, &["source", "remove", "ext-renamed", "--force"])
                .status
                .success()
        );
        assert!(
            !root.join("library/cache/ext-renamed.pages.txt").exists(),
            "removing a source must delete its local text cache"
        );
    }
}
