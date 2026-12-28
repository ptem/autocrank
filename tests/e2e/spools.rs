use super::common::{ac_cmd, run_ac};
use std::fs;
use std::io::Write;
use std::process::Stdio;

fn assert_ok(out: &std::process::Output, label: &str) -> String {
    assert!(
        out.status.success(),
        "{label} failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).to_string()
}

fn run_hook_json(root: &std::path::Path, payload: &str) -> std::process::Output {
    let mut child = ac_cmd(root)
        .args(["hook", "--event", "PreToolUse"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn harness check");
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(payload.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

#[test]
fn spool_pack_add_link_referee_tamper_and_adopt_end_to_end() {
    let provider_dir = tempfile::tempdir().unwrap();
    let provider = provider_dir.path();
    assert_ok(
        &run_ac(
            provider,
            &[
                "init",
                provider.to_str().unwrap(),
                "--name",
                "algebra-core",
                "--thread",
                "basics",
                "--no-nix",
                "--no-git",
            ],
        ),
        "init provider",
    );
    assert_ok(
        &run_ac(
            provider,
            &[
                "convention",
                "set-default",
                "--shared",
                "frobenius=geometric",
            ],
        ),
        "provider default",
    );
    assert_ok(
        &run_ac(
            provider,
            &[
                "convention",
                "add",
                "--shared",
                "cO",
                "--tex",
                "\\mathcal{O}",
                "--def",
                "Structure sheaf",
            ],
        ),
        "provider symbol",
    );
    assert_ok(
        &run_ac(
            provider,
            &[
                "new-card",
                "basics",
                "Smooth morphism",
                "--kind",
                "definition",
            ],
        ),
        "provider def",
    );
    let def_path = provider.join("threads/basics/cards/smooth-morphism.md");
    fs::write(
        &def_path,
        fs::read_to_string(&def_path).unwrap().replace(
            "Give the precise setup, objects, assumptions, and constructions here.",
            "A morphism $f: X \\to Y$ is smooth if it is locally of finite presentation and formally smooth.",
        ),
    )
    .unwrap();
    assert_ok(
        &run_ac(
            provider,
            &["new-card", "basics", "Base change for smooth morphisms"],
        ),
        "provider claim",
    );
    let claim_path = provider.join("threads/basics/cards/base-change-for-smooth-morphisms.md");
    let claim_raw = fs::read_to_string(&claim_path).unwrap();
    let claim_body = format!(
        "{}## Statement\n\nAny base change of a smooth morphism is smooth.\n\n## Proof\n\nFollows from the lifting criterion.\n\n## Notes\n\n",
        claim_raw.split("## Statement").next().unwrap()
    );
    fs::write(&claim_path, claim_body).unwrap();
    assert_ok(
        &run_ac(
            provider,
            &[
                "link",
                "basics",
                "base-change-for-smooth-morphisms",
                "--dep",
                "smooth-morphism",
            ],
        ),
        "link provider claim->def",
    );
    // Export the theorem (not the definition directly, so pack vendors the definition stub).
    assert_ok(
        &run_ac(
            provider,
            &[
                "thread",
                "export",
                "basics",
                "base-change-for-smooth-morphisms",
            ],
        ),
        "export claim",
    );

    let spool_a = provider.join("algebra-a.spool");
    let spool_b = provider.join("algebra-b.spool");
    let pack_a = assert_ok(
        &run_ac(
            provider,
            &[
                "spool",
                "pack",
                "basics",
                "-o",
                spool_a.to_str().unwrap(),
                "--name",
                "algebra",
                "--version",
                "1.0.0",
                "--cite-key",
                "AlgebraPack",
                "--citation",
                "Algebra Core Spool",
                "--timestamp",
                "2026-01-01T00:00:00Z",
            ],
        ),
        "pack a",
    );
    let _ = assert_ok(
        &run_ac(
            provider,
            &[
                "spool",
                "pack",
                "basics",
                "-o",
                spool_b.to_str().unwrap(),
                "--name",
                "algebra",
                "--version",
                "1.0.0",
                "--cite-key",
                "AlgebraPack",
                "--citation",
                "Algebra Core Spool",
                "--timestamp",
                "2026-01-01T00:00:00Z",
            ],
        ),
        "pack b",
    );
    assert!(pack_a.contains("1 exported, 1 non-exported stubs"));
    assert_eq!(
        fs::read(&spool_a).unwrap(),
        fs::read(&spool_b).unwrap(),
        "spool pack with identical timestamp must be byte-for-byte deterministic"
    );

    // Mount into consumer workspace with a conflicting default (`frobenius = arithmetic`).
    let consumer_dir = tempfile::tempdir().unwrap();
    let consumer = consumer_dir.path();
    assert_ok(
        &run_ac(
            consumer,
            &[
                "init",
                consumer.to_str().unwrap(),
                "--name",
                "downstream",
                "--thread",
                "main",
                "--no-nix",
                "--no-git",
            ],
        ),
        "init consumer",
    );
    assert_ok(
        &run_ac(
            consumer,
            &[
                "convention",
                "set-default",
                "--shared",
                "frobenius=arithmetic",
            ],
        ),
        "consumer default",
    );
    let add_out = assert_ok(
        &run_ac(consumer, &["spool", "add", spool_a.to_str().unwrap()]),
        "spool add",
    );
    assert!(add_out.contains("Added spool `@algebra`"));

    let search_out = assert_ok(&run_ac(consumer, &["search", "smooth"]), "unified search");
    assert!(search_out.contains("@algebra/base-change-for-smooth-morphisms"));

    let show_out = assert_ok(
        &run_ac(
            consumer,
            &[
                "show",
                "@algebra/base-change-for-smooth-morphisms",
                "--deps",
            ],
        ),
        "unified show",
    );
    assert!(show_out.contains("Any base change of a smooth morphism is smooth."));
    assert!(show_out.contains("frobenius=geometric"));

    let neigh_out = assert_ok(
        &run_ac(
            consumer,
            &["neighbors", "@algebra/base-change-for-smooth-morphisms"],
        ),
        "unified neighbors",
    );
    assert!(neigh_out.contains("smooth-morphism"));

    // Create a consumer card referencing the spool via prose wikilink, then sync-body.
    assert_ok(
        &run_ac(
            consumer,
            &["new-card", "main", "Pullback preserves smoothness"],
        ),
        "consumer card",
    );
    let card_path = consumer.join("threads/main/cards/pullback-preserves-smoothness.md");
    let card_raw = fs::read_to_string(&card_path).unwrap();
    fs::write(
        &card_path,
        format!(
            "{}## Statement\n\nBy [[@algebra/base-change-for-smooth-morphisms|Base change]], every pullback is smooth.\n\n## Proof\n\nDirect application.\n\n## Notes\n\n",
            card_raw.split("## Statement").next().unwrap()
        ),
    )
    .unwrap();

    // Harness PreToolUse must block unlinked `[[@algebra/...]]` before linking.
    let card_text = fs::read_to_string(&card_path).unwrap();
    let payload_unlinked = serde_json::json!({
        "tool_name": "Write",
        "tool_input": {
            "file_path": card_path.to_str().unwrap(),
            "content": card_text,
        }
    })
    .to_string();
    let hook_unlinked = run_hook_json(consumer, &payload_unlinked);
    assert!(
        !hook_unlinked.status.success(),
        "PreToolUse must block unlinked [[@spool/id]] in Statement/Proof"
    );

    // Auto-wire via `link --sync-body --apply`.
    let sync_out = assert_ok(
        &run_ac(
            consumer,
            &[
                "link",
                "main",
                "pullback-preserves-smoothness",
                "--sync-body",
                "--apply",
            ],
        ),
        "link sync-body",
    );
    assert!(
        sync_out.contains("Added 1 premise link(s)"),
        "got: {sync_out}"
    );
    let linked_card = fs::read_to_string(&card_path).unwrap();
    assert!(
        linked_card.contains("\"@algebra/base-change-for-smooth-morphisms\""),
        "expected link --sync-body --apply to wire spool dep:\n{linked_card}"
    );

    // `status --json` runs cleanly and reports `adopted` caveat (`trust = "adopted"`).
    let check_json = assert_ok(&run_ac(consumer, &["status", "--json"]), "status json");
    assert!(
        check_json.contains("adopted spool: @algebra/base-change-for-smooth-morphisms"),
        "expected adopted spool caveat in status json:\n{check_json}"
    );

    // Blind referee prompt renders the cited spool statement, vendored DEF stub, and convention conflict.
    let ref_prompt = assert_ok(
        &run_ac(
            consumer,
            &["prompt", "referee", "main", "pullback-preserves-smoothness"],
        ),
        "referee prompt",
    );
    assert!(ref_prompt.contains("Cited spool items (read-only external data"));
    assert!(ref_prompt.contains("Vendored definition `algebra/smooth-morphism`"));
    assert!(ref_prompt.contains("Convention conflicts"));
    assert!(ref_prompt.contains("frobenius"));

    // Manuscript renders `[[@algebra/...|Base change]]` -> `\cite[...]{AlgebraPack}` and `.bib` entry.
    assert_ok(
        &run_ac(
            consumer,
            &[
                "manuscript",
                "new",
                "paper",
                "--title",
                "Smooth Pullbacks",
                "--engine",
                "tex",
                "--thread",
                "main",
            ],
        ),
        "manuscript new",
    );
    assert_ok(
        &run_ac(consumer, &["manuscript", "sync", "paper"]),
        "ms sync",
    );
    let tex = fs::read_to_string(consumer.join("manuscripts/paper/paper.tex")).unwrap();
    let bib = fs::read_to_string(consumer.join("manuscripts/paper/references.bib")).unwrap();
    assert!(
        tex.contains("\\cite[") && tex.contains("]{AlgebraPack}"),
        "expected \\cite[loc]{{AlgebraPack}} in paper.tex:\n{tex}"
    );
    assert!(
        bib.contains("@misc{AlgebraPack,") && bib.contains("Algebra Core Spool"),
        "expected AlgebraPack bib entry in references.bib:\n{bib}"
    );

    // Tamper with hydrated spool blob in local store -> `check` must detect hash mismatch as Structural taint.
    let blobs_root = consumer.join(".local/share/autocrank/spools/blobs/sha256");
    let mut tampered = false;
    for entry in fs::read_dir(&blobs_root).unwrap() {
        let sub = entry.unwrap().path();
        if sub.is_dir() {
            for f in fs::read_dir(&sub).unwrap() {
                let p = f.unwrap().path();
                if p.extension().and_then(|e| e.to_str()) == Some("spool") {
                    #[cfg(unix)]
                    {
                        use std::os::unix::fs::PermissionsExt;
                        let mut perms = fs::metadata(&p).unwrap().permissions();
                        perms.set_mode(0o644);
                        fs::set_permissions(&p, perms).unwrap();
                    }
                    fs::write(&p, b"corrupted spool bytes").unwrap();
                    tampered = true;
                }
            }
        }
    }
    assert!(tampered, "expected hydrated spool blob under HOME store");
    let tampered_check = run_ac(consumer, &["status", "--json"]);
    let tampered_out = String::from_utf8_lossy(&tampered_check.stdout);
    assert!(
        tampered_out.contains("\"structural\"") && tampered_out.contains("sha256 mismatch"),
        "expected structural sha256 mismatch taint on tampered hydrated spool:\n{tampered_out}"
    );

    // Re-hydrate from clean spool_a so adopt works cleanly.
    // Remove tampered blob first so fetch replaces it from `--from`.
    for entry in fs::read_dir(&blobs_root).unwrap() {
        let _ = fs::remove_dir_all(entry.unwrap().path());
    }
    assert_ok(
        &run_ac(
            consumer,
            &[
                "spool",
                "fetch",
                "--offline",
                "--from",
                provider.to_str().unwrap(),
            ],
        ),
        "spool fetch --from",
    );

    // Flag suspect -> `SuspectSource` taint appears.
    assert_ok(
        &run_ac(
            consumer,
            &[
                "suspect",
                "@algebra/base-change-for-smooth-morphisms",
                "--reason",
                "check finiteness hypothesis",
            ],
        ),
        "suspect spool item",
    );
    let susp_check = assert_ok(&run_ac(consumer, &["status", "--json"]), "status suspect");
    assert!(
        susp_check.contains("suspect") || susp_check.contains("SuspectSource"),
        "expected SuspectSource taint:\n{susp_check}"
    );

    // Copy into thread via `card adopt --rewire`.
    let adopt_out = assert_ok(
        &run_ac(
            consumer,
            &[
                "card",
                "adopt",
                "main",
                "@algebra/base-change-for-smooth-morphisms",
                "--rewire",
            ],
        ),
        "card adopt --rewire",
    );
    assert!(adopt_out.contains("Adopted `@algebra/base-change-for-smooth-morphisms`"));
    assert!(adopt_out.contains("rewired 1 citer(s)"), "got: {adopt_out}");
    let updated_card = fs::read_to_string(&card_path).unwrap();
    assert!(
        updated_card.contains("base-change-for-smooth-morphisms")
            && !updated_card.contains("deps = [\"@algebra/"),
        "expected consumer card dep rewired to local adopted card:\n{updated_card}"
    );

    // PreToolUse must block editing `spools.toml`.
    let payload_spools = serde_json::json!({
        "tool_name": "Write",
        "tool_input": {
            "file_path": consumer.join("spools.toml").to_str().unwrap(),
            "content": "schema_version = 1\n",
        }
    })
    .to_string();
    let hook_spools = run_hook_json(consumer, &payload_spools);
    assert!(
        !hook_spools.status.success(),
        "PreToolUse must block direct edits to spools.toml"
    );

    // Dry-run update with a modified v2 spool reports statement diff without mutating spools.toml.
    let provider_card = provider.join("threads/basics/cards/base-change-for-smooth-morphisms.md");
    let orig = fs::read_to_string(&provider_card).unwrap();
    fs::write(
        &provider_card,
        orig.replace(
            "Any base change of a smooth morphism is smooth.",
            "Any base change of a smooth morphism of schemes is smooth.",
        ),
    )
    .unwrap();
    let spool_v2 = provider.join("algebra-v2.spool");
    assert_ok(
        &run_ac(
            provider,
            &[
                "spool",
                "pack",
                "basics",
                "-o",
                spool_v2.to_str().unwrap(),
                "--name",
                "algebra",
                "--version",
                "2.0.0",
                "--timestamp",
                "2026-01-02T00:00:00Z",
            ],
        ),
        "pack v2",
    );
    let upd_out = assert_ok(
        &run_ac(
            consumer,
            &[
                "spool",
                "update",
                "algebra",
                "--from",
                spool_v2.to_str().unwrap(),
                "--dry-run",
            ],
        ),
        "spool update --dry-run",
    );
    assert!(upd_out.contains("Dry run spool `@algebra` (v1.0.0 -> v2.0.0"));
    assert!(upd_out.contains("changed"));
}

#[test]
fn spool_store_cli_sha256_add_and_expanded_tex_roundtrip() {
    let store_dir = tempfile::tempdir().unwrap();
    let provider_dir = tempfile::tempdir().unwrap();
    let consumer_dir = tempfile::tempdir().unwrap();
    let outside_dir = tempfile::tempdir().unwrap();
    let store = store_dir.path();
    let provider = provider_dir.path();
    let consumer = consumer_dir.path();

    let run_with_store = |cwd: &std::path::Path, args: &[&str]| {
        ac_cmd(cwd)
            .env("AUTOCRANK_SPOOL_DIR", store)
            .args(args)
            .output()
            .expect("run autocrank with custom spool store")
    };

    // 1. Seed a provider workspace with an expanded_tex convention and pack it.
    assert_ok(
        &run_with_store(
            provider,
            &[
                "init",
                provider.to_str().unwrap(),
                "--name",
                "langlands-pack",
                "--thread",
                "sheaves",
                "--no-nix",
                "--no-git",
            ],
        ),
        "init provider",
    );
    assert_ok(
        &run_with_store(
            provider,
            &[
                "convention",
                "add",
                "--shared",
                "cF",
                "--tex",
                "\\mathcal{F}",
                "--expanded-tex",
                "\\operatorname{Perv}(\\operatorname{Bun}_G)",
                "--def",
                "Perverse sheaf on Bun_G",
            ],
        ),
        "add expanded_tex convention",
    );
    assert_ok(
        &run_with_store(provider, &["new-card", "sheaves", "Hecke eigenobject"]),
        "new card",
    );
    assert_ok(
        &run_with_store(
            provider,
            &["thread", "export", "sheaves", "hecke-eigenobject"],
        ),
        "export card",
    );
    let packed = provider.join("langlands.spool");
    assert_ok(
        &run_with_store(
            provider,
            &[
                "spool",
                "pack",
                "sheaves",
                "-o",
                packed.to_str().unwrap(),
                "--name",
                "langlands",
                "--version",
                "1.0.0",
                "--timestamp",
                "2026-01-01T00:00:00Z",
            ],
        ),
        "pack langlands",
    );

    // 2. Mount into consumer workspace by path first (populates the shared machine store).
    assert_ok(
        &run_with_store(
            consumer,
            &[
                "init",
                consumer.to_str().unwrap(),
                "--name",
                "consumer-ws",
                "--thread",
                "main",
                "--no-nix",
                "--no-git",
            ],
        ),
        "init consumer",
    );
    assert_ok(
        &run_with_store(consumer, &["spool", "add", packed.to_str().unwrap()]),
        "add by file path",
    );

    // 3. `spool store list --json` works outside any workspace and reports the cached pack.
    let list_out = assert_ok(
        &run_with_store(outside_dir.path(), &["spool", "store", "list", "--json"]),
        "spool store list outside workspace",
    );
    let list_json: serde_json::Value = serde_json::from_str(&list_out).unwrap();
    let entries = list_json["entries"].as_array().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0]["pack_name"], "langlands");
    let sha = entries[0]["file_sha256"].as_str().unwrap().to_string();

    // 4. Mount into a second workspace directly via `sha256:<hex>` without the original file.
    let consumer2_dir = tempfile::tempdir().unwrap();
    let consumer2 = consumer2_dir.path();
    assert_ok(
        &run_with_store(
            consumer2,
            &[
                "init",
                consumer2.to_str().unwrap(),
                "--name",
                "consumer-2",
                "--thread",
                "main",
                "--no-nix",
                "--no-git",
            ],
        ),
        "init consumer2",
    );
    let sha_ref = format!("sha256:{sha}");
    assert_ok(
        &run_with_store(
            consumer2,
            &["spool", "add", &sha_ref, "--note", "Keep this note"],
        ),
        "add via sha256:<hex>",
    );
    // Re-adding the exact same SHA must preserve origin_note, trust, sources, and extra keys.
    let spools_toml_path = consumer2.join("spools.toml");
    let orig_toml = fs::read_to_string(&spools_toml_path).unwrap();
    let patched_toml = orig_toml.replace("trust = \"adopted\"", "trust = \"trusted\"")
        + "future_mount_flag = \"keep-me\"\n";
    fs::write(&spools_toml_path, patched_toml).unwrap();
    assert_ok(
        &run_with_store(consumer2, &["spool", "add", &sha_ref]),
        "re-add same sha256 preserves metadata",
    );
    let after_readd = fs::read_to_string(&spools_toml_path).unwrap();
    assert!(after_readd.contains("trust = \"trusted\""), "{after_readd}");
    assert!(after_readd.contains("Keep this note"), "{after_readd}");
    assert!(
        after_readd.contains("future_mount_flag = \"keep-me\""),
        "{after_readd}"
    );

    // 5. `spool store prune` in worker mode is refused; dry-run works cleanly outside a workspace.
    let worker_out = ac_cmd(outside_dir.path())
        .env("AUTOCRANK_SPOOL_DIR", store)
        .env("AUTOCRANK_COOK_WORKER", "1")
        .args(["spool", "store", "prune", &sha[..12]])
        .output()
        .unwrap();
    assert!(
        !worker_out.status.success(),
        "spool store prune must be refused inside AUTOCRANK_COOK_WORKER"
    );

    let dry_out = assert_ok(
        &run_with_store(
            outside_dir.path(),
            &["spool", "store", "prune", &sha[..12], "--json"],
        ),
        "dry-run prune by prefix",
    );
    let dry_json: serde_json::Value = serde_json::from_str(&dry_out).unwrap();
    assert_eq!(dry_json["applied"], false);
    assert_eq!(dry_json["matched"].as_array().unwrap().len(), 1);

    // 6. `--unused-in-workspace` fails closed when `spools.toml` is malformed.
    fs::write(consumer2.join("spools.toml"), "not = [valid toml\n").unwrap();
    let bad_prune = run_with_store(
        consumer2,
        &["spool", "store", "prune", "--unused-in-workspace"],
    );
    assert!(
        !bad_prune.status.success(),
        "prune --unused-in-workspace must fail closed on invalid spools.toml"
    );

    // 7. Corrupting the cached blob causes `spool add sha256:<hex>` to fail integrity verification.
    let blob_path = store
        .join("blobs/sha256")
        .join(&sha[..2])
        .join(format!("{sha}.spool"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&blob_path, fs::Permissions::from_mode(0o644)).unwrap();
    }
    fs::write(&blob_path, b"corrupted spool bytes").unwrap();
    let consumer3_dir = tempfile::tempdir().unwrap();
    let consumer3 = consumer3_dir.path();
    assert_ok(
        &run_with_store(
            consumer3,
            &[
                "init",
                consumer3.to_str().unwrap(),
                "--name",
                "consumer-3",
                "--thread",
                "main",
                "--no-nix",
                "--no-git",
            ],
        ),
        "init consumer3",
    );
    let corrupt_add = run_with_store(consumer3, &["spool", "add", &sha_ref]);
    assert!(
        !corrupt_add.status.success(),
        "corrupted cached blob must be rejected on sha256:<hex> add"
    );
}

#[test]
fn spool_pack_preserves_human_signoff_taint_category_round_trip() {
    let store_dir = tempfile::tempdir().unwrap();
    let store = store_dir.path();
    let provider_dir = tempfile::tempdir().unwrap();
    let provider = provider_dir.path();

    assert_ok(
        &run_ac(
            provider,
            &[
                "init",
                provider.to_str().unwrap(),
                "--name",
                "signoff-provider",
                "--thread",
                "main",
                "--no-nix",
                "--no-git",
            ],
        ),
        "init provider",
    );
    assert_ok(
        &run_ac(
            provider,
            &[
                "source",
                "add",
                "--id",
                "book1",
                "--kind",
                "book",
                "--citation",
                "Book One",
            ],
        ),
        "add book1",
    );
    assert_ok(
        &run_ac(
            provider,
            &[
                "source",
                "add-excerpt",
                "book1",
                "Key Lemma",
                "--slug",
                "key-lemma",
                "--locator",
                "Lem. 1.1",
                "--body",
                "Every finite group has finite order.",
            ],
        ),
        "add draft excerpt",
    );
    assert_ok(
        &run_ac(
            provider,
            &[
                "new-card",
                "main",
                "Corollary From Draft",
                "--slug",
                "cor-draft",
                "--source",
                "book1#key-lemma",
            ],
        ),
        "new card citing draft excerpt",
    );

    let spool_file = provider.join("signoff.spool");
    assert_ok(
        &run_ac(
            provider,
            &[
                "spool",
                "pack",
                "main",
                "-o",
                spool_file.to_str().unwrap(),
                "--name",
                "signoffpack",
                "--version",
                "1.0.0",
                "--timestamp",
                "2026-01-01T00:00:00Z",
            ],
        ),
        "pack signoff spool",
    );

    let consumer_dir = tempfile::tempdir().unwrap();
    let consumer = consumer_dir.path();
    assert_ok(
        &run_ac(
            consumer,
            &[
                "init",
                consumer.to_str().unwrap(),
                "--name",
                "signoff-consumer",
                "--thread",
                "main",
                "--no-nix",
                "--no-git",
            ],
        ),
        "init consumer",
    );
    let add_out = ac_cmd(consumer)
        .env("AUTOCRANK_SPOOL_DIR", store)
        .args(["spool", "add", spool_file.to_str().unwrap()])
        .output()
        .unwrap();
    assert_ok(&add_out, "add signoff spool");
    assert_ok(
        &run_ac(
            consumer,
            &[
                "new-card",
                "main",
                "Downstream Theorem",
                "--slug",
                "thm-down",
            ],
        ),
        "new downstream card",
    );
    let link_out = ac_cmd(consumer)
        .env("AUTOCRANK_SPOOL_DIR", store)
        .args([
            "link",
            "main",
            "thm-down",
            "--dep",
            "@signoffpack/cor-draft",
        ])
        .output()
        .unwrap();
    assert_ok(&link_out, "link downstream card to spool item");

    let pin_raw = fs::read_to_string(consumer.join(".evidence/_spools/signoffpack.json")).unwrap();
    assert!(
        pin_raw.contains("\"category\": \"human_signoff\""),
        "packed spool pin must serialize TaintCategory::HumanSignoff as snake_case `human_signoff`, got:\n{pin_raw}"
    );
    assert!(
        !pin_raw.contains("humansignoff"),
        "packed spool pin must not emit concatenated `humansignoff`, got:\n{pin_raw}"
    );

    let st_out = ac_cmd(consumer)
        .env("AUTOCRANK_SPOOL_DIR", store)
        .args(["status", "--json"])
        .output()
        .unwrap();
    let st_stdout = assert_ok(&st_out, "status --json");
    let st_json: serde_json::Value = serde_json::from_str(&st_stdout)
        .unwrap_or_else(|e| panic!("invalid status --json output ({e}):\n{st_stdout}"));
    let taints = st_json["main"]["thm-down"]["taint_entries"]
        .as_array()
        .expect("thm-down taint_entries array");
    assert!(
        taints.iter().any(|t| {
            t["category"] == "human_signoff"
                && t["message"]
                    .as_str()
                    .is_some_and(|m| m.contains("@signoffpack/cor-draft"))
        }),
        "consumer status --json must propagate upstream human_signoff taint category, got:\n{st_stdout}"
    );
}
