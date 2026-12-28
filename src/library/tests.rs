use super::ingest::{extract_arxiv_citation, is_safe_public_https_url, unpack_arxiv_eprint_safe};
use super::scan::dir_has_tex_files;
use super::search::search_tex_dir_for_test;
use super::*;
use crate::identifiers::{normalize_arxiv_id, normalize_doi};

#[test]
fn parses_source_ref_and_searches_excerpts_first() {
    assert_eq!(
        parse_source_ref("wagner#thm-11"),
        ("wagner", Some("thm-11"))
    );
    assert_eq!(parse_source_ref("wagner"), ("wagner", None));

    let dir = tempfile::tempdir().unwrap();
    let pdf = dir.path().join("reiner.pdf");
    fs::write(&pdf, b"%PDF-1.4\nfake scanned image").unwrap();

    let rt = tokio::runtime::Runtime::new().unwrap();
    let (sid, entry) = rt
        .block_on(add_local_pdf(
            dir.path(),
            &pdf,
            Some("Reiner, Maximal Orders (1975)"),
            Some("reiner"),
            false,
        ))
        .unwrap();
    assert_eq!(sid, "reiner");
    assert_eq!(entry.provenance, SourceProvenance::ScannedPdf);

    let (ex_slug, ex_path) = create_excerpt(
        dir.path(),
        "reiner",
        "Theorem 18.7",
        Some("176-177"),
        Some(176),
        ExcerptStatus::OcrUnverified,
    )
    .unwrap();
    assert_eq!(ex_slug, "theorem-18-7");
    fs::write(
        &ex_path,
        "+++\ntitle = \"Theorem 18.7\"\npages = \"176-177\"\npage_start = 176\nstatus = \"ocr_unverified\"\n+++\n\nEvery maximal order is hereditary.\n",
    )
    .unwrap();

    let hits = search_library(dir.path(), "hereditary", None, 10);
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].tier, "excerpt");
    assert_eq!(hits[0].excerpt_slug.as_deref(), Some("theorem-18-7"));

    set_excerpt_status(
        dir.path(),
        "reiner",
        "theorem-18-7",
        ExcerptStatus::Verified,
    )
    .unwrap();
    let lib = load_library(dir.path());
    assert_eq!(
        lib.excerpts["reiner"]["theorem-18-7"].frontmatter.status,
        ExcerptStatus::Verified
    );
}

#[test]
fn parses_page_ranges_and_rejects_control_bytes_in_excerpts() {
    assert_eq!(parse_page_range("83").unwrap(), (83, 83));
    assert_eq!(parse_page_range("76-84").unwrap(), (76, 84));
    assert!(parse_page_range("0").is_err());
    assert!(parse_page_range("85-80").is_err());

    let dir = tempfile::tempdir().unwrap();
    let pdf = dir.path().join("paper.pdf");
    fs::write(&pdf, b"%PDF-1.4\nfake").unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(add_local_pdf(dir.path(), &pdf, None, Some("paper"), false))
        .unwrap();

    let err = create_excerpt_with_body(
        dir.path(),
        "paper",
        "Lemma 1",
        Some("1"),
        Some(1),
        ExcerptStatus::Draft,
        Some("Let $\x08eta$ be a root."),
    )
    .unwrap_err();
    assert!(err.to_string().contains("0x08"));
}

#[test]
fn hydrates_local_pdfs_by_sha256_and_enforces_hash_on_attach() {
    let dir = tempfile::tempdir().unwrap();
    let inbox = tempfile::tempdir().unwrap();
    let pdf_orig = inbox.path().join("Kottwitz_Draft_v3.pdf");
    let pdf_other = inbox.path().join("unrelated.pdf");
    fs::write(&pdf_orig, b"%PDF-1.4\nkottwitz cocycle preprint\n").unwrap();
    fs::write(&pdf_other, b"%PDF-1.4\ncompletely different paper\n").unwrap();

    let rt = tokio::runtime::Runtime::new().unwrap();
    let (slug, entry) = rt
        .block_on(add_local_pdf(
            dir.path(),
            &pdf_orig,
            Some("Kottwitz Draft"),
            Some("kott5-local"),
            false,
        ))
        .unwrap();
    assert_eq!(slug, "kott5-local");
    let recorded_sha = entry.sha256.clone().unwrap();

    // Simulate fresh git clone where library/blobs/ is missing.
    let index_before = fs::read_to_string(dir.path().join("library/index.toml")).unwrap();
    fs::remove_dir_all(dir.path().join("library/blobs")).unwrap();
    assert!(!dir.path().join("library/blobs/kott5-local.pdf").exists());

    // Mismatched PDF is rejected by attach without --force.
    let err = rt
        .block_on(attach_local_pdf(
            dir.path(),
            "kott5-local",
            &pdf_other,
            false,
            false,
            false,
        ))
        .unwrap_err();
    assert!(err.to_string().contains("SHA-256 mismatch"));

    // Hash-matched hydration finds the file even under a different filename inside a subdir,
    // and leaves tracked `library/index.toml` byte-for-byte untouched!
    let renamed_dir = inbox.path().join("downloads");
    fs::create_dir_all(&renamed_dir).unwrap();
    let renamed_pdf = renamed_dir.join("totally_arbitrary_name.pdf");
    fs::copy(&pdf_orig, &renamed_pdf).unwrap();
    let hydrated = rt
        .block_on(hydrate_local_pdfs_from_paths(
            dir.path(),
            &[renamed_dir],
            false,
        ))
        .unwrap();
    assert_eq!(hydrated.len(), 1);
    assert_eq!(hydrated[0].0, "kott5-local");
    assert!(dir.path().join("library/blobs/kott5-local.pdf").is_file());
    assert_eq!(
        fs::read_to_string(dir.path().join("library/index.toml")).unwrap(),
        index_before
    );

    // --force attaches an updated revision and refreshes the recorded SHA-256.
    let (updated, matched) = rt
        .block_on(attach_local_pdf(
            dir.path(),
            "kott5-local",
            &pdf_other,
            false,
            true,
            false,
        ))
        .unwrap();
    assert!(!matched);
    assert_ne!(updated.sha256.as_deref(), Some(recorded_sha.as_str()));
}

#[test]
fn human_excerpt_verify_gate_blocks_non_tty_and_agent_envs() {
    // Non-TTY fails even with clean environment
    let err_tty = check_human_only_gate("source verify-excerpt", false, |_| None).unwrap_err();
    assert!(err_tty.to_string().contains("interactive terminal"));

    // Agent env vars fail even if stdin is a TTY
    for var in [
        "CLAUDECODE",
        "CODEX_SANDBOX",
        "GEMINI_CLI",
        "ANTIGRAVITY_AGENT",
    ] {
        let err_agent = check_human_only_gate("source verify-excerpt", true, |k| {
            if k == var { Some("1".into()) } else { None }
        })
        .unwrap_err();
        assert!(
            err_agent.to_string().contains(var),
            "expected {var} in error: {err_agent}"
        );
    }

    // Explicit "0"/"false" on an agent env does not false-trigger when on a real TTY
    assert!(
        check_human_only_gate("source verify-excerpt", true, |k| {
            if k == "CLAUDECODE" {
                Some("0".into())
            } else {
                None
            }
        })
        .is_ok()
    );
    assert!(check_human_only_gate("source verify-excerpt", true, |_| None).is_ok());
}

#[test]
fn verbatim_tex_match_auto_verifies_opened_tex_environments_and_rejects_slices() {
    let dir = tempfile::tempdir().unwrap();
    let tex_dir = dir.path().join("library/blobs/arxiv-test-src");
    fs::create_dir_all(&tex_dir).unwrap();
    fs::write(
        tex_dir.join("main.tex"),
        "\\newtheorem{myprop}[thm]{Proposition}\n\
         % \\begin{theorem}\n\
         % Commented out fake theorem that must never match.\n\
         % \\end{theorem}\n\
         \\begin{theorem}[Zanello, Prop. 2.2]\\label{thm:z22}\n\
         % inline comment inside theorem\n\
         For every integer $a \\ge 2$, the difference polynomial $D_{a,b,c,d}(q)$ has nonnegative coefficients.\n\
         \\end{theorem}\n\
         \\begin{lemma}\\label{lem:short}\n\
         $H^1(G, M) = 0$.\n\
         \\end{lemma}\n\
         \\begin{myprop}\n\
         Suppose $A$ is finite. Then $H^1(G, A) = 0$.\n\
         \\end{myprop}\n\
         \\begin{remark}\n\
         Conjecture 1.1 is false for all $n \\ge 5$ without the regularity hypothesis.\n\
         \\end{remark}\n\
         \\begin{conjecture}\n\
         Every unimodal polynomial of degree $d$ is log-concave.\n\
         \\end{conjecture}\n",
    )
    .unwrap();
    let mut idx = LibraryIndex::default();
    idx.sources.insert(
        "arxiv-test".into(),
        LibrarySource {
            kind: Some(SourceKind::Arxiv),
            arxiv_id: Some("1709.06187".into()),
            tex_dir: Some("blobs/arxiv-test-src".into()),
            ..test_source("Test arXiv Paper", SourceProvenance::OpenedTex)
        },
    );
    save_library_index(dir.path(), &idx).unwrap();

    // 1. Exact verbatim full theorem (with inline comment & \label stripped + ## Notes appended) -> auto-verified + receipt!
    let (s_ok, ok_path) = create_excerpt_with_body(
        dir.path(),
        "arxiv-test",
        "Theorem 1 verbatim",
        Some("2"),
        Some(2),
        ExcerptStatus::Draft,
        Some("For every integer $a \\ge 2$, the difference polynomial $D_{a,b,c,d}(q)$\nhas nonnegative coefficients.\n\n## Notes\n\nIn our thread notation, $D$ is `q_diff`."),
    )
    .unwrap();
    // 2. Short verbatim lemma (< 20 chars) -> auto-verified!
    let (s_short_lemma, _) = create_excerpt_with_body(
        dir.path(),
        "arxiv-test",
        "Short lemma",
        Some("3"),
        Some(3),
        ExcerptStatus::Draft,
        Some("$H^1(G, M) = 0$."),
    )
    .unwrap();
    // 3. Custom \newtheorem{myprop}{Proposition} full body -> auto-verified!
    let (s_custom_prop, _) = create_excerpt_with_body(
        dir.path(),
        "arxiv-test",
        "Custom prop",
        Some("4"),
        Some(4),
        ExcerptStatus::Draft,
        Some("Suppose $A$ is finite. Then $H^1(G, A) = 0$."),
    )
    .unwrap();
    // 4. Hypothesis-dropped interior slice of myprop -> stays Draft!
    let (s_dropped_hyp, _) = create_excerpt_with_body(
        dir.path(),
        "arxiv-test",
        "Dropped hypothesis",
        Some("4"),
        Some(4),
        ExcerptStatus::Draft,
        Some("Then $H^1(G, A) = 0$."),
    )
    .unwrap();
    // 5. 1-word alteration -> stays Draft!
    let (s_edit, _) = create_excerpt_with_body(
        dir.path(),
        "arxiv-test",
        "Theorem 1 edited",
        Some("2"),
        Some(2),
        ExcerptStatus::Draft,
        Some("For every integer $a \\ge 3$, the difference polynomial $D_{a,b,c,d}(q)$ has nonnegative coefficients."),
    )
    .unwrap();
    // 6. Remark prose -> stays Draft!
    let (s_remark, _) = create_excerpt_with_body(
        dir.path(),
        "arxiv-test",
        "Remark text",
        Some("5"),
        Some(5),
        ExcerptStatus::Draft,
        Some("Conjecture 1.1 is false for all $n \\ge 5$ without the regularity hypothesis."),
    )
    .unwrap();
    // 7. Bare conjecture body without \begin{conjecture} wrapper -> stays Draft!
    let (s_bare_conj, _) = create_excerpt_with_body(
        dir.path(),
        "arxiv-test",
        "Disguised conjecture",
        Some("6"),
        Some(6),
        ExcerptStatus::Draft,
        Some("Every unimodal polynomial of degree $d$ is log-concave."),
    )
    .unwrap();
    // 8. Explicitly framed conjecture -> auto-verified!
    let (s_framed_conj, _) = create_excerpt_with_body(
        dir.path(),
        "arxiv-test",
        "Framed conjecture",
        Some("6"),
        Some(6),
        ExcerptStatus::Draft,
        Some("\\begin{conjecture}\nEvery unimodal polynomial of degree $d$ is log-concave.\n\\end{conjecture}"),
    )
    .unwrap();

    let lib = load_library(dir.path());
    assert!(lib.is_excerpt_verified("arxiv-test", &s_ok));
    assert_eq!(
        lib.excerpt_receipts["arxiv-test"][&s_ok].method,
        ExcerptVerifyMethod::OpenedTexExact
    );
    assert!(
        lib.excerpts["arxiv-test"][&s_ok]
            .notes_section
            .contains("q_diff")
    );
    assert!(
        !lib.excerpts["arxiv-test"][&s_ok]
            .verbatim_body
            .contains("q_diff")
    );
    assert!(lib.is_excerpt_verified("arxiv-test", &s_short_lemma));
    assert!(lib.is_excerpt_verified("arxiv-test", &s_custom_prop));
    assert!(lib.is_excerpt_verified("arxiv-test", &s_framed_conj));

    assert!(!lib.is_excerpt_verified("arxiv-test", &s_dropped_hyp));
    assert!(!lib.is_excerpt_verified("arxiv-test", &s_edit));
    assert!(!lib.is_excerpt_verified("arxiv-test", &s_remark));
    assert!(!lib.is_excerpt_verified("arxiv-test", &s_bare_conj));

    // 9. Post-verification tamper of verbatim_body immediately invalidates verification!
    let tampered = fs::read_to_string(&ok_path)
        .unwrap()
        .replace("$a \\ge 2$", "$a \\ge 1$");
    fs::write(&ok_path, tampered).unwrap();
    let lib_after = load_library(dir.path());
    assert_eq!(
        lib_after.excerpts["arxiv-test"][&s_ok].frontmatter.status,
        ExcerptStatus::Verified
    );
    assert!(
        !lib_after.is_excerpt_verified("arxiv-test", &s_ok),
        "tampered verbatim body must invalidate verification receipt"
    );
    assert!(lib_after.is_excerpt_receipt_stale("arxiv-test", &s_ok));

    // 10. Forward-compatible extra fields preserve on round-trip, while corrupt receipts fail
    // closed (not verified, card-tainted, and never overwritten by backfill_excerpt_receipts).
    let rec_path = dir.path().join(format!(
        ".evidence/_excerpts/arxiv-test/{s_short_lemma}.json"
    ));
    let mut rec_val: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&rec_path).unwrap()).unwrap();
    rec_val["future_signed_by"] = serde_json::json!("Alice");
    fs::write(&rec_path, serde_json::to_string_pretty(&rec_val).unwrap()).unwrap();
    let lib_fwd = load_library(dir.path());
    assert!(lib_fwd.is_excerpt_verified("arxiv-test", &s_short_lemma));
    assert_eq!(
        lib_fwd.excerpt_receipts["arxiv-test"][&s_short_lemma]
            .extra
            .get("future_signed_by"),
        Some(&serde_json::json!("Alice"))
    );

    let corrupt_content = "{ not valid json";
    fs::write(&rec_path, corrupt_content).unwrap();
    let lib_bad = load_library(dir.path());
    assert!(lib_bad.has_invalid_excerpt_receipt("arxiv-test", &s_short_lemma));
    assert!(!lib_bad.is_excerpt_verified("arxiv-test", &s_short_lemma));
    assert_eq!(backfill_excerpt_receipts(dir.path()).unwrap(), 0);
    assert_eq!(
        fs::read_to_string(&rec_path).unwrap(),
        corrupt_content,
        "backfill must never overwrite an unreadable receipt file"
    );
}

