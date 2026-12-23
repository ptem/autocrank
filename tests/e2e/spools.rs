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
    assert!(pack_a.contains("1 exported, 1 vendored DEF stubs"));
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
        check_json.contains("adopted") || check_json.contains("Unverified"),
        "expected adopted caveat in status json:\n{check_json}"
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