#[test]
fn search_library_detailed_reports_per_source_counts_truncation_and_limit_zero() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("library/excerpts/src-a")).unwrap();
    fs::create_dir_all(root.join("library/cache")).unwrap();
    fs::create_dir_all(root.join("library/tex/src-b")).unwrap();
    fs::write(
        root.join("library/index.toml"),
        concat!(
            "[sources.src-a]\ncitation = \"Alpha\"\nprovenance = \"local_pdf\"\ntext_cache = \"cache/src-a.pages.txt\"\n",
            "[sources.src-b]\ncitation = \"Beta\"\nprovenance = \"opened_tex\"\ntex_dir = \"tex/src-b\"\n",
        ),
    )
    .unwrap();
    // Empty-body excerpt whose title matches (verifying empty-body Tier 1 fix)
    fs::write(
        root.join("library/excerpts/src-a/ex1.md"),
        "+++\ntitle = \"Spectral Theorem\"\nstatus = \"draft\"\n+++\n",
    )
    .unwrap();
    // Tier 2 tex hits in src-b (2 hits)
    fs::write(
        root.join("library/tex/src-b/main.tex"),
        "Spectral gap line one.\nSpectral gap line two.\n",
    )
    .unwrap();
    // Tier 3 pdf-cache hits in src-a (2 hits)
    fs::write(
        root.join("library/cache/src-a.pages.txt"),
        "=== PAGE 1 ===\nSpectral radius alpha.\nSpectral radius beta.\n",
    )
    .unwrap();

    // Full search preserves tier order (excerpt -> .tex -> pdf-cache)
    let full = search_library_detailed(root, "spectral", None, 20);
    assert_eq!(full.total_matches, 5);
    assert_eq!(full.hits.len(), 5);
    assert_eq!(full.hits[0].tier, "excerpt");
    assert_eq!(full.hits[1].tier, "tex");
    assert_eq!(full.hits[2].tier, "tex");
    assert_eq!(full.hits[3].tier, "pdf-cache");
    assert_eq!(full.per_source_counts.get("src-a"), Some(&3));
    assert_eq!(full.per_source_counts.get("src-b"), Some(&2));
    let full_sum = full.format_summary().unwrap();
    assert!(full_sum.contains("5 matches across 2 sources"));
    assert!(full_sum.contains("src-a: 3"));
    assert!(full_sum.contains("src-b: 2"));

    // Truncated search (`limit = 1`) still reports exact hidden counts across BOTH sources
    let trunc = search_library_detailed(root, "spectral", None, 1);
    assert_eq!(trunc.hits.len(), 1);
    assert_eq!(trunc.total_matches, 5);
    let trunc_sum = trunc.format_summary().unwrap();
    assert!(trunc_sum.contains("Showing 1 of 5 matches"));
    assert!(trunc_sum.contains("+2 more in src-a"));
    assert!(trunc_sum.contains("2 matches in src-b (not shown)"));

    // `--limit 0` must never report zero matches or panic
    let zero = search_library_detailed(root, "spectral", None, 0);
    assert!(zero.hits.is_empty());
    assert_eq!(zero.total_matches, 5);
    let zero_sum = zero.format_summary().unwrap();
    assert!(zero_sum.contains("Showing 0 of 5 matches"));
    assert!(zero_sum.contains("3 matches in src-a (not shown)"));
}

#[test]
fn non_arxiv_parsers_locators_and_ssrf_guard() {
    // Strict arXiv normalization (accepts HTTP/HTML/PDF/query/arXiv-DOI; rejects filenames & traversal)
    assert_eq!(
        normalize_arxiv_id("http://arxiv.org/pdf/2412.04241v2?context=math").as_deref(),
        Some("2412.04241v2")
    );
    assert_eq!(
        normalize_arxiv_id("https://arxiv.org/html/2412.04241v1#S2").as_deref(),
        Some("2412.04241v1")
    );
    assert_eq!(
        normalize_arxiv_id("10.48550/arXiv.2412.04241").as_deref(),
        Some("2412.04241")
    );
    assert_eq!(
        normalize_arxiv_id("math/0601001").as_deref(),
        Some("math/0601001")
    );
    assert_eq!(normalize_arxiv_id("2025.0314_lecture_notes.pdf"), None);
    assert_eq!(normalize_arxiv_id("notes/2025031_algebra.pdf"), None);
    assert_eq!(normalize_arxiv_id("2412.04241/../../evil"), None);
    assert_eq!(
        normalize_arxiv_id("https://evil.com/arxiv/2412.04241"),
        None
    );

    // DOI normalization
    assert_eq!(
        normalize_doi("doi:10.1007/978-1-4757-3849-0").as_deref(),
        Some("10.1007/978-1-4757-3849-0")
    );
    assert_eq!(
        normalize_doi("https://doi.org/10.2307/1970703").as_deref(),
        Some("10.2307/1970703")
    );
    assert_eq!(normalize_doi("not-a-doi"), None);

    // Stacks / Kerodon / Mathlib parsers
    assert_eq!(parse_stacks_tag("stacks:004z").as_deref(), Some("004Z"));
    assert_eq!(
        parse_stacks_tag("https://stacks.math.columbia.edu/tag/004Z").as_deref(),
        Some("004Z")
    );
    assert_eq!(
        parse_stacks_tag("https://stacks.math.columbia.edu/download/book.pdf"),
        None
    );
    assert_eq!(parse_kerodon_tag("kerodon:0003").as_deref(), Some("0003"));
    assert_eq!(
        parse_kerodon_tag("https://kerodon.net/tag/0003").as_deref(),
        Some("0003")
    );
    assert_eq!(
        parse_mathlib_ref("mathlib:Mathlib.Data.Nat.Prime#Nat.prime_def_lt"),
        Some((
            Some("Mathlib.Data.Nat.Prime".into()),
            "Nat.prime_def_lt".into()
        ))
    );
    assert_eq!(
        parse_mathlib_ref("mathlib:Nat.prime_def_lt"),
        Some((None, "Nat.prime_def_lt".into()))
    );
    assert_eq!(
        parse_mathlib_ref(
            "https://leanprover-community.github.io/mathlib4_docs/Mathlib/Data/Nat/Prime/Defs.html#Nat.prime_def_lt"
        ),
        Some((
            Some("Mathlib.Data.Nat.Prime.Defs".into()),
            "Nat.prime_def_lt".into()
        ))
    );

    // Generalized locator parsing
    let mk_src = |url: &str| LibrarySource {
        url: Some(url.into()),
        ..test_source("Ref", SourceProvenance::ExternalRef)
    };
    let stacks_src = mk_src("https://stacks.math.columbia.edu");
    let kerodon_src = mk_src("https://kerodon.net");
    let mathlib_src = mk_src("https://leanprover-community.github.io/mathlib4_docs");

    assert_eq!(
        parse_locator_input("0003", Some(&kerodon_src)),
        (None, None, Some("Tag 0003".into()))
    );
    assert_eq!(
        parse_locator_input("0003", None),
        (None, None, Some("0003".into()))
    );
    assert_eq!(
        parse_locator_input("p. 13", None),
        (Some("13".into()), Some(13), None)
    );
    assert_eq!(
        parse_locator_input("pp. 13–15", None),
        (Some("13-15".into()), Some(13), None)
    );
    assert_eq!(
        parse_locator_input("§II.5, p. 112", None),
        (None, Some(112), Some("§II.5, p. 112".into()))
    );
    assert_eq!(
        parse_locator_input("Prop. 4.1.2", None),
        (None, None, Some("Prop. 4.1.2".into()))
    );
    assert_eq!(
        parse_locator_input("App. A, pp. 42–45", None),
        (None, Some(42), Some("App. A, pp. 42–45".into()))
    );

    // Canonical excerpt URLs for grouped sources
    let mk_ex = |loc: &str| ExcerptFrontmatter {
        title: "T".into(),
        pages: None,
        page_start: None,
        locator: Some(loc.into()),
        status: ExcerptStatus::Draft,
        context: vec![],
        conventions: vec![],
        standing_assumptions: None,
        defaults: BTreeMap::new(),
        suspect: false,
        erratum: None,
        superseded_by: None,
    };
    assert_eq!(
        excerpt_canonical_url(&stacks_src, &mk_ex("Tag 004Z")).as_deref(),
        Some("https://stacks.math.columbia.edu/tag/004Z")
    );
    assert_eq!(
        excerpt_canonical_url(&kerodon_src, &mk_ex("Tag 0003")).as_deref(),
        Some("https://kerodon.net/tag/0003")
    );
    assert_eq!(
        excerpt_canonical_url(
            &mathlib_src,
            &mk_ex("Mathlib.Data.Nat.Prime#Nat.prime_def_lt")
        )
        .as_deref(),
        Some(
            "https://leanprover-community.github.io/mathlib4_docs/Mathlib/Data/Nat/Prime.html#Nat.prime_def_lt"
        )
    );

    // SSRF redirect guard: public HTTPS allowed; HTTP / loopback / private / link-local / IPv4-mapped blocked
    assert!(is_safe_public_https_url(
        &url::Url::parse("https://doi.org/10.1007/foo").unwrap()
    ));
    for blocked in [
        "http://doi.org/10.1007/foo",
        "https://localhost/foo",
        "https://127.0.0.1/foo",
        "https://169.254.169.254/latest/meta-data",
        "https://10.0.0.1/internal",
        "https://100.64.0.1/cgnat",
        "https://[::1]/foo",
        "https://[::ffff:127.0.0.1]/foo",
        "https://[fc00::1]/foo",
    ] {
        let u = url::Url::parse(blocked).unwrap();
        assert!(
            !is_safe_public_https_url(&u),
            "expected SSRF guard to block {blocked}"
        );
    }
}

#[test]
fn non_arxiv_ingestion_scanned_grouped_and_transcript_search() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let rt = tokio::runtime::Runtime::new().unwrap();

    // 1. Non-%PDF- file (.pptx) is rejected with conversion + transcript guidance
    let pptx = root.join("slides.pptx");
    fs::write(&pptx, b"PK\x03\x04not a pdf file").unwrap();
    let err = rt
        .block_on(add_local_pdf_with_options(
            root,
            &pptx,
            &PdfAddOptions::default(),
        ))
        .unwrap_err()
        .to_string();
    assert!(
        err.contains(".pptx") && err.contains("soffice") && err.contains("attach-transcript"),
        "unexpected non-PDF error: {err}"
    );

    // 2. Manual book reference creates ExternalRef with expects_pdf_blob() == false
    let (book_id, book_src) = add_reference_source(
        root,
        &ManualSourceOpts {
            id: Some("hartshorne"),
            kind: SourceKind::Book,
            citation: "R. Hartshorne, Algebraic Geometry, Springer (1977)",
            doi: Some("10.1007/978-1-4757-3849-0"),
            url: None,
            identifier: Some("ISBN 0-387-90244-9"),
            ref_note: Some("Chapter II–III standard reference."),
            bibtex: None,
            unrefereed: false,
            transcript: None,
        },
    )
    .unwrap();
    assert_eq!(book_id, "hartshorne");
    assert_eq!(book_src.provenance, SourceProvenance::ExternalRef);
    assert!(!book_src.expects_pdf_blob());
    assert_eq!(
        book_src.canonical_doi_url().as_deref(),
        Some("https://doi.org/10.1007/978-1-4757-3849-0")
    );

    // 3. Traversal source_id and non-%PDF- rejected by attach_local_pdf
    let minimal_pdf = root.join("minimal.pdf");
    fs::write(&minimal_pdf, b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\n%%EOF\n").unwrap();
    assert!(
        rt.block_on(attach_local_pdf(
            root,
            "../evil",
            &minimal_pdf,
            false,
            false,
            false
        ))
        .is_err()
    );
    assert!(
        rt.block_on(attach_local_pdf(
            root,
            "hartshorne",
            &pptx,
            false,
            false,
            false
        ))
        .is_err()
    );

    // 4. --scanned strips stale text cache and upgrades ExternalRef -> ScannedPdf
    fs::create_dir_all(root.join("library/cache")).unwrap();
    let stale_cache = root.join("library/cache/hartshorne.pages.txt");
    fs::write(&stale_cache, "=== PAGE 1 ===\ngarbled ocr\n").unwrap();
    let (attached_src, _) = rt
        .block_on(attach_local_pdf(
            root,
            "hartshorne",
            &minimal_pdf,
            false,
            true,
            true,
        ))
        .unwrap();
    assert_eq!(attached_src.provenance, SourceProvenance::ScannedPdf);
    assert!(attached_src.text_cache.is_none());
    assert!(!stale_cache.exists());

    // 5. Attaching a PDF to an UnrefereedPreprint MUST preserve UnrefereedPreprint
    let (unref_id, _) = add_reference_source(
        root,
        &ManualSourceOpts {
            id: Some("draft-preprint"),
            kind: SourceKind::Paper,
            citation: "Author, Draft Preprint (2025)",
            doi: None,
            url: None,
            identifier: None,
            ref_note: None,
            bibtex: None,
            unrefereed: true,
            transcript: None,
        },
    )
    .unwrap();
    let (unref_after, _) = rt
        .block_on(attach_local_pdf(
            root,
            &unref_id,
            &minimal_pdf,
            false,
            true,
            false,
        ))
        .unwrap();
    assert_eq!(unref_after.provenance, SourceProvenance::UnrefereedPreprint);

    // 6. BibTeX import deduplicates by DOI/slug without clobbering
    let bib = r#"
@book{HartshorneDup,
  author = {Hartshorne, Robin},
  title = {Algebraic Geometry},
  year = {1977},
  doi = {10.1007/978-1-4757-3849-0}
}
@article{SerreFAC,
  author = {Serre, Jean-Pierre},
  title = {Faisceaux alg{\'e}briques coh{\'e}rents},
  journal = {Ann. of Math.},
  year = {1955},
  doi = {10.2307/1969915}
}
"#;
    let rep = import_bibtex_str(root, bib, None, None, None, false).unwrap();
    assert_eq!(rep.added.len(), 1);
    assert_eq!(rep.added[0].0, "serrefac");
    assert_eq!(rep.skipped.len(), 1);
    assert!(rep.skipped[0].1.contains("hartshorne"));

    // 7. Grouped Stacks / Mathlib excerpts share one source and avoid 48-char slug collision
    let st1 = add_grouped_reference_excerpt(
        root,
        &GroupedRefTarget::Stacks { tag: "004Z".into() },
        None,
        None,
        None,
    )
    .unwrap();
    assert_eq!(st1.source_id, "stacks-project");
    assert_eq!(st1.excerpt_slug.as_deref(), Some("tag-004z"));
    assert!(!st1.reused_excerpt);
    let st2 = add_grouped_reference_excerpt(
        root,
        &GroupedRefTarget::Stacks { tag: "004Z".into() },
        None,
        None,
        None,
    )
    .unwrap();
    assert!(st2.reused_excerpt);
    assert_eq!(st2.excerpt_slug.as_deref(), Some("tag-004z"));

    let ml1 = add_grouped_reference_excerpt(
        root,
        &GroupedRefTarget::Mathlib {
            module: Some("Mathlib.Algebra.Category.ModuleCat.Sheaf.Abelian".into()),
            decl: "ModuleCat.Sheaf.first_long_theorem_name".into(),
        },
        None,
        None,
        None,
    )
    .unwrap();
    let ml2 = add_grouped_reference_excerpt(
        root,
        &GroupedRefTarget::Mathlib {
            module: Some("Mathlib.Algebra.Category.ModuleCat.Sheaf.Abelian".into()),
            decl: "ModuleCat.Sheaf.second_long_theorem_name".into(),
        },
        None,
        None,
        None,
    )
    .unwrap();
    assert_eq!(ml1.source_id, "mathlib4");
    assert_eq!(ml2.source_id, "mathlib4");
    assert!(!ml2.reused_excerpt);
    assert_ne!(
        ml1.excerpt_slug, ml2.excerpt_slug,
        "two distinct declarations in the same long Mathlib module must not collide"
    );

    // 8. Tracked transcript: rejects >5MB, supports self-attach, and searches anchored sections + fence-aware headings
    let big_tr = root.join("huge.md");
    fs::write(&big_tr, vec![b'a'; 5 * 1024 * 1024 + 1]).unwrap();
    assert!(attach_transcript(root, "serrefac", &big_tr).is_err());

    let tr_src = root.join("fac_notes.md");
    fs::write(
        &tr_src,
        concat!(
            "# Cohomology Overview\n\n",
            "```python\n# fake_heading_inside_code\nprint('ok')\n```\n\n",
            "=== SLIDE 4 ===\nSerre vanishing holds for coherent sheaves.\n\n",
            "=== TIME 14:22 ===\nQuasicoherent sheaves extend cleanly.\n\n",
            "=== SECTION 2.1 ===\nDirect image preserves coherence.\n",
        ),
    )
    .unwrap();
    let dest_tr = attach_transcript(root, "serrefac", &tr_src).unwrap();
    assert!(dest_tr.is_file());
    // Self-attach must succeed without truncating the transcript
    let dest_self = attach_transcript(root, "serrefac", &dest_tr).unwrap();
    assert_eq!(dest_self, dest_tr);
    assert!(fs::read_to_string(&dest_tr).unwrap().contains("SLIDE 4"));

    // Heading text itself is searchable, while code fence `#` is not treated as a heading
    let hit_heading = search_library_detailed(root, "Cohomology Overview", Some("serrefac"), 10);
    assert_eq!(hit_heading.hits.len(), 1);
    assert_eq!(hit_heading.hits[0].tier, "transcript");
    assert_eq!(hit_heading.hits[0].location, "Cohomology Overview");

    let hit_slide = search_library_detailed(root, "Serre vanishing", Some("serrefac"), 10);
    assert_eq!(hit_slide.hits.len(), 1);
    assert_eq!(hit_slide.hits[0].location, "slide 4");

    let hit_time = search_library_detailed(root, "Quasicoherent", Some("serrefac"), 10);
    assert_eq!(hit_time.hits.len(), 1);
    assert_eq!(hit_time.hits[0].location, "time 14:22");

    let hit_sec = search_library_detailed(root, "Direct image", Some("serrefac"), 10);
    assert_eq!(hit_sec.hits.len(), 1);
    assert_eq!(hit_sec.hits[0].location, "section 2.1");

    let hit_code = search_library_detailed(root, "print('ok')", Some("serrefac"), 10);
    assert_eq!(hit_code.hits.len(), 1);
    assert_eq!(
        hit_code.hits[0].location, "Cohomology Overview",
        "comment inside fenced code block must not override current Markdown heading"
    );
}

#[test]
fn edit_library_source_migrates_legacy_pdf_url_guards_hosts_and_parse_errors() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    crate::workspace::init_workspace(root, "lib-edit", "t1", VerificationMode::Informal).unwrap();

    // 1. Seed a legacy URL-downloaded PDF source (`kind = None`, `doi = None`, `pdf_url = None`)
    //    where `url` holds the PDF link; editing `kind`, `doi`, and `url` must migrate `pdf_url` first.
    let mut idx = LibraryIndex::default();
    idx.sources.insert(
        "legacy-pdf".to_string(),
        LibrarySource {
            url: Some("https://example.org/paper.pdf".to_string()),
            identifier: Some("ISBN-OLD".to_string()),
            pdf_blob: Some("blobs/legacy-pdf.pdf".to_string()),
            sha256: Some("deadbeef".to_string()),
            transcript: Some("transcripts/legacy-pdf.md".to_string()),
            ref_note: "old note".to_string(),
            ..test_source("Old Citation (2020)", SourceProvenance::LocalPdf)
        },
    );
    save_library_index(root, &idx).unwrap();

    let (updated, cit_changed) = edit_library_source(
        root,
        "legacy-pdf",
        &EditSourceOpts {
            citation: Some("Updated Citation (2025)"),
            kind: Some(SourceKind::Book),
            doi: Some("10.1007/978-1-4757-3849-0"),
            url: Some("https://example.org/landing"),
            identifier: Some(""),
            ref_note: Some("revised edition"),
        },
    )
    .unwrap();
    assert!(cit_changed);
    assert_eq!(updated.citation, "Updated Citation (2025)");
    assert_eq!(updated.kind, Some(SourceKind::Book));
    assert_eq!(updated.doi.as_deref(), Some("10.1007/978-1-4757-3849-0"));
    assert_eq!(
        updated.identifier, None,
        "blank identifier should clear to None"
    );
    assert_eq!(updated.url.as_deref(), Some("https://example.org/landing"));
    assert_eq!(
        updated.pdf_url.as_deref(),
        Some("https://example.org/paper.pdf"),
        "legacy PDF download URL must migrate to pdf_url before url/kind/doi change"
    );
    // Blank DOI clears back to None without losing migrated `pdf_url`
    let (cleared, cit_changed_2) = edit_library_source(
        root,
        "legacy-pdf",
        &EditSourceOpts {
            doi: Some("  "),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(!cit_changed_2);
    assert_eq!(cleared.doi, None, "blank DOI should clear to None");
    assert_eq!(
        cleared.pdf_url.as_deref(),
        Some("https://example.org/paper.pdf")
    );
    assert_eq!(updated.provenance, SourceProvenance::LocalPdf);
    assert_eq!(updated.sha256.as_deref(), Some("deadbeef"));
    assert_eq!(updated.pdf_blob.as_deref(), Some("blobs/legacy-pdf.pdf"));
    assert_eq!(
        updated.transcript.as_deref(),
        Some("transcripts/legacy-pdf.md")
    );

    // Reject unsafe URL schemes
    let xss_err = edit_library_source(
        root,
        "legacy-pdf",
        &EditSourceOpts {
            url: Some("javascript:alert(1)"),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(xss_err.to_string().contains("http"));

    // 2. Canonical host guard on Stacks Project grouped source
    add_grouped_reference_excerpt(
        root,
        &GroupedRefTarget::Stacks {
            tag: "004Z".to_string(),
        },
        None,
        None,
        None,
    )
    .unwrap();
    let host_err = edit_library_source(
        root,
        "stacks-project",
        &EditSourceOpts {
            url: Some("https://example.org/not-stacks"),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(host_err.to_string().contains("stacks.math.columbia.edu"));
    let (st_ok, cit_ch2) = edit_library_source(
        root,
        "stacks-project",
        &EditSourceOpts {
            ref_note: Some("Standard reference"),
            ..Default::default()
        },
    )
    .unwrap();
    assert!(!cit_ch2);
    assert_eq!(st_ok.ref_note, "Standard reference");

    // 3. Refuse editing when `library/index.toml` has parse errors
    fs::write(root.join("library/index.toml"), "not valid = [ toml").unwrap();
    let parse_err = edit_library_source(
        root,
        "legacy-pdf",
        &EditSourceOpts {
            ref_note: Some("should fail"),
            ..Default::default()
        },
    )
    .unwrap_err();
    assert!(parse_err.to_string().contains("parse errors"));
}

#[test]
fn duplicate_id_rejection_strict_host_guards_and_suspect_skip_in_next_unverified() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    crate::workspace::init_workspace(root, "lib-hardening", "t1", VerificationMode::Informal)
        .unwrap();

    // 1. Adding a manual reference with an existing `--id` must fail instead of overwriting a scanned PDF
    let pdf = root.join("scan.pdf");
    fs::write(&pdf, b"%PDF-1.4\nscan").unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(add_local_pdf_with_options(
        root,
        &pdf,
        &PdfAddOptions {
            citation: Some("Scanned Notes (2024)"),
            explicit_id: Some("scan1"),
            scanned: true,
            ..Default::default()
        },
    ))
    .unwrap();
    let dup_err = add_reference_source(
        root,
        &ManualSourceOpts {
            id: Some("scan1"),
            kind: SourceKind::Book,
            citation: "Attempted Overwrite",
            doi: None,
            url: None,
            identifier: None,
            ref_note: None,
            bibtex: None,
            unrefereed: false,
            transcript: None,
        },
    )
    .unwrap_err();
    assert!(dup_err.to_string().contains("already exists"));
    let lib_after = load_library(root);
    assert_eq!(
        lib_after.index.sources["scan1"].provenance,
        SourceProvenance::ScannedPdf
    );
    assert!(lib_after.index.sources["scan1"].pdf_blob.is_some());

    // 2. Host parsing blocks substring spoofing and prevents hijacking unrelated source URLs
    add_grouped_reference_excerpt(
        root,
        &GroupedRefTarget::Stacks {
            tag: "004Z".to_string(),
        },
        None,
        None,
        None,
    )
    .unwrap();
    assert!(
        edit_library_source(
            root,
            "stacks-project",
            &EditSourceOpts {
                url: Some("https://evil.test/stacks.math.columbia.edu"),
                ..Default::default()
            },
        )
        .is_err()
    );
    let (_, unrelated) = add_reference_source(
        root,
        &ManualSourceOpts {
            id: Some("notes-about-kerodon"),
            kind: SourceKind::Notes,
            citation: "Personal Notes",
            doi: None,
            url: Some("https://example.org/notes/kerodon.net-summary"),
            identifier: None,
            ref_note: None,
            bibtex: None,
            unrefereed: false,
            transcript: None,
        },
    )
    .unwrap();
    let fm = ExcerptFrontmatter {
        title: "Section 004Z".into(),
        pages: None,
        page_start: None,
        locator: Some("004Z".into()),
        status: ExcerptStatus::Draft,
        suspect: false,
        erratum: None,
        superseded_by: None,
        context: Vec::new(),
        conventions: Vec::new(),
        standing_assumptions: None,
        defaults: BTreeMap::new(),
    };
    assert_eq!(
        excerpt_canonical_url(&unrelated, &fm).as_deref(),
        Some("https://example.org/notes/kerodon.net-summary"),
        "unrelated source URL must not be hijacked to kerodon.net"
    );

    // 3. `next_unverified_excerpt` skips `suspect = true` drafts to stay aligned with `Todo`
    create_excerpt_with_meta(
        root,
        "scan1",
        "Alpha",
        CreateExcerptOpts {
            locator: Some("p. 1"),
            body: Some("A"),
            ..CreateExcerptOpts::default()
        },
    )
    .unwrap();
    create_excerpt_with_meta(
        root,
        "scan1",
        "Beta Suspect",
        CreateExcerptOpts {
            locator: Some("p. 2"),
            body: Some("B"),
            ..CreateExcerptOpts::default()
        },
    )
    .unwrap();
    set_excerpt_suspect(root, "scan1", "beta-suspect", true).unwrap();
    create_excerpt_with_meta(
        root,
        "scan1",
        "Gamma",
        CreateExcerptOpts {
            locator: Some("p. 3"),
            body: Some("G"),
            ..CreateExcerptOpts::default()
        },
    )
    .unwrap();
    let lib = load_library(root);
    let next = lib.next_unverified_excerpt("scan1", "alpha");
    assert_eq!(
        next,
        Some(("scan1".to_string(), "gamma".to_string())),
        "next_unverified_excerpt must skip suspect excerpts"
    );
}

#[test]
fn set_excerpt_suspect_with_reason_preserves_verbatim_hash_across_headings() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    crate::workspace::init_workspace(root, "sus-reason", "t1", VerificationMode::Informal).unwrap();
    add_reference_source(
        root,
        &ManualSourceOpts {
            id: Some("paper"),
            kind: SourceKind::Paper,
            citation: "Paper (2025)",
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
    let raw_body = "For all $n \\ge 1$, $f(n) > 0$.\n\n## Notes (unhashed)\n\nInitial remark.\n\n## Appendix\n\nAssuming $f$ is continuous.\n";
    let (slug, _) = create_excerpt_with_meta(
        root,
        "paper",
        "Positivity Lemma",
        CreateExcerptOpts {
            locator: Some("p. 4"),
            initial_status: ExcerptStatus::Verified,
            body: Some(raw_body),
            ..CreateExcerptOpts::default()
        },
    )
    .unwrap();
    let before = load_library(root);
    let before_ex = &before.excerpts["paper"][&slug];
    let before_hash = excerpt_body_hash(&before_ex.verbatim_body);
    assert!(before.is_excerpt_verified("paper", &slug));

    // Multiline reason attempting heading injection collapses into single line inside `## Notes`
    set_excerpt_suspect_with_reason(
        root,
        "paper",
        &slug,
        true,
        Some("fails at p = 2\n## Injected\nspoofed text"),
    )
    .unwrap();
    let after = load_library(root);
    let after_ex = &after.excerpts["paper"][&slug];
    assert!(after_ex.frontmatter.suspect);
    assert_eq!(excerpt_body_hash(&after_ex.verbatim_body), before_hash);
    assert!(after.is_excerpt_verified("paper", &slug));
    assert!(!after.is_excerpt_receipt_stale("paper", &slug));
    assert!(
        after_ex
            .notes_section
            .contains("fails at p = 2 ## Injected spoofed text")
    );
    assert!(!after_ex.verbatim_body.contains("spoofed text"));
    assert!(
        after_ex
            .verbatim_body
            .contains("Assuming $f$ is continuous.")
    );

    // Clearing with optional reason also appends cleanly without breaking receipt
    set_excerpt_suspect_with_reason(
        root,
        "paper",
        &slug,
        false,
        Some("confirmed char 0 standing assumption on p. 1"),
    )
    .unwrap();
    let cleared = load_library(root);
    let cleared_ex = &cleared.excerpts["paper"][&slug];
    assert!(!cleared_ex.frontmatter.suspect);
    assert_eq!(excerpt_body_hash(&cleared_ex.verbatim_body), before_hash);
    assert!(
        cleared_ex.notes_section.contains("Suspect cleared")
            && cleared_ex
                .notes_section
                .contains("confirmed char 0 standing assumption")
    );
}

#[test]
fn parse_http_host_and_path_handles_idn_utf8_without_panicking() {
    let parsed = parse_http_host_and_path("http://ümlaut.de/paper.pdf").unwrap();
    assert_eq!(parsed.0, "xn--mlaut-jva.de");
    assert_eq!(parsed.1, "/paper.pdf");
    let parsed_https = parse_http_host_and_path("HTTPS://Ä.example/path").unwrap();
    assert_eq!(parsed_https.0, "xn--4ca.example");
    assert_eq!(parsed_https.1, "/path");
    assert!(parse_http_host_and_path("ftp://ümlaut.de").is_none());

    // Backslash-authority trick must resolve to `evil.com`, never `stacks.math.columbia.edu`.
    let spoof = "https://evil.com\\@stacks.math.columbia.edu/tag/004Z";
    let spoof_parsed = parse_http_host_and_path(spoof).unwrap();
    assert_eq!(spoof_parsed.0, "evil.com");
    assert!(
        parse_stacks_tag(spoof).is_none(),
        "backslash-authority spoof must not parse as Stacks tag"
    );
}

#[tokio::test]
async fn resolve_local_pdf_blob_supports_symlinks_force_reattach_and_confines_paths() {
    let dir = tempfile::tempdir().unwrap();
    let ext_dir = tempfile::tempdir().unwrap();
    crate::workspace::init_workspace(dir.path(), "demo", "t1", VerificationMode::Hybrid).unwrap();
    let ext_pdf = ext_dir.path().join("external-book.pdf");
    fs::write(&ext_pdf, b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\n%%EOF\n").unwrap();

    let (slug, src) = add_local_pdf(
        dir.path(),
        &ext_pdf,
        None,
        Some("ext-book"),
        true, // --symlink
    )
    .await
    .unwrap();
    assert_eq!(slug, "ext-book");

    // Read-only blob resolver succeeds for legitimate --symlink external PDFs.
    let resolved = resolve_local_pdf_blob(dir.path(), &slug, &src).unwrap();
    assert_eq!(resolved, ext_pdf.canonicalize().unwrap());

    // Hostile index entries pointing outside library/blobs/ MUST fail closed.
    let mut hostile_index = src.clone();
    hostile_index.pdf_blob = Some("index.toml".into());
    assert!(resolve_local_pdf_blob(dir.path(), &slug, &hostile_index).is_err());
    let mut hostile_trav = src.clone();
    hostile_trav.pdf_blob = Some("blobs/../index.toml".into());
    assert!(resolve_local_pdf_blob(dir.path(), &slug, &hostile_trav).is_err());

    // Deleting external target turns the blob into a broken symlink; attach_local_pdf --force
    // MUST unlink the broken symlink cleanly and attach a replacement PDF!
    fs::remove_file(&ext_pdf).unwrap();
    assert!(resolve_local_pdf_blob(dir.path(), &slug, &src).is_err());
    let ext_pdf2 = ext_dir.path().join("replacement.pdf");
    fs::write(&ext_pdf2, b"%PDF-1.5\n2 0 obj\n<<>>\nendobj\n%%EOF\n").unwrap();
    let (reattached, matched) = attach_local_pdf(dir.path(), &slug, &ext_pdf2, true, true, false)
        .await
        .unwrap();
    assert!(!matched);
    let resolved2 = resolve_local_pdf_blob(dir.path(), &slug, &reattached).unwrap();
    assert_eq!(resolved2, ext_pdf2.canonicalize().unwrap());
}

#[tokio::test]
async fn library_ssrf_guard_rejects_private_and_non_https_urls() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    crate::workspace::init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();

    for bad in [
        "https://[::ffff:100.64.0.1]/paper.pdf",
        "https://[::ffff:127.0.0.1]/paper.pdf",
        "https://100.64.0.1/paper.pdf",
        "https://169.254.169.254/latest/meta-data",
        "http://example.com/paper.pdf",
    ] {
        assert!(!is_safe_public_https_url(&url::Url::parse(bad).unwrap()));
        let add_err = add_url_pdf_with_options(root, bad, &PdfAddOptions::default())
            .await
            .unwrap_err()
            .to_string();
        assert!(
            add_err.contains("refusing to fetch non-HTTPS or private/loopback PDF URL"),
            "add_url_pdf must reject {bad} at SSRF guard, got: {add_err}"
        );
        let src = LibrarySource {
            kind: Some(SourceKind::Pdf),
            pdf_url: Some(bad.into()),
            pdf_blob: Some("blobs/bad.pdf".into()),
            ..test_source("Bad", SourceProvenance::LocalPdf)
        };
        let hyd_err = hydrate_url_pdf(root, "bad-src", &src)
            .await
            .unwrap_err()
            .to_string();
        assert!(
            hyd_err.contains("refusing to hydrate non-HTTPS or private/loopback PDF URL"),
            "hydrate_url_pdf must reject {bad} at SSRF guard, got: {hyd_err}"
        );
    }

    // `persist_url_pdf_bytes` (used by `add_url_pdf_with_options`) preserves `opts.url` and
    // attaches `opts.transcript`, while filtering unsafe URL schemes.
    let tr_src = dir.path().join("lecture_notes.md");
    fs::write(&tr_src, "# Page 1\nMain theorem statement.\n").unwrap();
    let mut idx = load_library_index_strict(root).unwrap();
    let persisted = ingest::persist_url_pdf_bytes(
        root,
        &mut idx,
        "url-paper",
        "paper",
        "https://example.org/paper.pdf",
        b"%PDF-1.4\n%%EOF\n",
        &PdfAddOptions {
            citation: Some("Author (2025), Online Paper"),
            url: Some("https://example.org/landing"),
            transcript: Some(&tr_src),
            scanned: true,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(
        persisted.url.as_deref(),
        Some("https://example.org/landing")
    );
    assert_eq!(
        persisted.pdf_url.as_deref(),
        Some("https://example.org/paper.pdf")
    );
    assert_eq!(
        persisted.transcript.as_deref(),
        Some("transcripts/url-paper.md")
    );
    assert!(root.join("library/transcripts/url-paper.md").is_file());
    let mut idx2 = load_library_index_strict(root).unwrap();
    let unsafe_url_entry = ingest::persist_url_pdf_bytes(
        root,
        &mut idx2,
        "url-paper-2",
        "paper2",
        "https://example.org/paper2.pdf",
        b"%PDF-1.4\n% paper2\n%%EOF\n",
        &PdfAddOptions {
            url: Some("javascript:alert(1)"),
            scanned: true,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    assert_eq!(unsafe_url_entry.url, None);

    // Duplicate PDF bytes must be rejected by SHA-256 dedup before writing a duplicate blob.
    let mut idx3 = load_library_index_strict(root).unwrap();
    let dup_err = ingest::persist_url_pdf_bytes(
        root,
        &mut idx3,
        "url-paper-dup",
        "dup",
        "https://example.org/dup.pdf",
        b"%PDF-1.4\n%%EOF\n",
        &PdfAddOptions {
            scanned: true,
            ..Default::default()
        },
    )
    .await
    .unwrap_err();
    assert!(
        dup_err
            .to_string()
            .contains("already registered as `url-paper`")
    );
    assert!(!root.join("library/blobs/url-paper-dup.pdf").exists());
}

#[tokio::test]
async fn library_index_confinement_strict_writers_ssrf_and_safe_arxiv_unpack() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    crate::workspace::init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();

    // 2. Hostile tex_dir / pdf_blob / text_cache / invalid slug fail closed and never wipe excerpts.
    fs::create_dir_all(root.join("library/excerpts/keep")).unwrap();
    fs::write(
        root.join("library/excerpts/keep/important.md"),
        "+++\ntitle = \"Important\"\nstatus = \"draft\"\n+++\n\nKeep me.\n",
    )
    .unwrap();
    let hostile_arxiv = LibrarySource {
        kind: Some(SourceKind::Arxiv),
        arxiv_id: Some("2401.00001".into()),
        pdf_blob: Some("index.toml".into()),
        tex_dir: Some("excerpts".into()),
        text_cache: Some("index.toml".into()),
        ..test_source("Hostile", SourceProvenance::OpenedTex)
    };
    assert!(
        hydrate_arxiv_source(root, "hostile", &hostile_arxiv)
            .await
            .is_err()
    );
    assert!(
        root.join("library/excerpts/keep/important.md").is_file(),
        "hostile tex_dir must never delete library/excerpts"
    );
    fs::write(
        root.join("library/index.toml"),
        "[sources.\"../evil\"]\ncitation = \"Bad\"\nprovenance = \"external_ref\"\n\n[sources.hostile]\ncitation = \"Hostile\"\nprovenance = \"opened_tex\"\npdf_blob = \"index.toml\"\ntex_dir = \"excerpts\"\ntext_cache = \"index.toml\"\n",
    )
    .unwrap();
    let lib_hostile = load_library(root);
    assert!(!lib_hostile.index.sources.contains_key("../evil"));
    assert!(
        lib_hostile
            .parse_errors
            .iter()
            .any(|e| e.contains("../evil"))
    );
    assert!(
        lib_hostile
            .parse_errors
            .iter()
            .any(|e| e.contains("pdf_blob"))
    );
    assert!(
        lib_hostile
            .parse_errors
            .iter()
            .any(|e| e.contains("tex_dir"))
    );
    assert!(
        lib_hostile
            .parse_errors
            .iter()
            .any(|e| e.contains("text_cache"))
    );
    let search_rep = search_library(root, "citation", None, 20);
    assert!(
        search_rep.is_empty(),
        "hostile text_cache = index.toml must not be searched"
    );

    // 3. Malformed library/index.toml fails closed across writers without overwriting the file.
    let corrupt = "[[[broken toml\n";
    fs::write(root.join("library/index.toml"), corrupt).unwrap();
    let sample_pdf = root.join("hartshorne.pdf");
    fs::write(&sample_pdf, b"%PDF-1.4\n1 0 obj\n<<>>\nendobj\n%%EOF\n").unwrap();
    let sample_tr = root.join("notes.md");
    fs::write(&sample_tr, "# Transcript\nHello\n").unwrap();
    assert!(
        add_local_pdf(root, &sample_pdf, None, None, false)
            .await
            .is_err()
    );
    assert!(
        import_bibtex_str(
            root,
            "@book{hartshorne, author={R. Hartshorne}, title={AG}, year={1977}}",
            None,
            None,
            None,
            false
        )
        .is_err()
    );
    assert!(
        add_grouped_reference_excerpt(
            root,
            &GroupedRefTarget::Stacks { tag: "004Z".into() },
            None,
            None,
            None
        )
        .is_err()
    );
    assert!(
        add_reference_source(
            root,
            &ManualSourceOpts {
                id: Some("x"),
                kind: SourceKind::Book,
                citation: "Test Book",
                doi: None,
                url: None,
                identifier: None,
                ref_note: None,
                bibtex: None,
                unrefereed: false,
                transcript: None,
            }
        )
        .is_err()
    );
    assert!(
        edit_library_source(
            root,
            "x",
            &EditSourceOpts {
                citation: Some("New"),
                ..Default::default()
            }
        )
        .is_err()
    );
    assert!(
        attach_local_pdf(root, "x", &sample_pdf, false, false, false)
            .await
            .is_err()
    );
    assert!(attach_transcript(root, "x", &sample_tr).is_err());
    assert_eq!(
        fs::read_to_string(root.join("library/index.toml")).unwrap(),
        corrupt,
        "malformed library/index.toml must never be wiped by writers"
    );

    // 4. Clean index: unrelated broken excerpt does NOT block index edits; duplicate --id rejected;
    //    PDF without --id allocates `hartshorne-2` instead of clobbering ExternalRef `hartshorne`.
    fs::remove_file(root.join("library/index.toml")).unwrap();
    fs::create_dir_all(root.join("library/excerpts/broken")).unwrap();
    fs::write(
        root.join("library/excerpts/broken/bad.md"),
        "not frontmatter",
    )
    .unwrap();
    let (ref_slug, _) = add_reference_source(
        root,
        &ManualSourceOpts {
            id: Some("hartshorne"),
            kind: SourceKind::Book,
            citation: "R. Hartshorne, Algebraic Geometry",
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
    assert_eq!(ref_slug, "hartshorne");
    assert!(
        add_local_pdf(root, &sample_pdf, None, Some("hartshorne"), false)
            .await
            .is_err(),
        "explicit --id collision must fail closed"
    );
    let (auto_slug, _) = add_local_pdf(root, &sample_pdf, None, None, false)
        .await
        .unwrap();
    assert_eq!(
        auto_slug, "hartshorne-2",
        "auto slug must avoid colliding with existing ExternalRef entry"
    );
    let idx_now = load_library_index_strict(root).unwrap();
    assert_eq!(
        idx_now.sources["hartshorne"].provenance,
        SourceProvenance::ExternalRef
    );

    // 5. Safe tar extraction: drops symlinks, rejects `../` traversal, extracts valid `.tex`,
    //    and TeX walkers ignore symlinks.
    fn make_tar_entry(name: &str, typeflag: u8, linkname: &str, data: &[u8]) -> Vec<u8> {
        let mut hdr = [0u8; 512];
        hdr[..name.len()].copy_from_slice(name.as_bytes());
        hdr[100..107].copy_from_slice(b"0000644");
        hdr[108..115].copy_from_slice(b"0000000");
        hdr[116..123].copy_from_slice(b"0000000");
        let sz = format!("{:011o}", data.len());
        hdr[124..135].copy_from_slice(sz.as_bytes());
        hdr[136..147].copy_from_slice(b"00000000000");
        hdr[148..156].copy_from_slice(b"        ");
        hdr[156] = typeflag;
        hdr[157..157 + linkname.len()].copy_from_slice(linkname.as_bytes());
        hdr[257..263].copy_from_slice(b"ustar\0");
        hdr[263..265].copy_from_slice(b"00");
        let cksum: u64 = hdr.iter().map(|&b| u64::from(b)).sum();
        let ck = format!("{cksum:06o}\0 ");
        hdr[148..156].copy_from_slice(ck.as_bytes());
        let mut out = hdr.to_vec();
        out.extend_from_slice(data);
        let rem = data.len() % 512;
        if rem != 0 {
            out.extend(std::iter::repeat_n(0u8, 512 - rem));
        }
        out
    }

    let mut tar_with_symlink = Vec::new();
    tar_with_symlink.extend_from_slice(&make_tar_entry(
        "main.tex",
        b'0',
        "",
        b"\\documentclass{article}\\begin{document}Hello\\end{document}",
    ));
    tar_with_symlink.extend_from_slice(&make_tar_entry("leak.tex", b'2', "../../../../.env", b""));
    tar_with_symlink.extend_from_slice(&[0u8; 1024]);

    let unpack_dir = root.join("library/blobs/tar-test-src");
    let ok = unpack_arxiv_eprint_safe(&tar_with_symlink, &unpack_dir)
        .await
        .unwrap();
    assert!(ok);
    assert!(unpack_dir.join("main.tex").is_file());
    assert!(
        unpack_dir.join("leak.tex").symlink_metadata().is_err(),
        "symlink tar entry must never be extracted"
    );

    let mut tar_with_traversal = Vec::new();
    tar_with_traversal.extend_from_slice(&make_tar_entry("../escaped.tex", b'0', "", b"evil"));
    tar_with_traversal.extend_from_slice(&[0u8; 1024]);
    let unpack_trav = root.join("library/blobs/tar-trav-src");
    assert!(
        unpack_arxiv_eprint_safe(&tar_with_traversal, &unpack_trav)
            .await
            .is_err(),
        "path traversal tar entry must fail closed"
    );
    assert!(!root.join("library/blobs/escaped.tex").exists());

    #[cfg(unix)]
    {
        let secret = root.join("secret_outside.tex");
        fs::write(&secret, "TOP_SECRET_MARKER").unwrap();
        let sym_dir = root.join("library/blobs/symwalk-src");
        fs::create_dir_all(&sym_dir).unwrap();
        std::os::unix::fs::symlink(&secret, sym_dir.join("leak.tex")).unwrap();
        assert!(!dir_has_tex_files(&sym_dir));
        let mut collected = Vec::new();
        collect_tex_files(&sym_dir, 0, &mut collected);
        assert!(collected.is_empty());
        let mut rep = SearchReport::default();
        search_tex_dir_for_test(&sym_dir, "symwalk", "top_secret_marker", 10, &mut rep);
        assert!(rep.hits.is_empty());
    }
}

#[test]
fn split_and_append_excerpt_notes_respect_fences_indentation_and_word_boundaries() {
    let body = "\
Main verbatim theorem.

```md
## Notes
This fenced heading is part of the verbatim quote.
```

    ## Notes
Indented 4 spaces is a code block, not a heading.

## Notes2
Not a word-boundary match for Notes.

## Notes (errata)
First note line.

```md
## Statement
Fenced heading inside notes must stay inside notes.
```

Trailing note after fence.
";
    let (verbatim, notes) = split_excerpt_body(body);
    assert!(verbatim.contains("Main verbatim theorem."));
    assert!(verbatim.contains("This fenced heading is part of the verbatim quote."));
    assert!(verbatim.contains("Indented 4 spaces is a code block"));
    assert!(verbatim.contains("## Notes2"));
    assert!(!verbatim.contains("First note line."));
    assert!(!verbatim.contains("Fenced heading inside notes"));
    assert!(!verbatim.contains("Trailing note after fence."));
    assert!(notes.contains("First note line."));
    assert!(notes.contains("Fenced heading inside notes"));
    assert!(notes.contains("Trailing note after fence."));

    // Real workspace round-trip: verified excerpt with fenced `## Statement` inside `## Notes`
    // keeps its verbatim SHA-256 and verified receipt intact across suspect-note appends.
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    crate::workspace::init_workspace(
        root,
        "ExcerptFenceTest",
        "t1",
        crate::model::VerificationMode::Informal,
    )
    .unwrap();
    fs::write(
        root.join("library/index.toml"),
        "[sources.p1]\ncitation = \"Paper 1\"\nprovenance = \"local_pdf\"\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("library/excerpts/p1")).unwrap();
    let ex_raw = format!("+++\ntitle = \"Theorem 1\"\nstatus = \"draft\"\n+++\n\n{body}");
    fs::write(root.join("library/excerpts/p1/thm1.md"), ex_raw).unwrap();
    set_excerpt_status(root, "p1", "thm1", ExcerptStatus::Verified).unwrap();

    let lib0 = crate::workspace::Workspace::load(root).unwrap().library;
    let doc0 = &lib0.excerpts["p1"]["thm1"];
    let hash0 = excerpt_body_hash(&doc0.verbatim_body);
    assert!(
        !lib0.is_excerpt_receipt_stale("p1", "thm1"),
        "freshly verified excerpt must not be stale"
    );

    set_excerpt_suspect_with_reason(root, "p1", "thm1", true, Some("check hypothesis")).unwrap();
    let lib1 = crate::workspace::Workspace::load(root).unwrap().library;
    let doc1 = &lib1.excerpts["p1"]["thm1"];
    assert_eq!(
        excerpt_body_hash(&doc1.verbatim_body),
        hash0,
        "appending suspect reason must not alter verbatim_body hash"
    );
    assert!(
        !lib1.is_excerpt_receipt_stale("p1", "thm1"),
        "appending suspect reason must not stale verified receipt"
    );
    assert!(
        doc1.notes_section.contains("Trailing note after fence."),
        "existing notes preserved"
    );
    assert!(
        doc1.notes_section.contains("check hypothesis"),
        "suspect reason appended to notes_section"
    );
    let fence_end = doc1.notes_section.rfind("```").unwrap();
    let reason_pos = doc1.notes_section.find("check hypothesis").unwrap();
    assert!(
        reason_pos > fence_end,
        "appended suspect bullet must land outside fenced block: {}",
        doc1.notes_section
    );

    // Fenced `## Notes` in verbatim with no real `## Notes` must append a fresh `## Notes` section.
    let verbatim_only = "Theorem text.\n```md\n## Notes\nfenced\n```\n";
    let appended = append_note_to_excerpt_body(verbatim_only, "- New note");
    let (v2, n2) = split_excerpt_body(&appended);
    assert_eq!(v2, verbatim_only.trim());
    assert_eq!(n2, "- New note");
}

#[test]
fn opened_tex_exact_filters_conjecture_overrides_remark_names_and_comment_blocks() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let tex_dir = root.join("library/blobs/p-filter-src");
    fs::create_dir_all(&tex_dir).unwrap();
    fs::write(
        tex_dir.join("main.tex"),
        "\\newtheorem{claim}{Conjecture}\n\
         \\newtheorem{remthm}{Remark on Theorem}\n\
         \\newtheorem{ctex}{Counterexample to Theorem}\n\
         \\newtheorem{fact}{Remark}\n\
         \\newtheorem{qenv}{Open Problem}\n\
         \\begin{claim}\n\
         Every even integer above 2 is a sum of two primes.\n\
         \\end{claim}\n\
         \\begin{remthm}\n\
         Remark text about theorem hypotheses.\n\
         \\end{remthm}\n\
         \\begin{ctex}\n\
         Counterexample graph on five vertices.\n\
         \\end{ctex}\n\
         \\begin{fact}\n\
         Repurposed fact environment holding a remark.\n\
         \\end{fact}\n\
         \\begin{qenv}\n\
         Does every expander admit a short basis?\n\
         \\end{qenv}\n\
         \\begin{comment}\n\
         \\begin{theorem}\n\
         Scrapped theorem inside comment environment.\n\
         \\end{theorem}\n\
         \\end{comment}\n\
         \\iffalse\n\
         \\iftrue\n\
         nested conditional\n\
         \\fi\n\
         \\begin{theorem}\n\
         Scrapped theorem inside nested iffalse block.\n\
         \\end{theorem}\n\
         \\fi\n\
         \\iffalse\n\
         Note: $A \\iff B$ uses math iff, not a TeX conditional.\n\
         \\fi\n\
         \\begin{theorem}\n\
         Live theorem after math iff inside iffalse: $P \\iff Q$.\n\
         \\end{theorem}\n",
    )
    .unwrap();
    let mut idx = LibraryIndex::default();
    idx.sources.insert(
        "p-filter".into(),
        LibrarySource {
            kind: Some(SourceKind::Arxiv),
            arxiv_id: Some("2501.00001".into()),
            tex_dir: Some("blobs/p-filter-src".into()),
            ..test_source("Filter Test Paper", SourceProvenance::OpenedTex)
        },
    );
    save_library_index(root, &idx).unwrap();

    // `\newtheorem{claim}{Conjecture}` removes `claim` from `trusted`, so bare body fails...
    assert!(!excerpt_matches_source_tex(
        root,
        "p-filter",
        "Every even integer above 2 is a sum of two primes."
    ));
    // ...while explicit `\begin{claim}...\end{claim}` still matches as a conjecture env.
    assert!(excerpt_matches_source_tex(
        root,
        "p-filter",
        "\\begin{claim}\nEvery even integer above 2 is a sum of two primes.\n\\end{claim}"
    ));
    // `\newtheorem{qenv}{Open Problem}` requires explicit conjecture framing too.
    assert!(!excerpt_matches_source_tex(
        root,
        "p-filter",
        "Does every expander admit a short basis?"
    ));
    assert!(excerpt_matches_source_tex(
        root,
        "p-filter",
        "\\begin{qenv}\nDoes every expander admit a short basis?\n\\end{qenv}"
    ));
    // Remark/Counterexample display names and repurposed default `fact` must never match.
    assert!(!excerpt_matches_source_tex(
        root,
        "p-filter",
        "Remark text about theorem hypotheses."
    ));
    assert!(!excerpt_matches_source_tex(
        root,
        "p-filter",
        "\\begin{remthm}\nRemark text about theorem hypotheses.\n\\end{remthm}"
    ));
    assert!(!excerpt_matches_source_tex(
        root,
        "p-filter",
        "Counterexample graph on five vertices."
    ));
    assert!(!excerpt_matches_source_tex(
        root,
        "p-filter",
        "Repurposed fact environment holding a remark."
    ));
    // Commented-out theorems in `\begin{comment}` or `\iffalse...\fi` must never match.
    assert!(!excerpt_matches_source_tex(
        root,
        "p-filter",
        "Scrapped theorem inside comment environment."
    ));
    assert!(!excerpt_matches_source_tex(
        root,
        "p-filter",
        "Scrapped theorem inside nested iffalse block."
    ));
    // Live theorem after `\iffalse ... \iff ... \fi` still matches cleanly.
    assert!(excerpt_matches_source_tex(
        root,
        "p-filter",
        "Live theorem after math iff inside iffalse: $P \\iff Q$."
    ));
}

#[test]
fn library_offline_edge_cases_render_cap_locators_xml_backfill_transcript_and_doi() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    // 1. `render_pdf_pages` rejects 41 pages (`1-41`) and allows 40 (`1-40`, reaching missing source).
    let rt = tokio::runtime::Runtime::new().unwrap();
    let err_41 = rt
        .block_on(render_pdf_pages(root, "p1", "1-41", None, 150))
        .unwrap_err()
        .to_string();
    assert!(
        err_41.contains("41 pages") && err_41.contains("max 40"),
        "41-page request must be rejected by cap: {err_41}"
    );
    let err_40 = rt
        .block_on(render_pdf_pages(root, "p1", "1-40", None, 150))
        .unwrap_err()
        .to_string();
    assert!(
        err_40.contains("unknown library source"),
        "40-page request must pass the cap check: {err_40}"
    );
    // 1b. `render_pdf_pages` rejects `..` traversal in explicit `--out` (e.g. `<ws>/ghost/../.evidence`).
    let out_ws = tempfile::tempdir().unwrap();
    let out_root = out_ws.path();
    fs::create_dir_all(out_root.join("library/blobs")).unwrap();
    fs::create_dir_all(out_root.join(".evidence")).unwrap();
    fs::write(out_root.join("library/blobs/p1.pdf"), b"%PDF-1.4\n%%EOF\n").unwrap();
    fs::write(
        out_root.join("library/index.toml"),
        "[sources.p1]\ncitation = \"Test\"\nprovenance = \"local_pdf\"\npdf_blob = \"blobs/p1.pdf\"\n",
    )
    .unwrap();
    let bad_out = out_root.join("ghost/../.evidence");
    let err_out = rt
        .block_on(render_pdf_pages(out_root, "p1", "1", Some(&bad_out), 150))
        .unwrap_err()
        .to_string();
    assert!(
        err_out.contains("`..`") || err_out.contains("forbidden"),
        "traversal `--out` into `.evidence` must fail closed: {err_out}"
    );

    // 2. `parse_locator_input` rejects reversed ranges and does not skip arbitrary words after `p.`.
    assert_eq!(
        parse_locator_input("10-5", None),
        (None, None, Some("10-5".to_string()))
    );
    assert_eq!(
        parse_locator_input("5-10", None),
        (Some("5-10".to_string()), Some(5), None)
    );
    assert_eq!(
        parse_locator_input("p. iv, Theorem 3", None),
        (None, None, Some("p. iv, Theorem 3".to_string()))
    );
    assert_eq!(
        parse_locator_input("§II.5, p. 112", None),
        (None, Some(112), Some("§II.5, p. 112".to_string()))
    );
    assert_eq!(
        parse_locator_input("p. iv, p. 12", None),
        (None, Some(12), Some("p. iv, p. 12".to_string()))
    );

    // 3. `extract_xml_tag` & `extract_arxiv_citation`: tag boundaries, self-closing tags, attributes, single-pass entities.
    let atom = r#"<?xml version="1.0"?>
<feed xmlns="http://www.w3.org/2005/Atom">
  <title>Feed Title Should Not Match Entry</title>
  <entry xml:lang="en">
    <title_alt>Wrong Prefix Tag</title_alt>
    <title/>
    <title type="text">A &amp;lt; B &amp; &quot;Quotes&quot; &apos;Ok&apos; &#39;Num&#39;</title>
    <published>2024-03-01T00:00:00Z</published>
    <author xml:lang="en"><name>Ada Lovelace</name></author>
    <author><name>Emmy Noether</name></author>
  </entry>
</feed>"#;
    let cite = extract_arxiv_citation(atom, "2403.00001");
    assert_eq!(
        cite,
        "Ada Lovelace & Emmy Noether, A &lt; B & \"Quotes\" 'Ok' 'Num' (2024, arXiv:2403.00001)"
    );
    let atom3 = r#"<feed><entry>
      <title>Three Authors Paper</title>
      <published>2025-05-01T00:00:00Z</published>
      <author><name>C. Brennan</name></author>
      <author><name>A. Knopfmacher</name></author>
      <author><name>S. Wagner</name></author>
    </entry></feed>"#;
    let cite3 = extract_arxiv_citation(atom3, "2505.00001");
    assert_eq!(
        cite3,
        "C. Brennan, A. Knopfmacher, and S. Wagner, Three Authors Paper (2025, arXiv:2505.00001)"
    );
    let src3 = LibrarySource {
        kind: Some(SourceKind::Arxiv),
        arxiv_id: Some("2505.00001".into()),
        ..test_source(&cite3, SourceProvenance::OpenedTex)
    };
    let meta3 = super::meta::parse_source_meta("s3", &src3);
    assert_eq!(meta3.authors, "C. Brennan, A. Knopfmacher & S. Wagner");
    assert!(meta3.title.starts_with("Three Authors Paper"));

    // 9+ authors: `et al.` stays inside authors and never leaks into `meta.title`.
    let atom9 = r#"<feed><entry>
      <title>Nine Authors Collaboration</title>
      <published>2026-01-01T00:00:00Z</published>
      <author><name>A. One</name></author><author><name>B. Two</name></author>
      <author><name>C. Three</name></author><author><name>D. Four</name></author>
      <author><name>E. Five</name></author><author><name>F. Six</name></author>
      <author><name>G. Seven</name></author><author><name>H. Eight</name></author>
      <author><name>I. Nine</name></author>
    </entry></feed>"#;
    let cite9 = extract_arxiv_citation(atom9, "2601.00001");
    let mut src9 = src3.clone();
    src9.citation = cite9;
    let meta9 = super::meta::parse_source_meta("s9", &src9);
    assert!(meta9.authors.contains("et al."));
    assert!(
        meta9.title.starts_with("Nine Authors Collaboration"),
        "et al. must not leak into title: {:?}",
        meta9.title
    );

    // 4. `backfill_excerpt_receipts` positive backfill + idempotence, and `attach_transcript` non-UTF-8 rejection.
    crate::workspace::init_workspace(
        root,
        "BackfillTest",
        "t1",
        crate::model::VerificationMode::Informal,
    )
    .unwrap();
    let mut idx = LibraryIndex::default();
    idx.sources.insert(
        "p1".into(),
        test_source("Paper 1", SourceProvenance::LocalPdf),
    );
    save_library_index(root, &idx).unwrap();
    fs::create_dir_all(root.join("library/excerpts/p1")).unwrap();
    fs::write(
        root.join("library/excerpts/p1/thm1.md"),
        "+++\ntitle = \"Theorem 1\"\nstatus = \"verified\"\n+++\n\nVerbatim theorem text.\n",
    )
    .unwrap();
    assert_eq!(backfill_excerpt_receipts(root).unwrap(), 1);
    assert!(root.join(".evidence/_excerpts/p1/thm1.json").is_file());
    assert_eq!(
        backfill_excerpt_receipts(root).unwrap(),
        0,
        "backfill must be idempotent"
    );

    let bad_utf8 = root.join("bad_transcript.md");
    fs::write(&bad_utf8, [0xff_u8, 0xfe, 0x00, 0x80]).unwrap();
    let tr_err = attach_transcript(root, "p1", &bad_utf8)
        .unwrap_err()
        .to_string();
    assert!(
        tr_err.contains("UTF-8") || tr_err.contains("utf-8"),
        "non-UTF-8 transcript must be rejected: {tr_err}"
    );

    // 5. `normalize_doi` edge cases (SICI punctuation, traversal, backslash, bounds).
    assert_eq!(
        normalize_doi("10.1002/(SICI)1097-0142(19991115)86:10<2000::AID-CNCR18>3.0.CO;2-M")
            .as_deref(),
        Some("10.1002/(SICI)1097-0142(19991115)86:10<2000::AID-CNCR18>3.0.CO;2-M")
    );
    assert_eq!(normalize_doi("10.1000/abc/../def"), None);
    assert_eq!(normalize_doi("10.1000/abc\\def"), None);
    assert_eq!(normalize_doi("10.123/short-prefix"), None);
    assert_eq!(normalize_doi("10.1234567890/too-long-prefix"), None);
}

#[test]
fn p0_verify_all_skips_flagged_search_uses_effective_status_and_evidence_skips_symlinks() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let make_src = |cit: &str| test_source(cit, SourceProvenance::LocalPdf);
    mutate_library_index(root, |idx| {
        idx.sources.insert("p1".into(), make_src("Paper 1"));
        Ok(())
    })
    .unwrap();
    // Concurrent-safe mutation preserves existing entry while adding another.
    mutate_library_index(root, |idx| {
        idx.sources.insert("p2".into(), make_src("Paper 2"));
        Ok(())
    })
    .unwrap();
    let idx = load_library_index_strict(root).unwrap();
    assert!(idx.sources.contains_key("p1") && idx.sources.contains_key("p2"));

    // 1. Create clean, suspect, and erratum draft excerpts on p1.
    let (clean_slug, _) = create_excerpt_with_meta(
        root,
        "p1",
        "Clean lemma",
        CreateExcerptOpts {
            pages: Some("1"),
            initial_status: ExcerptStatus::Draft,
            body: Some("Clean theorem statement."),
            ..CreateExcerptOpts::default()
        },
    )
    .unwrap();
    let (susp_slug, _) = create_excerpt_with_meta(
        root,
        "p1",
        "Suspect lemma",
        CreateExcerptOpts {
            pages: Some("2"),
            initial_status: ExcerptStatus::Draft,
            body: Some("Suspect theorem statement."),
            ..CreateExcerptOpts::default()
        },
    )
    .unwrap();
    set_excerpt_suspect_with_reason(root, "p1", &susp_slug, true, Some("bad constant")).unwrap();
    let (err_slug, _) = create_excerpt_with_meta(
        root,
        "p1",
        "Erratum lemma",
        CreateExcerptOpts {
            pages: Some("3"),
            initial_status: ExcerptStatus::Draft,
            body: Some("Erratum theorem statement."),
            ..CreateExcerptOpts::default()
        },
    )
    .unwrap();
    set_excerpt_erratum(root, "p1", &err_slug, Some("sign typo"), None).unwrap();

    // `verify_all_source_excerpts` skips suspect & erratum excerpts by default.
    let (n_verified, _) = verify_all_source_excerpts(root, "p1").unwrap();
    assert_eq!(n_verified, 1, "only clean draft should be verified");
    let lib_after = load_library(root);
    assert!(lib_after.is_excerpt_verified("p1", &clean_slug));
    assert!(!lib_after.is_excerpt_verified("p1", &susp_slug));
    assert!(!lib_after.is_excerpt_verified("p1", &err_slug));

    // 2. Tamper with the verified excerpt body without updating its receipt; search must
    // report `modified_after_verify`, never raw frontmatter `verified`.
    let clean_path = root.join(format!("library/excerpts/p1/{clean_slug}.md"));
    let tampered = fs::read_to_string(&clean_path)
        .unwrap()
        .replace("Clean theorem statement.", "Tampered theorem statement.");
    fs::write(&clean_path, tampered).unwrap();
    let report = search_library_detailed(root, "Tampered theorem", Some("p1"), 10);
    assert_eq!(report.hits.len(), 1);
    assert!(
        report.hits[0].location.contains("modified_after_verify"),
        "search hit must reflect effective status, got: {}",
        report.hits[0].location
    );

    // 3. Symlinked receipt files under `.evidence/_excerpts/` are ignored by `load_library`.
    #[cfg(unix)]
    {
        let outside = root.join("outside.json");
        fs::write(
            &outside,
            r#"{"source_id":"p1","excerpt_slug":"sym","body_hash":"abc","method":"human_verified","verified_at":"2026-01-01T00:00:00Z"}"#,
        )
        .unwrap();
        let sym_receipt = root.join(".evidence/_excerpts/p1/sym.json");
        std::os::unix::fs::symlink(&outside, &sym_receipt).unwrap();
        let loaded = load_library(root);
        assert!(
            !loaded
                .excerpt_receipts
                .get("p1")
                .is_some_and(|m| m.contains_key("sym")),
            "symlinked receipt must not be loaded"
        );
    }
}

#[tokio::test]
async fn bounded_gunzip_handles_valid_non_gzip_corrupt_and_bombs() {
    use std::io::Write;
    use std::process::{Command, Stdio};

    let gzip_bytes = |input: &[u8]| -> Vec<u8> {
        let mut child = Command::new("gzip")
            .arg("-c")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn gzip");
        child.stdin.as_mut().unwrap().write_all(input).unwrap();
        let out = child.wait_with_output().unwrap();
        assert!(out.status.success(), "gzip failed");
        out.stdout
    };

    // 1. Plain non-gzip bytes return Ok(None) without spawning gunzip.
    assert!(
        ingest::bounded_gunzip(b"plain text not gzip", 1024)
            .await
            .unwrap()
            .is_none()
    );

    // 2. Valid gzip payload within cap roundtrips exactly.
    let payload = b"Theorem 1.1: spectral expansion holds.\n".repeat(16);
    let gz = gzip_bytes(&payload);
    let unpacked = ingest::bounded_gunzip(&gz, payload.len() as u64)
        .await
        .unwrap()
        .expect("valid gzip should unpack");
    assert_eq!(unpacked, payload);

    // 3. Gzip bomb expanding well beyond max_bytes is rejected immediately with byte-cap error.
    let bomb_raw = vec![0u8; 256 * 1024];
    let bomb_gz = gzip_bytes(&bomb_raw);
    let err = ingest::bounded_gunzip(&bomb_gz, 1024)
        .await
        .expect_err("gzip bomb must be rejected");
    assert!(
        err.to_string().contains("exceeded 1024 byte limit"),
        "unexpected bomb error: {err}"
    );

    // 4. Corrupt gzip stream (magic header + garbage) returns Ok(None).
    let corrupt = [0x1f, 0x8b, 0x08, 0x00, 0xde, 0xad, 0xbe, 0xef];
    assert!(
        ingest::bounded_gunzip(&corrupt, 1024)
            .await
            .unwrap()
            .is_none()
    );
}

#[test]
fn pax_path_malformed_and_symlink_loop_safe() {
    assert_eq!(ingest::parse_pax_path(b"1 a\n"), None);
    assert_eq!(
        ingest::parse_pax_path(b"9999999999999999999999999 a\n"),
        None
    );
    assert_eq!(
        ingest::parse_pax_path(b"14 path=a.tex\n"),
        Some("a.tex".to_string())
    );

    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("paper.pdf"), b"%PDF-1.4\n").unwrap();
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(dir.path(), dir.path().join("loop")).unwrap();
    }
    let found = collect_pdf_files(&[dir.path().to_path_buf()]);
    assert_eq!(found.len(), 1);
    assert!(found[0].ends_with("paper.pdf"));
}

#[tokio::test]
async fn merge_sources_preserves_artifacts_dedups_refs_and_fails_closed_on_conflicts() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    crate::workspace::init_workspace(root, "demo", "t1", VerificationMode::Informal).unwrap();
    crate::workspace::create_card(root, "t1", "c1", "Main", CardKind::Claim).unwrap();

    // Seed `src-pdf` with PDF blob + text cache + transcript + defaults + scan_flags, and `dst-ref` as AbstractOnly.
    let pdf_src = dir.path().join("paper.pdf");
    fs::write(&pdf_src, b"%PDF-1.4\n% unique-merge-pdf\n%%EOF\n").unwrap();
    let tr_src = dir.path().join("notes.md");
    fs::write(&tr_src, "=== PAGE 3 ===\nUnique theorem on page three.\n").unwrap();
    let (src_id, _) = add_local_pdf_with_options(
        root,
        &pdf_src,
        &PdfAddOptions {
            explicit_id: Some("src-pdf"),
            citation: Some("Author (2025), Merge Paper"),
            scanned: true,
            transcript: Some(&tr_src),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let mut dst_defaults = BTreeMap::new();
    dst_defaults.insert("grading".to_string(), "cohomological".to_string());
    let mut src_defaults = BTreeMap::new();
    src_defaults.insert("frobenius".to_string(), "geometric".to_string());
    mutate_library_index(root, |idx| {
        idx.sources.get_mut(&src_id).unwrap().defaults = src_defaults;
        idx.sources
            .get_mut(&src_id)
            .unwrap()
            .scan_flags
            .push("hidden_text".into());
        idx.sources.insert(
            "dst-ref".into(),
            LibrarySource {
                defaults: dst_defaults,
                ..test_source("Author (2025), Merge Paper", SourceProvenance::AbstractOnly)
            },
        );
        Ok(())
    })
    .unwrap();
    // Card cites both `src-pdf` and `dst-ref`; merge must deduplicate to one `dst-ref`.
    crate::workspace::update_claim_link(
        root,
        "t1",
        "c1",
        crate::workspace::CardLinkField::Sources,
        "src-pdf",
        true,
    )
    .unwrap();
    crate::workspace::update_claim_link(
        root,
        "t1",
        "c1",
        crate::workspace::CardLinkField::Sources,
        "dst-ref",
        true,
    )
    .unwrap();

    // Merge preserves blob, sha256, transcript, provenance upgrade, defaults, and scan_flags.
    crate::workspace_ops::merge_sources(root, "src-pdf", "dst-ref", false).unwrap();
    let idx = load_library_index_strict(root).unwrap();
    assert!(!idx.sources.contains_key("src-pdf"));
    let dst = &idx.sources["dst-ref"];
    assert_eq!(dst.pdf_blob.as_deref(), Some("blobs/dst-ref.pdf"));
    assert_eq!(dst.transcript.as_deref(), Some("transcripts/dst-ref.md"));
    assert!(dst.sha256.is_some());
    assert_eq!(dst.provenance, SourceProvenance::ScannedPdf);
    assert_eq!(
        dst.defaults.get("grading").map(String::as_str),
        Some("cohomological")
    );
    assert_eq!(
        dst.defaults.get("frobenius").map(String::as_str),
        Some("geometric")
    );
    assert_eq!(dst.scan_flags, vec!["hidden_text"]);
    assert!(root.join("library/blobs/dst-ref.pdf").is_file());
    assert!(root.join("library/transcripts/dst-ref.md").is_file());
    let ws = crate::workspace::Workspace::load(root).unwrap();
    assert_eq!(
        ws.card("t1", "c1").unwrap().frontmatter.sources,
        vec!["dst-ref"]
    );

    // SearchTier::Body finds the relocated transcript hit with parsed page = Some(3), excluding meta.
    let body_rep = search_library_in_data_with_options(
        root,
        &ws.library,
        "Unique theorem",
        &SearchOptions {
            tier: Some(SearchTier::Body),
            max_hits: 10,
            ..Default::default()
        },
    );
    assert_eq!(body_rep.hits.len(), 1);
    assert_eq!(body_rep.hits[0].tier, "transcript");
    assert_eq!(body_rep.hits[0].page, Some(3));

    // Conflicting PDF SHA-256 fails closed without removing either source.
    let pdf2 = dir.path().join("other.pdf");
    fs::write(&pdf2, b"%PDF-1.4\n% different-pdf\n%%EOF\n").unwrap();
    add_local_pdf_with_options(
        root,
        &pdf2,
        &PdfAddOptions {
            explicit_id: Some("other-pdf"),
            scanned: true,
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let conflict = crate::workspace_ops::merge_sources(root, "other-pdf", "dst-ref", false)
        .expect_err("merging sources with distinct PDF SHA-256 must fail closed");
    assert!(conflict.to_string().contains("conflicting PDF SHA-256"));
    assert!(
        load_library_index_strict(root)
            .unwrap()
            .sources
            .contains_key("other-pdf")
    );

    // Non-canonical inherited blob must NOT be deleted by cleanup_redundant_source_files.
    fs::write(
        root.join("library/blobs/custom-name.pdf"),
        b"%PDF-1.4\n% custom\n%%EOF\n",
    )
    .unwrap();
    let custom_sha = crate::merkle::sha256_bytes(b"%PDF-1.4\n% custom\n%%EOF\n");
    mutate_library_index(root, |idx| {
        idx.sources.insert(
            "src-custom".into(),
            LibrarySource {
                kind: Some(SourceKind::Pdf),
                pdf_blob: Some("blobs/custom-name.pdf".into()),
                sha256: Some(custom_sha.clone()),
                ..test_source("Custom Blob", SourceProvenance::LocalPdf)
            },
        );
        idx.sources.insert(
            "dst-custom".into(),
            test_source("Custom Blob", SourceProvenance::AbstractOnly),
        );
        Ok(())
    })
    .unwrap();
    crate::workspace_ops::merge_sources(root, "src-custom", "dst-custom", false).unwrap();
    assert!(
        root.join("library/blobs/custom-name.pdf").is_file(),
        "inherited non-canonical PDF blob must remain intact on disk"
    );
}

#[tokio::test]
async fn attach_local_pdf_force_sparse_clears_stale_text_cache() {
    if crate::fsutil::find_executable("pdftotext").is_none() {
        return;
    }
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    crate::workspace::init_workspace(root, "demo", "t1", VerificationMode::Hybrid).unwrap();

    let make_pdf = |lines: &[&str]| -> Vec<u8> {
        let mut ops = String::from("BT /F1 12 Tf 72 720 Td\n");
        for (i, line) in lines.iter().enumerate() {
            if i > 0 {
                ops.push_str("0 -16 Td\n");
            }
            ops.push_str(&format!("({line}) Tj\n"));
        }
        ops.push_str("ET\n");
        let stream = ops.into_bytes();
        let objs: Vec<Vec<u8>> = vec![
            b"1 0 obj << /Type /Catalog /Pages 2 0 R >> endobj\n".to_vec(),
            b"2 0 obj << /Type /Pages /Kids [3 0 R] /Count 1 >> endobj\n".to_vec(),
            b"3 0 obj << /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >> endobj\n".to_vec(),
            [
                format!("4 0 obj << /Length {} >> stream\n", stream.len()).into_bytes(),
                stream,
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

    let rich = root.join("rich.pdf");
    let sparse = root.join("sparse.pdf");
    fs::write(
        &rich,
        make_pdf(&[
            "Theorem 1. Spectral Gap on Finite Cayley Graphs.",
            "Let G be a finite group generated by a symmetric subset S of cardinality d.",
            "Assume that the Cayley graph is connected and non-bipartite.",
            "Then the normalized adjacency operator has second largest eigenvalue strictly less than 1.",
            "Moreover, mixing time grows at most logarithmically in |G| divided by the gap.",
            "This extra line guarantees pdftotext extracts well over the local text threshold.",
        ]),
    )
    .unwrap();
    fs::write(&sparse, make_pdf(&["Hi."])).unwrap();

    let (slug, _) = add_local_pdf(root, &rich, None, Some("loc1"), false)
        .await
        .unwrap();
    let cache_path = root.join("library/cache/loc1.pages.txt");
    let before = load_library_index_strict(root).unwrap().sources[&slug].clone();
    assert_eq!(before.provenance, SourceProvenance::LocalPdf);
    assert!(before.text_cache.is_some());
    assert!(cache_path.is_file());

    let (after, matched) = attach_local_pdf(root, &slug, &sparse, false, true, false)
        .await
        .unwrap();
    assert!(!matched);
    assert_eq!(after.provenance, SourceProvenance::ScannedPdf);
    assert!(after.text_cache.is_none());
    assert!(!cache_path.exists());

    // Simulate a provisional `text_index_pending` source stored when `pdftotext` was absent:
    // hash-matched `attach_local_pdf` without `--force` keeps `index.toml` verbatim, while
    // explicit `--force` re-probes and promotes it back to `LocalPdf` with `text_cache`.
    let rich_sha = crate::fsutil::sha256_bytes(&fs::read(&rich).unwrap());
    super::mutate_library_index(root, |idx| {
        idx.sources.insert(
            "pending-pdf".to_string(),
            LibrarySource {
                provenance: SourceProvenance::ScannedPdf,
                pdf_blob: Some("blobs/pending-pdf.pdf".to_string()),
                sha256: Some(rich_sha.clone()),
                text_index_pending: true,
                ..test_source("Pending Paper", SourceProvenance::ScannedPdf)
            },
        );
        Ok(())
    })
    .unwrap();
    let idx_before = fs::read_to_string(root.join("library/index.toml")).unwrap();
    let (hydrated, h_match) = attach_local_pdf(root, "pending-pdf", &rich, false, false, false)
        .await
        .unwrap();
    assert!(h_match);
    assert_eq!(hydrated.provenance, SourceProvenance::ScannedPdf);
    assert!(hydrated.text_index_pending);
    assert!(root.join("library/cache/pending-pdf.pages.txt").is_file());
    assert_eq!(
        fs::read_to_string(root.join("library/index.toml")).unwrap(),
        idx_before,
        "hash-matched hydration without --force must keep index.toml verbatim"
    );

    let (promoted, p_match) = attach_local_pdf(root, "pending-pdf", &rich, false, true, false)
        .await
        .unwrap();
    assert!(p_match);
    assert_eq!(promoted.provenance, SourceProvenance::LocalPdf);
    assert!(!promoted.text_index_pending);
    assert_eq!(
        promoted.text_cache.as_deref(),
        Some("cache/pending-pdf.pages.txt")
    );
}
