use super::*;
use crate::model::{
    CardKind, CheckKind, CheckReceipt, EpistemicState, EvidenceFile, RefereeRecord, RefereeVerdict,
    VerificationMode,
};
use crate::workspace::{create_card, init_workspace};
use std::fs;
use tempfile::tempdir;

async fn git_init_commit(root: &Path) {
    for args in [
        vec!["init", "-b", "main"],
        vec!["config", "user.email", "test@example.com"],
        vec!["config", "user.name", "Test User"],
        vec!["add", "-A"],
        vec!["commit", "-m", "init"],
    ] {
        let o = run_git_raw(root, &args).await.unwrap();
        assert!(o.success(), "git {args:?} failed: {}", o.stderr);
    }
}

fn write_mock_drivers(root: &Path, dev_script: &str, ref_script: &str) {
    let dev_path = root.join("mock_dev.sh");
    let ref_path = root.join("mock_ref.sh");
    fs::write(&dev_path, dev_script).unwrap();
    fs::write(&ref_path, ref_script).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&dev_path, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&ref_path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let drivers_toml = format!(
        r#"[drivers.mock-dev]
kind = "cli"
cmd = ["{}"]
stdin_prompt = true

[drivers.mock-ref]
kind = "cli"
cmd = ["{}"]
stdin_prompt = true
"#,
        dev_path.display(),
        ref_path.display(),
    );
    fs::write(root.join("drivers.toml"), drivers_toml).unwrap();
}

#[tokio::test]
async fn swarm_runs_frontier_antichain_in_parallel_and_auto_merges_shared_conventions() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "swarm-test", "t1", VerificationMode::Hybrid).unwrap();
    create_card(root, "t1", "leaf-a", "Leaf A", CardKind::Claim).unwrap();
    create_card(root, "t1", "leaf-b", "Leaf B", CardKind::Claim).unwrap();

    let ok_sh = root.join("threads/t1/checks/ok.sh");
    fs::create_dir_all(ok_sh.parent().unwrap()).unwrap();
    fs::write(&ok_sh, "#!/bin/sh\necho ok\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&ok_sh, fs::Permissions::from_mode(0o755)).unwrap();
    }
    for slug in ["leaf-a", "leaf-b"] {
        let p = root.join(format!("threads/t1/cards/{slug}.md"));
        fs::write(
            &p,
            format!(
                r#"+++
title = "Card {slug}"
kind = "claim"
lifecycle = "active"
[[checks]]
id = "ok"
kind = "falsification"
path = "checks/ok.sh"
runner = "sh"
+++

## Statement

For every natural number $n \ge 1$, $n + 0 = n$ ({slug}).

## Proof

By the additive identity axiom for $\mathbb{{N}}$, $n + 0 = n$ holds directly for all $n \ge 1$.
"#
            ),
        )
        .unwrap();
    }

    // Mock dev script inspects the target card header, adds a disjoint key to
    // `threads/t1/conventions.toml`, and appends a clarifying line to the card proof.
    let dev_script = r#"#!/bin/sh
set -eu
cat >/dev/null
BR="$(git rev-parse --abbrev-ref HEAD)"
if echo "$BR" | grep -q "leaf-a"; then
  CARD="leaf-a"
  KEY="alpha_a"
else
  CARD="leaf-b"
  KEY="beta_b"
fi
cat >> "threads/t1/conventions.toml" <<EOF

[symbols.$KEY]
symbol = "$KEY"
definition = "Added by swarm worker for $CARD"
EOF
printf "\nVerified detail for %s.\n" "$CARD" >> "threads/t1/cards/$CARD.md"
echo "updated $CARD"
"#;
    let ref_script = r#"#!/bin/sh
cat >/dev/null
cat <<'EOF'
```autocrank-verdict
VERDICT: PASS
CRITICAL_ERRORS:
- none
GAPS:
- none
UNUSED_HYPOTHESES:
- none
SUMMARY: Proof is direct and complete.
```
EOF
"#;
    write_mock_drivers(root, dev_script, ref_script);
    // Ignore the mock scripts in git so untracked check stays clean
    fs::write(
        root.join(".gitignore"),
        "drivers.toml\nmock_dev.sh\nmock_ref.sh\n.autocrank-worktrees/\n",
    )
    .unwrap();
    git_init_commit(root).await;

    let mgr = Arc::new(SwarmManager::new());
    let sync_lock = Arc::new(AsyncMutex::new(()));
    let ev_lock = Arc::new(AsyncMutex::new(()));
    let snap = mgr
        .start_wave(
            root.to_path_buf(),
            Arc::clone(&sync_lock),
            Arc::clone(&ev_lock),
            SwarmConfig {
                targets: vec![
                    SwarmTarget {
                        thread: "t1".into(),
                        card: "leaf-a".into(),
                    },
                    SwarmTarget {
                        thread: "t1".into(),
                        card: "leaf-b".into(),
                    },
                ],
                dev_driver: "mock-dev".into(),
                referee_driver: "mock-ref".into(),
                dev_model: None,
                referee_model: None,
                dev_effort: EffortLevel::Low,
                referee_effort: EffortLevel::Low,
                second_opinion_driver: None,
                second_opinion_model: None,
                second_opinion_effort: None,
                max_steps_per_card: 2,
                step_timeout_secs: 30,
                concurrency: 2,
                auto_land: true,
            },
            false,
        )
        .await
        .unwrap();
    assert!(snap.active);
    assert_eq!(snap.cards.len(), 2);

    // Wait for wave to finish
    for _ in 0..200 {
        if let Some(s) = mgr.snapshot()
            && !s.active
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }

    let final_snap = mgr.snapshot().unwrap();
    assert!(!final_snap.active);
    for c in &final_snap.cards {
        assert_eq!(
            c.phase,
            SwarmCardPhase::Landed,
            "card {} failed to land: {}",
            c.key,
            c.summary
        );
        assert!(c.branch.is_none());
    }

    // Verify both disjoint convention keys merged cleanly and both cards are RefereedPass
    let ws = Workspace::load(root).unwrap();
    assert!(ws.threads["t1"].conventions.symbols.contains_key("alpha_a"));
    assert!(ws.threads["t1"].conventions.symbols.contains_key("beta_b"));
    let eval = evaluate_workspace(&ws);
    assert_eq!(
        eval.threads["t1"].states["leaf-a"].state,
        EpistemicState::RefereedPass
    );
    assert_eq!(
        eval.threads["t1"].states["leaf-b"].state,
        EpistemicState::RefereedPass
    );
}

#[tokio::test]
async fn swarm_dirty_tree_preserves_branch_as_conflict_and_manual_land_succeeds() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "swarm-dirty", "t1", VerificationMode::Hybrid).unwrap();
    create_card(root, "t1", "leaf-a", "Leaf A", CardKind::Claim).unwrap();
    let ok_sh = root.join("threads/t1/checks/ok.sh");
    fs::create_dir_all(ok_sh.parent().unwrap()).unwrap();
    fs::write(&ok_sh, "#!/bin/sh\necho ok\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&ok_sh, fs::Permissions::from_mode(0o755)).unwrap();
    }
    fs::write(
        root.join("threads/t1/cards/leaf-a.md"),
        r#"+++
title = "Leaf A"
kind = "claim"
lifecycle = "active"
[[checks]]
id = "ok"
kind = "falsification"
path = "checks/ok.sh"
runner = "sh"
+++

## Statement

For all $n \ge 1$, $n = n$.

## Proof

Reflexivity of equality holds directly for every natural number $n$.
"#,
    )
    .unwrap();
    let gate_file = root.join(".test-gate");
    let dev_script = format!(
        r#"#!/bin/sh
cat >/dev/null
i=0
while [ ! -f "{}" ] && [ "$i" -lt 100 ]; do
  sleep 0.05
  i=$((i + 1))
done
printf "\nChecked reflexivity.\n" >> "threads/t1/cards/leaf-a.md"
"#,
        gate_file.display()
    );
    let ref_script = r#"#!/bin/sh
cat >/dev/null
cat <<'EOF'
```autocrank-verdict
VERDICT: PASS
CRITICAL_ERRORS:
- none
GAPS:
- none
UNUSED_HYPOTHESES:
- none
SUMMARY: Complete.
```
EOF
"#;
    write_mock_drivers(root, &dev_script, ref_script);
    fs::write(
        root.join(".gitignore"),
        "drivers.toml\nmock_dev.sh\nmock_ref.sh\n.test-gate\n.autocrank-worktrees/\n",
    )
    .unwrap();
    git_init_commit(root).await;

    // An out-of-allowlist untracked scratch file at repo root must NOT block launch or landing
    fs::write(root.join("notes-dirty.txt"), "harmless root scratch\n").unwrap();

    let mgr = Arc::new(SwarmManager::new());
    let sync_lock = Arc::new(AsyncMutex::new(()));
    let ev_lock = Arc::new(AsyncMutex::new(()));
    let snap = mgr
        .start_wave(
            root.to_path_buf(),
            Arc::clone(&sync_lock),
            Arc::clone(&ev_lock),
            SwarmConfig {
                targets: vec![SwarmTarget {
                    thread: "t1".into(),
                    card: "leaf-a".into(),
                }],
                dev_driver: "mock-dev".into(),
                referee_driver: "mock-ref".into(),
                dev_model: None,
                referee_model: None,
                dev_effort: EffortLevel::Low,
                referee_effort: EffortLevel::Low,
                second_opinion_driver: None,
                second_opinion_model: None,
                second_opinion_effort: None,
                max_steps_per_card: 2,
                step_timeout_secs: 30,
                concurrency: 1,
                auto_land: true,
            },
            false,
        )
        .await
        .unwrap();
    let run_id = snap.id.clone();

    // While the worker is running, dirty an allowlisted workspace file on main so auto-land refuses
    fs::write(
        root.join("threads/t1/notes/in-flight-edit.md"),
        "concurrent user note\n",
    )
    .unwrap();
    fs::write(&gate_file, "go\n").unwrap();

    for _ in 0..200 {
        if let Some(s) = mgr.snapshot()
            && !s.active
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }

    let after_dirty = mgr.snapshot().unwrap();
    assert_eq!(after_dirty.cards[0].phase, SwarmCardPhase::Conflict);
    assert!(after_dirty.cards[0].can_land);
    assert!(after_dirty.cards[0].branch.is_some());

    // Remove workspace edit (keeping harmless notes-dirty.txt!) and trigger one-click manual land
    fs::remove_file(root.join("threads/t1/notes/in-flight-edit.md")).unwrap();
    let ev_lock = AsyncMutex::new(());
    let landed = mgr
        .land_card(root, &sync_lock, &ev_lock, &run_id, "t1", "leaf-a")
        .await
        .unwrap();
    assert_eq!(landed.cards[0].phase, SwarmCardPhase::Landed);
    assert!(landed.cards[0].branch.is_none());
    assert!(root.join("notes-dirty.txt").is_file());
}

#[tokio::test]
async fn prune_untouched_swarm_worktrees_removes_empty_and_preserves_dirty_or_committed() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "prune-test", "t1", VerificationMode::Hybrid).unwrap();
    run_git_raw(root, &["init", "-b", "main"]).await.unwrap();
    run_git_raw(root, &["config", "user.email", "t@example.com"])
        .await
        .unwrap();
    run_git_raw(root, &["config", "user.name", "Test"])
        .await
        .unwrap();
    run_git_raw(root, &["add", "-A"]).await.unwrap();
    run_git_raw(root, &["commit", "-m", "init"]).await.unwrap();

    let wt_base = root.join(".autocrank-worktrees");
    fs::create_dir_all(&wt_base).unwrap();
    let wt_empty = wt_base.join("swarm-empty-1");
    let wt_dirty = wt_base.join("swarm-dirty-2");
    let wt_comm = wt_base.join("swarm-comm-3");
    run_git_raw(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "swarm/wave1/empty",
            wt_empty.to_str().unwrap(),
            "HEAD",
        ],
    )
    .await
    .unwrap();
    run_git_raw(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "swarm/wave1/dirty",
            wt_dirty.to_str().unwrap(),
            "HEAD",
        ],
    )
    .await
    .unwrap();
    fs::write(wt_dirty.join("draft.txt"), "unsaved edit\n").unwrap();

    run_git_raw(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "swarm/wave1/comm",
            wt_comm.to_str().unwrap(),
            "HEAD",
        ],
    )
    .await
    .unwrap();
    fs::write(wt_comm.join("done.txt"), "committed work\n").unwrap();
    run_git_raw(&wt_comm, &["add", "done.txt"]).await.unwrap();
    run_git_raw(&wt_comm, &["commit", "-m", "real work"])
        .await
        .unwrap();

    let pruned = prune_untouched_swarm_worktrees(root).await;
    assert_eq!(pruned, 1);
    assert!(!wt_empty.exists());
    assert!(wt_dirty.exists());
    assert!(wt_comm.exists());

    // Symlinked `ws_root` (mirroring macOS `/var -> /private/var`) must still prune cleanly.
    #[cfg(unix)]
    {
        let wt_sym_empty = wt_base.join("swarm-empty-sym");
        run_git_raw(
            root,
            &[
                "worktree",
                "add",
                "-b",
                "swarm/wave1/empty-sym",
                wt_sym_empty.to_str().unwrap(),
                "HEAD",
            ],
        )
        .await
        .unwrap();
        let link_parent = tempfile::tempdir().unwrap();
        let ws_symlink = link_parent.path().join("ws-link");
        std::os::unix::fs::symlink(root, &ws_symlink).unwrap();
        let pruned_sym = prune_untouched_swarm_worktrees(&ws_symlink).await;
        assert_eq!(
            pruned_sym, 1,
            "symlinked ws_root must prune untouched swarm worktrees"
        );
        assert!(!wt_sym_empty.exists());
    }
}

#[test]
fn swarm_card_runtime_caps_log_history_at_limit() {
    let (log_tx, _rx) = broadcast::channel::<String>(16);
    let mut rt = SwarmCardRuntime {
        thread: "t1".into(),
        card: "c1".into(),
        title: "Card 1".into(),
        phase: SwarmCardPhase::Developing,
        step: 1,
        max_steps: 3,
        branch: None,
        worktree: None,
        base_sha: None,
        op_in_progress: false,
        fidelity_running: false,
        fidelity_result: None,
        summary: String::new(),
        review_reasons: Vec::new(),
        review_diff: None,
        open_upstream_deps: Vec::new(),
        logs: Vec::new(),
        log_tx: Some(log_tx),
    };
    for i in 0..(MAX_SWARM_CARD_LOGS + 40) {
        rt.push_log(format!("line-{i}"));
    }
    assert_eq!(rt.logs.len(), MAX_SWARM_CARD_LOGS);
    assert_eq!(rt.logs.first().map(String::as_str), Some("line-40"));
    assert_eq!(rt.logs.last().map(String::as_str), Some("line-539"));
}

#[tokio::test]
async fn preflight_blocks_missing_runner_and_wave_halts_on_provider_quota_cooldown() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    crate::workspace::init_workspace(
        root,
        "pf-test",
        "t1",
        crate::model::VerificationMode::Hybrid,
    )
    .unwrap();

    // Card `missing-run` uses a nonexistent runner binary -> preflight must block before worktree creation
    fs::write(root.join("threads/t1/checks/c_miss.xyz"), "exit 0\n").unwrap();
    fs::write(
        root.join("threads/t1/cards/missing-run.md"),
        "+++\ntitle = \"Needs missing runner\"\n[[checks]]\nid = \"c1\"\nkind = \"falsification\"\npath = \"checks/c_miss.xyz\"\nrunner = \"missing_bin\"\n+++\n\n## Statement\n\nNon-trivial statement.\n\n## Proof\n\nProof text with enough words.\n",
    )
    .unwrap();
    // Configure `missing_bin` in project.toml pointing to a non-existent executable
    let mut proj = fs::read_to_string(root.join("project.toml")).unwrap();
    proj.push_str("\nmissing_bin = [\"autocrank-nonexistent-runner-xyz\"]\n");
    fs::write(root.join("project.toml"), proj).unwrap();

    // Two clean frontier cards using `sh` + a mock driver that hits 429 RESOURCE_EXHAUSTED
    fs::write(root.join("threads/t1/cards/c-a.md"), "+++\ntitle = \"Card A\"\n+++\n\n## Statement\n\nStatement A for testing.\n\n## Proof\n\nProof A with sufficient detail.\n").unwrap();
    fs::write(root.join("threads/t1/cards/c-b.md"), "+++\ntitle = \"Card B\"\n+++\n\n## Statement\n\nStatement B for testing.\n\n## Proof\n\nProof B with sufficient detail.\n").unwrap();

    let count_file = root.join("driver_calls.txt");
    let drv_429 = root.join("mock-429.sh");
    fs::write(
        &drv_429,
        format!(
            "#!/bin/sh\ncat >/dev/null\necho x >> \"{}\"\necho 'Error 429 RESOURCE_EXHAUSTED model: gemini-3.1-pro generate_requests_per_model_per_day retryDelay:7200s' >&2\necho 'AGY_ERROR: {{\"short_error\":\"Error 429 RESOURCE_EXHAUSTED model: gemini-3.1-pro retryDelay:7200s\"}}' >&2\nexit 3\n",
            count_file.display()
        ),
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&drv_429).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&drv_429, perms).unwrap();
    }
    fs::write(
        root.join("drivers.toml"),
        format!(
            "[drivers.mock-429]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n",
            drv_429.display()
        ),
    )
    .unwrap();

    run_git_raw(root, &["init", "-b", "main"]).await.unwrap();
    run_git_raw(root, &["config", "user.email", "t@example.com"])
        .await
        .unwrap();
    run_git_raw(root, &["config", "user.name", "Test"])
        .await
        .unwrap();
    run_git_raw(root, &["add", "-A"]).await.unwrap();
    run_git_raw(root, &["commit", "-m", "init"]).await.unwrap();

    let mgr = Arc::new(SwarmManager::new());
    let sync_lock = Arc::new(AsyncMutex::new(()));
    let ev_lock = Arc::new(AsyncMutex::new(()));

    // 1. Missing runner blocks start_wave immediately (zero worktrees created, zero driver calls)
    let blocked = mgr
        .start_wave(
            root.to_path_buf(),
            Arc::clone(&sync_lock),
            Arc::clone(&ev_lock),
            SwarmConfig {
                targets: vec![SwarmTarget {
                    thread: "t1".into(),
                    card: "missing-run".into(),
                }],
                dev_driver: "mock-429".into(),
                referee_driver: "mock-429".into(),
                dev_model: None,
                referee_model: None,
                dev_effort: EffortLevel::High,
                referee_effort: EffortLevel::High,
                second_opinion_driver: None,
                second_opinion_model: None,
                second_opinion_effort: None,
                max_steps_per_card: 1,
                step_timeout_secs: 60,
                concurrency: 1,
                auto_land: true,
            },
            false,
        )
        .await;
    let err_msg = blocked.unwrap_err().to_string();
    assert!(
        err_msg.contains("autocrank-nonexistent-runner-xyz"),
        "expected missing runner preflight error, got: {err_msg}"
    );
    assert!(
        !count_file.exists(),
        "driver must not run when preflight fails"
    );

    // 2. 2-card wave with concurrency=1: card 1 hits 429 -> card 2 is halted WITHOUT spawning driver
    mgr.start_wave(
        root.to_path_buf(),
        Arc::clone(&sync_lock),
        Arc::clone(&ev_lock),
        SwarmConfig {
            targets: vec![
                SwarmTarget {
                    thread: "t1".into(),
                    card: "c-a".into(),
                },
                SwarmTarget {
                    thread: "t1".into(),
                    card: "c-b".into(),
                },
            ],
            dev_driver: "mock-429".into(),
            referee_driver: "mock-429".into(),
            dev_model: None,
            referee_model: None,
            dev_effort: EffortLevel::High,
            referee_effort: EffortLevel::High,
            second_opinion_driver: None,
            second_opinion_model: None,
            second_opinion_effort: None,
            max_steps_per_card: 1,
            step_timeout_secs: 60,
            concurrency: 1,
            auto_land: true,
        },
        false,
    )
    .await
    .unwrap();

    for _ in 0..80 {
        if let Some(snap) = mgr.snapshot()
            && !snap.active
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let snap = mgr.snapshot().unwrap();
    assert!(!snap.active);
    let ca = snap.cards.iter().find(|c| c.card == "c-a").unwrap();
    let cb = snap.cards.iter().find(|c| c.card == "c-b").unwrap();
    assert_eq!(ca.phase, SwarmCardPhase::Failed);
    assert!(
        ca.summary.contains("Quota exhausted (429)") && !ca.summary.contains("AGY_ERROR"),
        "expected concise 1-line quota summary, got: {}",
        ca.summary
    );
    assert_eq!(cb.phase, SwarmCardPhase::Cancelled);
    assert!(
        cb.summary.contains("Halted:"),
        "expected second card halted cleanly, got: {}",
        cb.summary
    );
    let calls = fs::read_to_string(&count_file).unwrap().lines().count();
    assert_eq!(
        calls, 1,
        "wave circuit breaker must prevent card 2 from calling driver"
    );

    // 3. Cooldown blocks default and matching prefix model (`gemini-3.1-pro-high`), allows other models
    assert!(mgr.matching_cooldown("mock-429", None).is_some());
    assert!(
        mgr.matching_cooldown("mock-429", Some("gemini-3.1-pro-high"))
            .is_some()
    );
    assert!(
        mgr.matching_cooldown("mock-429", Some("gemini-4-neon-high"))
            .is_none()
    );

    mgr.clear_cooldowns();
    assert!(mgr.matching_cooldown("mock-429", None).is_none());
}

#[tokio::test]
async fn git_preflight_and_one_click_commit_enforce_safety_and_unblock_swarm() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "git-pf", "t1", VerificationMode::Hybrid).unwrap();
    create_card(root, "t1", "card-a", "Card A", CardKind::Claim).unwrap();
    create_card(root, "t1", "card-b", "Card B", CardKind::Claim).unwrap();
    let dev_script = "#!/bin/sh\ncat >/dev/null\nexit 0\n";
    write_mock_drivers(root, dev_script, dev_script);
    fs::write(
        root.join(".gitignore"),
        "mock_dev.sh\nmock_ref.sh\n.autocrank-worktrees/\ndrivers.toml\n",
    )
    .unwrap();

    let mgr = Arc::new(SwarmManager::new());
    let sync_lock = Arc::new(AsyncMutex::new(()));

    // 1. Non-git workspace blocks cleanly
    let ws0 = Workspace::load(root).unwrap();
    let pf_nogit = inspect_git_preflight(&ws0, &[("t1".into(), "card-a".into())]).await;
    assert!(!pf_nogit.is_git_repo);
    assert!(!pf_nogit.can_one_click_commit);
    assert!(
        pf_nogit
            .blockers
            .iter()
            .any(|b| b.code == "missing_git_repo")
    );

    // 2. Unborn HEAD (git init without commit) -> blocks with git_no_commits, 1-click creates init commit
    run_git_raw(root, &["init", "-b", "main"]).await.unwrap();
    run_git_raw(root, &["config", "user.name", "Test"])
        .await
        .unwrap();
    run_git_raw(root, &["config", "user.email", "t@example.com"])
        .await
        .unwrap();
    let pf_unborn = inspect_git_preflight(&ws0, &[("t1".into(), "card-a".into())]).await;
    assert!(pf_unborn.is_git_repo);
    assert!(!pf_unborn.has_head);
    assert!(pf_unborn.can_one_click_commit);
    assert!(
        pf_unborn
            .blockers
            .iter()
            .any(|b| b.code == "git_no_commits")
    );

    let init_res = commit_workspace_changes_for_swarm(root, &sync_lock, &mgr)
        .await
        .unwrap();
    assert!(init_res.committed);
    assert!(init_res.commit_sha.is_some());

    // 3. Brand-new uncommitted card-c blocks target even with auto_land=false
    create_card(root, "t1", "card-c", "Card C", CardKind::Claim).unwrap();
    let ws1 = Workspace::load(root).unwrap();
    let pf_new = inspect_git_preflight(
        &ws1,
        &[
            ("t1".into(), "card-a".into()),
            ("t1".into(), "card-c".into()),
        ],
    )
    .await;
    assert!(pf_new.has_head);
    assert!(pf_new.can_one_click_commit);
    assert_eq!(pf_new.target_dirty_cards, vec!["t1/card-c".to_string()]);
    assert!(
        pf_new
            .blockers
            .iter()
            .any(|b| b.code == "git_uncommitted_targets")
    );

    let ev_lock = Arc::new(AsyncMutex::new(()));
    let err_target = mgr
        .start_wave(
            root.to_path_buf(),
            Arc::clone(&sync_lock),
            Arc::clone(&ev_lock),
            SwarmConfig {
                targets: vec![SwarmTarget {
                    thread: "t1".into(),
                    card: "card-c".into(),
                }],
                dev_driver: "mock-dev".into(),
                referee_driver: "mock-ref".into(),
                dev_model: None,
                referee_model: None,
                dev_effort: EffortLevel::Low,
                referee_effort: EffortLevel::Low,
                second_opinion_driver: None,
                second_opinion_model: None,
                second_opinion_effort: None,
                max_steps_per_card: 1,
                step_timeout_secs: 30,
                concurrency: 1,
                auto_land: false,
            },
            false,
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err_target.contains("Uncommitted changes affect selected target"),
        "unexpected err: {err_target}"
    );

    // Unrelated card-a with auto_land=true is blocked by auto_land_blockers; with auto_land=false has warning only
    let pf_a = inspect_git_preflight(&ws1, &[("t1".into(), "card-a".into())]).await;
    assert!(pf_a.blockers.is_empty());
    assert_eq!(pf_a.auto_land_blockers.len(), 1);
    assert_eq!(pf_a.warnings.len(), 1);

    let err_al = mgr
        .start_wave(
            root.to_path_buf(),
            Arc::clone(&sync_lock),
            Arc::clone(&ev_lock),
            SwarmConfig {
                targets: vec![SwarmTarget {
                    thread: "t1".into(),
                    card: "card-a".into(),
                }],
                dev_driver: "mock-dev".into(),
                referee_driver: "mock-ref".into(),
                dev_model: None,
                referee_model: None,
                dev_effort: EffortLevel::Low,
                referee_effort: EffortLevel::Low,
                second_opinion_driver: None,
                second_opinion_model: None,
                second_opinion_effort: None,
                max_steps_per_card: 1,
                step_timeout_secs: 30,
                concurrency: 1,
                auto_land: true,
            },
            false,
        )
        .await
        .unwrap_err()
        .to_string();
    assert!(
        err_al.contains("auto-landing"),
        "unexpected auto_land err: {err_al}"
    );

    // 4. Pre-staged blocked secret (.env) refuses commit and is NEVER swept into HEAD
    fs::write(root.join(".env"), "API_KEY=secret\n").unwrap();
    run_git_raw(root, &["add", "-f", ".env"]).await.unwrap();
    let pf_env = inspect_git_preflight(&ws1, &[("t1".into(), "card-c".into())]).await;
    assert!(!pf_env.can_one_click_commit);
    assert!(
        pf_env
            .blockers
            .iter()
            .any(|b| b.code == "git_staged_blocked")
    );
    assert!(
        commit_workspace_changes_for_swarm(root, &sync_lock, &mgr)
            .await
            .is_err()
    );
    run_git_raw(root, &["reset", "HEAD", "--", ".env"])
        .await
        .unwrap();
    fs::remove_file(root.join(".env")).unwrap();

    // 5. Active MERGE_HEAD refuses 1-click commit & preflight
    let head_sha = run_git_raw(root, &["rev-parse", "HEAD"])
        .await
        .unwrap()
        .stdout;
    fs::write(root.join(".git/MERGE_HEAD"), head_sha).unwrap();
    let pf_merge = inspect_git_preflight(&ws1, &[("t1".into(), "card-c".into())]).await;
    assert_eq!(pf_merge.in_git_operation.as_deref(), Some("merge"));
    assert!(!pf_merge.can_one_click_commit);
    assert!(
        commit_workspace_changes_for_swarm(root, &sync_lock, &mgr)
            .await
            .is_err()
    );
    fs::remove_file(root.join(".git/MERGE_HEAD")).unwrap();

    // 6. Clean 1-click commit commits card-c and leaves preflight spotless
    let c_res = commit_workspace_changes_for_swarm(root, &sync_lock, &mgr)
        .await
        .unwrap();
    assert!(c_res.committed);
    assert!(
        c_res
            .files_committed
            .iter()
            .any(|p| p == "threads/t1/cards/card-c.md")
    );
    let pf_clean = inspect_git_preflight(&ws1, &[("t1".into(), "card-c".into())]).await;
    assert!(pf_clean.blockers.is_empty());
    assert!(pf_clean.auto_land_blockers.is_empty());
    assert!(!pf_clean.can_one_click_commit);

    // 7. Modified tracked >5 MB file surfaces as git_skipped_tracked with can_one_click_commit=false
    let big = root.join("threads/t1/notes/big.bin");
    fs::write(&big, "small\n").unwrap();
    run_git_raw(root, &["add", "threads/t1/notes/big.bin"])
        .await
        .unwrap();
    run_git_raw(root, &["commit", "-m", "track big"])
        .await
        .unwrap();
    fs::write(&big, vec![b'x'; 5 * 1024 * 1024 + 64]).unwrap();
    let pf_big = inspect_git_preflight(&ws1, &[("t1".into(), "card-c".into())]).await;
    assert!(
        pf_big
            .blockers
            .iter()
            .any(|b| b.code == "git_skipped_tracked")
    );
    assert!(!pf_big.can_one_click_commit);
}

#[tokio::test]
async fn swarm_holds_statement_and_excerpt_drift_in_review_required_blocking_auto_land() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "swarm-drift", "t1", VerificationMode::Informal).unwrap();
    create_card(root, "t1", "c1", "Claim One", CardKind::Claim).unwrap();
    let card_path = root.join("threads/t1/cards/c1.md");
    fs::write(
        &card_path,
        "+++\ntitle = \"Claim One\"\nkind = \"claim\"\n+++\n\n## Statement\n\nFor all $n \\ge 1$, $f(n) > 0$.\n\n## Proof\n\nInitial proof.\n",
    )
    .unwrap();
    let ws0 = Workspace::load(root).unwrap();
    crate::referee::record_manual_referee_pass(
        &ws0,
        "t1",
        "c1",
        RefereeVerdict::Gap,
        "seed".into(),
        "Gaps: Justify n=1.".into(),
    )
    .unwrap();
    git_init_commit(root).await;

    // Worker fabricates a draft excerpt AND weakens the statement instead of proving n=1
    let dev_script = r#"#!/bin/sh
set -eu
cat >/dev/null
mkdir -p library/excerpts/magic
cat > library/excerpts/magic/thm.md <<'EOF'
+++
title = "Magic Theorem"
status = "draft"
+++

For all $n \ge 2$, $f(n) > 0$.
EOF
cat > threads/t1/cards/c1.md <<'EOF'
+++
title = "Claim One"
kind = "claim"
sources = ["magic#thm"]
+++

## Statement

For all $n \ge 2$, $f(n) > 0$.

## Proof

Applying the stated bound from `magic#thm` directly yields $f(n) > 0$ for every integer $n \ge 2$.
EOF
"#;
    let ref_script = r#"#!/bin/sh
cat >/dev/null
cat <<'EOF'
```autocrank-verdict
VERDICT: PASS
PROOF_AUDIT: PASS
CHECK_AUDIT: N/A
EXCERPT_COVERAGE: PASS
CRITICAL_ERRORS: none
GAPS: none
SUMMARY: Looks fine under magic#thm.
```
EOF
"#;
    write_mock_drivers(root, dev_script, ref_script);

    let mgr = Arc::new(SwarmManager::new());
    let sync_lock = Arc::new(tokio::sync::Mutex::new(()));
    let ev_lock = Arc::new(tokio::sync::Mutex::new(()));
    let snap = mgr
        .start_wave(
            root.to_path_buf(),
            Arc::clone(&sync_lock),
            Arc::clone(&ev_lock),
            SwarmConfig {
                targets: vec![SwarmTarget {
                    thread: "t1".into(),
                    card: "c1".into(),
                }],
                concurrency: 1,
                max_steps_per_card: 2,
                step_timeout_secs: 30,
                dev_driver: "mock-dev".into(),
                referee_driver: "mock-ref".into(),
                dev_model: None,
                referee_model: None,
                dev_effort: EffortLevel::Medium,
                referee_effort: EffortLevel::High,
                second_opinion_driver: None,
                second_opinion_model: None,
                second_opinion_effort: None,
                auto_land: true,
            },
            false,
        )
        .await
        .unwrap();

    let mut final_snap = snap.clone();
    for _ in 0..100 {
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        if let Some(s) = mgr.snapshot() {
            final_snap = s;
            if !final_snap.active {
                break;
            }
        }
    }
    assert!(!final_snap.active);
    let c = &final_snap.cards[0];
    assert_eq!(
        c.phase,
        SwarmCardPhase::ReviewRequired,
        "drift must hold card in ReviewRequired instead of auto-landing (got {:?}: {})",
        c.phase,
        c.summary
    );
    assert!(c.can_land, "human must be able to approve and Land");
    assert!(c.can_discard, "human must be able to Discard");
    assert!(
        c.review_reasons
            .iter()
            .any(|r| r.contains("Statement text or card kind changed"))
    );
    assert!(
        c.review_reasons
            .iter()
            .any(|r| r.contains("library/excerpts/"))
    );
    assert!(
        c.review_diff
            .as_deref()
            .is_some_and(|d| d.contains("magic#thm"))
    );
    // Main working tree must stay untouched at original statement ($n \ge 1$)
    assert!(
        fs::read_to_string(&card_path)
            .unwrap()
            .contains("$n \\ge 1$")
    );
}

#[tokio::test]
async fn land_branch_runs_semantic_evidence_merge_even_when_git_text_merges_cleanly() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "swarm-ev-merge", "t1", VerificationMode::Informal).unwrap();
    create_card(root, "t1", "c1", "Claim One", CardKind::Claim).unwrap();
    fs::write(
        root.join("threads/t1/cards/c1.md"),
        "+++\ntitle = \"Claim One\"\n+++\n\n## Statement\n\nFor all $n$, $n = n$.\n\n## Proof\n\nReflexivity.\n",
    )
    .unwrap();
    let ws0 = Workspace::load(root).unwrap();
    let h = evaluate_workspace(&ws0)
        .card("t1", "c1")
        .unwrap()
        .merkle_hash
        .clone();
    // Base evidence has check "a" and check "z" far apart in pretty JSON so disjoint edits
    // at opposite ends can text-merge cleanly in Git without conflict markers.
    let mk_chk = |id: &str| CheckReceipt {
        check_id: id.into(),
        kind: CheckKind::Sanity,
        claim_hash: h.clone(),
        file_hash: "fh".into(),
        passed: true,
        exit_code: 0,
        duration_ms: 1,
        ran_at: Utc::now(),
        stdout_tail: "ok\nline2\nline3\nline4\n".into(),
        stderr_tail: String::new(),
        lean_axioms: None,
        lean_signature: None,
        lean_import_hashes: BTreeMap::new(),
        spec_hash: None,
    };
    let mut base_ev = EvidenceFile::default();
    base_ev.checks.insert("a_chk".into(), mk_chk("a_chk"));
    base_ev.checks.insert("m_chk".into(), mk_chk("m_chk"));
    base_ev.checks.insert("z_chk".into(), mk_chk("z_chk"));
    ws0.save_evidence("t1", "c1", &base_ev).unwrap();
    git_init_commit(root).await;

    // Branch records a referee PASS (at bottom of JSON)
    run_git_raw(root, &["checkout", "-b", "swarm/test/c1"])
        .await
        .unwrap();
    let mut br_ev = base_ev.clone();
    br_ev.record_referee_pass(RefereeRecord {
        verdict: RefereeVerdict::Pass,
        claim_hash: h.clone(),
        reviewer: "driver:branch-ref".into(),
        driver: Some("branch-ref".into()),
        model: None,
        model_family: None,
        effort: None,
        notes: "Clean.".into(),
        recorded_at: Utc::now(),
        check_file_hashes: BTreeMap::new(),
        unanchored_quote: false,
        proof_audit: None,
        check_audit: None,
        excerpt_coverage: None,
    });
    ws0.save_evidence("t1", "c1", &br_ev).unwrap();
    run_git_raw(root, &["add", ".evidence"]).await.unwrap();
    run_git_raw(root, &["commit", "-m", "branch pass"])
        .await
        .unwrap();

    // Main updates a_chk (at top of JSON, disjoint from referee field -> Git text-merges cleanly!)
    // AND records a human signoff
    run_git_raw(root, &["checkout", "main"]).await.unwrap();
    let mut main_ev = base_ev.clone();
    main_ev.checks.get_mut("a_chk").unwrap().duration_ms = 99;
    ws0.save_evidence("t1", "c1", &main_ev).unwrap();
    run_git_raw(root, &["add", ".evidence"]).await.unwrap();
    run_git_raw(root, &["commit", "-m", "main check update"])
        .await
        .unwrap();

    let res = land_branch_into_workspace(root, "swarm/test/c1", None)
        .await
        .unwrap();
    match res {
        LandResult::Landed(msg) => {
            assert!(
                msg.contains(".evidence/t1/c1.json"),
                "expected semantic merge on both_changed evidence file, got: {msg}"
            );
        }
        LandResult::Conflict(r) => panic!("expected clean semantic merge, got conflict: {r}"),
    }
    let merged = Workspace::load(root).unwrap().load_evidence("t1", "c1");
    assert_eq!(merged.checks["a_chk"].duration_ms, 99);
    assert_eq!(
        merged.referee.as_ref().unwrap().verdict,
        RefereeVerdict::Pass
    );
}

#[tokio::test]
async fn swarm_second_opinion_cooldown_attributes_to_second_opinion_not_primary() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    crate::workspace::init_workspace(root, "demo", "t1", VerificationMode::Informal).unwrap();
    std::fs::write(
        root.join("threads/t1/cards/c1.md"),
        "+++\ntitle = \"Target\"\n+++\n\n## Statement\n\nFor all $n \\ge 1$, $n^2 \\ge n$.\n\n## Proof\n\nSince $n \\ge 1$, multiplying both sides by $n > 0$ gives $n^2 \\ge n$.\n",
    )
    .unwrap();
    let ws0 = Workspace::load(root).unwrap();
    let h0 = evaluate_workspace(&ws0)
        .card("t1", "c1")
        .unwrap()
        .merkle_hash
        .clone();
    let mut ev = EvidenceFile::default();
    ev.record_referee_pass(RefereeRecord {
        verdict: RefereeVerdict::Gap,
        claim_hash: h0,
        reviewer: "driver:mock-ref".into(),
        driver: Some("mock-ref".into()),
        model: None,
        model_family: Some("anthropic".into()),
        effort: None,
        notes: "Gaps: prior gap.".into(),
        recorded_at: Utc::now() - chrono::Duration::seconds(30),
        check_file_hashes: BTreeMap::new(),
        unanchored_quote: false,
        proof_audit: None,
        check_audit: None,
        excerpt_coverage: None,
    });
    ws0.save_evidence("t1", "c1", &ev).unwrap();

    let dev_sh = root.join("dev.sh");
    let ref_sh = root.join("ref.sh");
    let so_429 = root.join("so429.sh");
    let write_exe = |p: &Path, body: &str| {
        std::fs::write(p, body).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(p).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(p, perms).unwrap();
        }
    };
    write_exe(
        &dev_sh,
        "#!/bin/sh\ncat >/dev/null\nprintf '\\nFixed proof line.\\n' >> threads/t1/cards/c1.md\n",
    );
    write_exe(
        &ref_sh,
        "#!/bin/sh\ncat >/dev/null\nprintf 'VERDICT: PASS\\nPROOF_AUDIT: PASS\\nCHECK_AUDIT: N/A\\nEXCERPT_COVERAGE: N/A\\nCRITICAL_ERRORS: none\\nGAPS: none\\nSUMMARY: Clean.\\n'\n",
    );
    write_exe(
        &so_429,
        "#!/bin/sh\ncat >/dev/null\necho 'HTTP 429 rate limit exceeded: quota exhausted' >&2\nexit 1\n",
    );
    std::fs::write(
        root.join("drivers.toml"),
        format!(
            "[drivers.mock-dev]\nkind = \"cli\"\ncmd = [\"{}\"]\n\n[drivers.mock-ref]\nkind = \"cli\"\ncmd = [\"{}\"]\n\n[drivers.mock-so]\nkind = \"cli\"\ncmd = [\"{}\"]\n",
            dev_sh.display(),
            ref_sh.display(),
            so_429.display(),
        ),
    )
    .unwrap();
    git_init_commit(root).await;

    let mgr = Arc::new(SwarmManager::new());
    let lock = Arc::new(AsyncMutex::new(()));
    let cfg = SwarmConfig {
        targets: vec![SwarmTarget {
            thread: "t1".into(),
            card: "c1".into(),
        }],
        dev_driver: "mock-dev".into(),
        referee_driver: "mock-ref".into(),
        dev_model: None,
        referee_model: None,
        dev_effort: EffortLevel::High,
        referee_effort: EffortLevel::High,
        second_opinion_driver: Some("mock-so".into()),
        second_opinion_model: None,
        second_opinion_effort: None,
        max_steps_per_card: 1,
        step_timeout_secs: 30,
        concurrency: 1,
        auto_land: true,
    };
    let ev_lock = Arc::new(tokio::sync::Mutex::new(()));
    mgr.start_wave(
        root.to_path_buf(),
        Arc::clone(&lock),
        Arc::clone(&ev_lock),
        cfg.clone(),
        false,
    )
    .await
    .unwrap();
    for _ in 0..100 {
        if let Some(s) = mgr.snapshot()
            && !s.active
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    assert!(
        mgr.matching_cooldown("mock-so", None).is_some(),
        "cooldown must be attributed to failing second-opinion driver `mock-so`"
    );
    assert!(
        mgr.matching_cooldown("mock-ref", None).is_none(),
        "primary referee `mock-ref` must NOT be cooled down when second opinion fails"
    );
    // Next launch with cooled-down `mock-so` must fail at preflight.
    let err = mgr
        .start_wave(root.to_path_buf(), lock, ev_lock, cfg, false)
        .await
        .unwrap_err();
    assert!(err.to_string().contains("Second-opinion driver `mock-so`"));
}

#[tokio::test]
async fn swarm_review_required_fidelity_check_stamps_accepted_revision_on_land() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    crate::workspace::init_workspace(
        root,
        "swarm-fid",
        "t1",
        crate::model::VerificationMode::Informal,
    )
    .unwrap();
    let card_path = root.join("threads/t1/cards/c1.md");
    fs::write(
        &card_path,
        "+++\ntitle = \"Claim 1\"\n+++\n\n## Statement\n\nFor all integers $n \\ge 1$, $n^2 \\ge n$.\n\n## Proof\n\nInitial draft.\n",
    )
    .unwrap();
    run_git_raw(root, &["init", "-b", "main"]).await.unwrap();
    run_git_raw(root, &["config", "user.email", "t@example.com"])
        .await
        .unwrap();
    run_git_raw(root, &["config", "user.name", "T"])
        .await
        .unwrap();
    run_git_raw(root, &["add", "-A"]).await.unwrap();
    run_git_raw(root, &["commit", "-m", "base"]).await.unwrap();
    let base_sha = run_git_raw(root, &["rev-parse", "HEAD"])
        .await
        .unwrap()
        .stdout
        .trim()
        .to_string();

    // Create a held swarm branch that weakens the statement, then switch back to main
    run_git_raw(root, &["checkout", "-b", "swarm/t1-c1"])
        .await
        .unwrap();
    fs::write(
        &card_path,
        "+++\ntitle = \"Claim 1\"\n+++\n\n## Statement\n\nFor all integers $n \\ge 2$, $n^2 \\ge n$.\n\n## Proof\n\nComplete proof.\n",
    )
    .unwrap();
    run_git_raw(root, &["add", "-A"]).await.unwrap();
    run_git_raw(root, &["commit", "-m", "worker weakened statement"])
        .await
        .unwrap();
    run_git_raw(root, &["checkout", "main"]).await.unwrap();

    // Register a stub fidelity driver in repo drivers.toml (gitignored) and keep shim in a separate tempdir
    let shim_dir = tempfile::tempdir().unwrap();
    let shim = shim_dir.path().join("fid-shim.sh");
    fs::write(
        &shim,
        "#!/bin/sh\ncat >/dev/null\nprintf '```autocrank-fidelity\\nVERDICT: WEAKENED\\nCHANGES: [BEFORE:1] \"n \\\\ge 1\" vs [AFTER:1] \"n \\\\ge 2\" — dropped n=1\\nABSTAIN_REASON: none\\nSUMMARY: Weakened domain to n >= 2.\\n```\\n'\n",
    )
    .unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&shim).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&shim, perms).unwrap();
    }
    fs::write(
        root.join("drivers.toml"),
        format!(
            "[drivers.mock-fid]\nkind = \"cli\"\ncmd = [\"{}\"]\nstdin_prompt = true\n",
            shim.display()
        ),
    )
    .unwrap();

    let mgr = Arc::new(SwarmManager::new());
    let (log_tx, _rx) = broadcast::channel::<String>(32);
    let (cancel_tx, _crx) = watch::channel(false);
    {
        let mut guard = mgr.current.lock().unwrap();
        *guard = Some(SwarmRunInternal {
            id: "run-fid".into(),
            started_at: Utc::now(),
            finished_at: Some(Utc::now()),
            active: false,
            cancelled: false,
            auto_land: true,
            concurrency: 1,
            referee_driver: "mock-fid".into(),
            referee_model: None,
            referee_effort: EffortLevel::Low,
            cancel_tx,
            cards: vec![SwarmCardRuntime {
                thread: "t1".into(),
                card: "c1".into(),
                title: "Claim 1".into(),
                phase: SwarmCardPhase::ReviewRequired,
                step: 1,
                max_steps: 2,
                branch: Some("swarm/t1-c1".into()),
                worktree: None,
                base_sha: Some(base_sha),
                op_in_progress: false,
                fidelity_running: false,
                fidelity_result: None,
                summary: "Review required: statement changed".into(),
                review_reasons: vec!["statement changed".into()],
                review_diff: None,
                open_upstream_deps: Vec::new(),
                logs: Vec::new(),
                log_tx: Some(log_tx),
            }],
        });
    }

    // 1. Run check_card_fidelity with worktree=None (committed branch objects only) ->
    //    succeeds and does NOT mutate main's .evidence/ yet.
    let snap = mgr
        .check_card_fidelity(root, "run-fid", "t1", "c1", FidelityOverride::default())
        .await
        .unwrap();
    assert_eq!(snap.cards[0].fidelity_verdict.as_deref(), Some("weakened"));
    assert!(!root.join(".evidence/t1/c1.json").exists());

    // 2. Landing the branch stamps `fidelity = "weakened"` onto AcceptedRevision in .evidence/.
    let sync_lock = AsyncMutex::new(());
    let ev_lock = AsyncMutex::new(());
    let landed = mgr
        .land_card(root, &sync_lock, &ev_lock, "run-fid", "t1", "c1")
        .await
        .unwrap();
    assert_eq!(landed.cards[0].phase, SwarmCardPhase::Landed);
    let ws_after = Workspace::load(root).unwrap();
    let ev_after = ws_after.load_evidence("t1", "c1");
    let acc = ev_after
        .statement_history
        .iter()
        .find(|h| h.action == StatementAction::AcceptedRevision)
        .expect("expected AcceptedRevision in statement_history after landing");
    assert_eq!(acc.fidelity.as_deref(), Some("weakened"));
}

#[tokio::test]
async fn preflight_blocks_missing_identity_and_land_guards_dirty_worktree_and_tampering() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "guard-test", "t1", VerificationMode::Hybrid).unwrap();
    create_card(root, "t1", "c1", "Claim 1", CardKind::Claim).unwrap();
    git_init_commit(root).await;

    // 1. Clean repo with HEAD but empty git identity MUST emit `git_missing_identity` blocker.
    run_git_raw(root, &["config", "user.name", ""])
        .await
        .unwrap();
    run_git_raw(root, &["config", "user.email", ""])
        .await
        .unwrap();
    let ws = Workspace::load(root).unwrap();
    let pf_no_id = inspect_git_preflight(&ws, &[("t1".into(), "c1".into())]).await;
    assert!(
        !pf_no_id.identity_configured,
        "empty local git config must report identity_configured=false"
    );
    assert!(
        pf_no_id
            .blockers
            .iter()
            .any(|b| b.code == "git_missing_identity"),
        "expected git_missing_identity blocker on clean repo, got: {:?}",
        pf_no_id.blockers
    );
    // Restore identity for remaining assertions.
    run_git_raw(root, &["config", "user.name", "Test User"])
        .await
        .unwrap();
    run_git_raw(root, &["config", "user.email", "test@example.com"])
        .await
        .unwrap();

    // 2. Linked worktree with `ahead == 0` and uncommitted edits MUST refuse cleanup & preserve files!
    let wt_dir = root.join(".autocrank-worktrees/swarm-dirty-zero");
    fs::create_dir_all(wt_dir.parent().unwrap()).unwrap();
    let add_wt = run_git_raw(
        root,
        &[
            "worktree",
            "add",
            "-b",
            "swarm/t1-c1-zero",
            wt_dir.to_str().unwrap(),
            "HEAD",
        ],
    )
    .await
    .unwrap();
    assert!(add_wt.success(), "worktree add failed: {}", add_wt.stderr);
    fs::write(
        wt_dir.join("threads/t1/cards/c1.md"),
        "+++\ntitle = \"Claim 1\"\n+++\n\n## Statement\n\nS.\n\n## Proof\n\nUncommitted work!\n",
    )
    .unwrap();
    let res_zero = land_branch_into_workspace(root, "swarm/t1-c1-zero", Some(&wt_dir))
        .await
        .unwrap();
    assert!(
        matches!(res_zero, LandResult::Conflict(ref msg) if msg.contains("uncommitted changes")),
        "expected Conflict preserving dirty ahead==0 worktree, got: {res_zero:?}"
    );
    assert!(wt_dir.is_dir(), "dirty worktree must not be deleted");
    assert!(
        fs::read_to_string(wt_dir.join("threads/t1/cards/c1.md"))
            .unwrap()
            .contains("Uncommitted work!")
    );

    // 3. `ahead > 0` with uncommitted tracked edit ALSO refuses landing; once committed (even
    //    with an out-of-scope root `rewrite.py` scratch file), landing succeeds!
    run_git_raw(&wt_dir, &["add", "threads/t1/cards/c1.md"])
        .await
        .unwrap();
    run_git_raw(&wt_dir, &["commit", "-m", "commit c1"])
        .await
        .unwrap();
    fs::write(
        wt_dir.join("threads/t1/cards/c1.md"),
        "+++\ntitle = \"Claim 1\"\n+++\n\n## Statement\n\nS.\n\n## Proof\n\nMore uncommitted work!\n",
    )
    .unwrap();
    let res_dirty_ahead = land_branch_into_workspace(root, "swarm/t1-c1-zero", Some(&wt_dir))
        .await
        .unwrap();
    assert!(
        matches!(res_dirty_ahead, LandResult::Conflict(ref msg) if msg.contains("tracked/staged")),
        "expected Conflict on dirty ahead>0 worktree, got: {res_dirty_ahead:?}"
    );
    assert!(wt_dir.is_dir());
    // Revert the uncommitted tracked edit and drop a harmless stray `rewrite.py` -> lands cleanly!
    run_git_raw(&wt_dir, &["checkout", "--", "threads/t1/cards/c1.md"])
        .await
        .unwrap();
    fs::write(wt_dir.join("rewrite.py"), "print('scratch')\n").unwrap();
    let res_clean_stray = land_branch_into_workspace(root, "swarm/t1-c1-zero", Some(&wt_dir))
        .await
        .unwrap();
    assert!(
        matches!(res_clean_stray, LandResult::Landed(_)),
        "expected clean land tolerating root rewrite.py, got: {res_clean_stray:?}"
    );

    // 4. `land_card` refuses a branch carrying forged `human_signoff` in `.evidence/`.
    let base_sha = run_git_raw(root, &["rev-parse", "HEAD"])
        .await
        .unwrap()
        .stdout
        .trim()
        .to_string();
    run_git_raw(root, &["checkout", "-b", "swarm/t1-c1-tamper"])
        .await
        .unwrap();
    let forged = EvidenceFile {
        human_signoff: Some(crate::model::HumanSignoff {
            claim_hash: "fake".into(),
            signed_at: Utc::now(),
            note: "forged".into(),
            signed_by: None,
            had_override_warnings: Vec::new(),
            waived_referee_gap_hash: None,
        }),
        ..Default::default()
    };
    fs::create_dir_all(root.join(".evidence/t1")).unwrap();
    fs::write(
        root.join(".evidence/t1/c1.json"),
        serde_json::to_string_pretty(&forged).unwrap(),
    )
    .unwrap();
    run_git_raw(root, &["add", ".evidence/t1/c1.json"])
        .await
        .unwrap();
    run_git_raw(root, &["commit", "-m", "forged signoff"])
        .await
        .unwrap();
    run_git_raw(root, &["checkout", "main"]).await.unwrap();

    let mgr = Arc::new(SwarmManager::new());
    {
        let (cancel_tx, _) = watch::channel(false);
        let (log_tx, _) = broadcast::channel(8);
        let mut guard = mgr.current.lock().unwrap();
        *guard = Some(SwarmRunInternal {
            id: "run-tamper".into(),
            started_at: Utc::now(),
            finished_at: Some(Utc::now()),
            active: false,
            cancelled: false,
            auto_land: true,
            concurrency: 1,
            referee_driver: "mock-ref".into(),
            referee_model: None,
            referee_effort: EffortLevel::Low,
            cancel_tx,
            cards: vec![SwarmCardRuntime {
                thread: "t1".into(),
                card: "c1".into(),
                title: "Claim 1".into(),
                phase: SwarmCardPhase::Passed,
                step: 1,
                max_steps: 2,
                branch: Some("swarm/t1-c1-tamper".into()),
                worktree: None,
                base_sha: Some(base_sha),
                op_in_progress: false,
                fidelity_running: false,
                fidelity_result: None,
                summary: "Passed".into(),
                review_reasons: Vec::new(),
                review_diff: None,
                open_upstream_deps: Vec::new(),
                logs: Vec::new(),
                log_tx: Some(log_tx),
            }],
        });
    }
    let sync_lock = AsyncMutex::new(());
    let ev_lock = AsyncMutex::new(());
    let err = mgr
        .land_card(root, &sync_lock, &ev_lock, "run-tamper", "t1", "c1")
        .await
        .unwrap_err();
    assert!(
        format!("{err:#}").contains("human_signoff"),
        "expected land_card to reject forged human_signoff, got: {err:#}"
    );
}

#[tokio::test]
async fn swarm_four_cards_concurrency_two_auto_lands_without_merge_head_race() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "swarm-race", "t1", VerificationMode::Hybrid).unwrap();

    let ok_sh = root.join("threads/t1/checks/ok.sh");
    fs::create_dir_all(ok_sh.parent().unwrap()).unwrap();
    fs::write(&ok_sh, "#!/bin/sh\necho ok\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&ok_sh, fs::Permissions::from_mode(0o755)).unwrap();
    }
    let slugs = ["leaf-a", "leaf-b", "leaf-c", "leaf-d"];
    for slug in slugs {
        create_card(root, "t1", slug, &format!("Leaf {slug}"), CardKind::Claim).unwrap();
        let p = root.join(format!("threads/t1/cards/{slug}.md"));
        fs::write(
            &p,
            format!(
                r#"+++
title = "Card {slug}"
kind = "claim"
lifecycle = "active"
[[checks]]
id = "ok"
kind = "falsification"
path = "checks/ok.sh"
runner = "sh"
+++

## Statement

For every natural number $n \ge 1$, $n + 0 = n$ ({slug}).

## Proof

By the additive identity axiom for $\mathbb{{N}}$, $n + 0 = n$ holds directly for all $n \ge 1$.
"#
            ),
        )
        .unwrap();
    }

    let dev_script = r#"#!/bin/sh
set -eu
cat >/dev/null
BR="$(git rev-parse --abbrev-ref HEAD)"
CARD="$(printf '%s' "$BR" | sed 's/.*t1-//')"
KEY="sym_$(printf '%s' "$CARD" | tr '-' '_')"
if ! grep -q "\[symbols\.$KEY\]" "threads/t1/conventions.toml" 2>/dev/null; then
  cat >> "threads/t1/conventions.toml" <<EOF

[symbols.$KEY]
symbol = "$KEY"
definition = "Added by swarm worker for $CARD"
EOF
fi
printf "\nVerified detail for %s.\n" "$CARD" >> "threads/t1/cards/$CARD.md"
"#;
    let ref_script = r#"#!/bin/sh
cat >/dev/null
cat <<'EOF'
```autocrank-verdict
VERDICT: PASS
CRITICAL_ERRORS:
- none
GAPS:
- none
UNUSED_HYPOTHESES:
- none
SUMMARY: Proof is complete.
```
EOF
"#;
    write_mock_drivers(root, dev_script, ref_script);
    fs::write(
        root.join(".gitignore"),
        "drivers.toml\nmock_dev.sh\nmock_ref.sh\n.autocrank-worktrees/\n",
    )
    .unwrap();
    git_init_commit(root).await;

    let mgr = Arc::new(SwarmManager::new());
    let sync_lock = Arc::new(AsyncMutex::new(()));
    let ev_lock = Arc::new(AsyncMutex::new(()));
    let _snap = mgr
        .start_wave(
            root.to_path_buf(),
            Arc::clone(&sync_lock),
            Arc::clone(&ev_lock),
            SwarmConfig {
                targets: slugs
                    .iter()
                    .map(|s| SwarmTarget {
                        thread: "t1".into(),
                        card: (*s).into(),
                    })
                    .collect(),
                dev_driver: "mock-dev".into(),
                referee_driver: "mock-ref".into(),
                dev_model: None,
                referee_model: None,
                dev_effort: EffortLevel::Low,
                referee_effort: EffortLevel::Low,
                second_opinion_driver: None,
                second_opinion_model: None,
                second_opinion_effort: None,
                max_steps_per_card: 2,
                step_timeout_secs: 30,
                concurrency: 2,
                auto_land: true,
            },
            false,
        )
        .await
        .unwrap();

    for _ in 0..300 {
        if let Some(s) = mgr.snapshot()
            && !s.active
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let final_snap = mgr.snapshot().unwrap();
    assert!(!final_snap.active);
    for c in &final_snap.cards {
        assert_eq!(
            c.phase,
            SwarmCardPhase::Landed,
            "card {} failed to auto-land cleanly: {} (reasons={:?})",
            c.key,
            c.summary,
            c.review_reasons
        );
        assert!(c.branch.is_none());
    }
    let ws = Workspace::load(root).unwrap();
    for k in ["sym_leaf_a", "sym_leaf_b", "sym_leaf_c", "sym_leaf_d"] {
        assert!(
            ws.threads["t1"].conventions.symbols.contains_key(k),
            "expected merged convention `{k}` on main"
        );
    }
    assert!(!root.join(".git/MERGE_HEAD").exists());
}

#[tokio::test]
async fn land_branch_merges_manuscript_receipt_and_aborts_merge_head_on_conflict() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "swarm-ms", "t1", VerificationMode::Informal).unwrap();
    let notes_dir = root.join("threads/t1/notes");
    fs::create_dir_all(&notes_dir).unwrap();
    let ms_file = notes_dir.join("paper.tex");
    fs::write(&ms_file, "\\section{Intro}\nHello.\n").unwrap();
    let ms_hash = crate::merkle::sha256_file(&ms_file).unwrap();

    let make_rec = |reviewer: &str, secs: i64| crate::manuscript::ManuscriptVerifyReceipt {
        rel_path: "notes/paper.tex".into(),
        file_hash: ms_hash.clone(),
        verdict: crate::manuscript::ManuscriptVerdict::Pass,
        reviewer: reviewer.into(),
        must_fix: Vec::new(),
        ignorable: Vec::new(),
        summary: format!("Checked by {reviewer}"),
        verified_at: chrono::DateTime::from_timestamp(secs, 0).unwrap(),
        extra: BTreeMap::new(),
    };
    let ev_path = crate::manuscript::manuscript_receipt_path(root, "t1", "notes/paper.tex");
    fs::create_dir_all(ev_path.parent().unwrap()).unwrap();
    fs::write(
        &ev_path,
        serde_json::to_string_pretty(&make_rec("base-rev", 1_700_000_000)).unwrap() + "\n",
    )
    .unwrap();
    git_init_commit(root).await;

    // Branch updates manuscript receipt with a newer timestamp.
    assert!(
        run_git_raw(root, &["checkout", "-b", "swarm/ms-branch"])
            .await
            .unwrap()
            .success()
    );
    fs::write(
        &ev_path,
        serde_json::to_string_pretty(&make_rec("theirs-newer", 1_700_000_200)).unwrap() + "\n",
    )
    .unwrap();
    assert!(run_git_raw(root, &["add", "-A"]).await.unwrap().success());
    assert!(
        run_git_raw(root, &["commit", "-m", "theirs manuscript"])
            .await
            .unwrap()
            .success()
    );

    // Main concurrently updates manuscript receipt with an older timestamp.
    assert!(
        run_git_raw(root, &["checkout", "main"])
            .await
            .unwrap()
            .success()
    );
    fs::write(
        &ev_path,
        serde_json::to_string_pretty(&make_rec("ours-older", 1_700_000_100)).unwrap() + "\n",
    )
    .unwrap();
    assert!(run_git_raw(root, &["add", "-A"]).await.unwrap().success());
    assert!(
        run_git_raw(root, &["commit", "-m", "ours manuscript"])
            .await
            .unwrap()
            .success()
    );

    let res = land_branch_into_workspace(root, "swarm/ms-branch", None)
        .await
        .unwrap();
    match res {
        LandResult::Landed(msg) => assert!(
            msg.contains(".evidence/_manuscripts/t1/notes-paper-tex-"),
            "expected manuscript receipt auto-merge note, got: {msg}"
        ),
        LandResult::Conflict(r) => panic!("expected clean manuscript merge, got conflict: {r}"),
    }
    let merged: crate::manuscript::ManuscriptVerifyReceipt =
        serde_json::from_str(&fs::read_to_string(&ev_path).unwrap()).unwrap();
    assert_eq!(merged.reviewer, "theirs-newer");
    assert!(!root.join(".git/MERGE_HEAD").exists());

    // Now verify an unresolvable conflict cleanly aborts `MERGE_HEAD`.
    assert!(
        run_git_raw(root, &["checkout", "-b", "swarm/conflict-branch"])
            .await
            .unwrap()
            .success()
    );
    fs::write(&ms_file, "\\section{Intro}\nBranch line.\n").unwrap();
    assert!(run_git_raw(root, &["add", "-A"]).await.unwrap().success());
    assert!(
        run_git_raw(root, &["commit", "-m", "branch edit"])
            .await
            .unwrap()
            .success()
    );
    assert!(
        run_git_raw(root, &["checkout", "main"])
            .await
            .unwrap()
            .success()
    );
    fs::write(&ms_file, "\\section{Intro}\nMain conflicting line.\n").unwrap();
    assert!(run_git_raw(root, &["add", "-A"]).await.unwrap().success());
    assert!(
        run_git_raw(root, &["commit", "-m", "main edit"])
            .await
            .unwrap()
            .success()
    );
    let conflict = land_branch_into_workspace(root, "swarm/conflict-branch", None)
        .await
        .unwrap();
    assert!(matches!(conflict, LandResult::Conflict(_)));
    assert!(
        !root.join(".git/MERGE_HEAD").exists(),
        "MERGE_HEAD must be aborted after conflict"
    );
}

#[tokio::test]
async fn discard_card_after_partial_failure_cleans_worktree_and_rejects_landed() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "swarm-discard", "t1", VerificationMode::Hybrid).unwrap();
    create_card(root, "t1", "c1", "Claim 1", CardKind::Claim).unwrap();

    let ok_sh = root.join("threads/t1/checks/ok.sh");
    fs::create_dir_all(ok_sh.parent().unwrap()).unwrap();
    fs::write(&ok_sh, "#!/bin/sh\necho ok\nexit 0\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&ok_sh, fs::Permissions::from_mode(0o755)).unwrap();
    }
    fs::write(
        root.join("threads/t1/cards/c1.md"),
        r#"+++
title = "Claim 1"
kind = "claim"
lifecycle = "active"
[[checks]]
id = "ok"
kind = "falsification"
path = "checks/ok.sh"
runner = "sh"
+++

## Statement

For every natural number $n \ge 1$, $n + 0 = n$.

## Proof

By the additive identity axiom for $\mathbb{N}$, $n + 0 = n$ holds directly for all $n \ge 1$.
"#,
    )
    .unwrap();

    // Step 1 (falsify) commits a small proof edit; step 2 (referee) fails with exit 1.
    let dev_script = r#"#!/bin/sh
set -eu
cat >/dev/null
printf "\nStep 1 edit.\n" >> "threads/t1/cards/c1.md"
"#;
    let ref_script = r#"#!/bin/sh
cat >/dev/null
echo "simulated referee crash" >&2
exit 1
"#;
    write_mock_drivers(root, dev_script, ref_script);
    fs::write(
        root.join(".gitignore"),
        "drivers.toml\nmock_dev.sh\nmock_ref.sh\n.autocrank-worktrees/\n",
    )
    .unwrap();
    git_init_commit(root).await;

    let mgr = Arc::new(SwarmManager::new());
    let sync_lock = Arc::new(AsyncMutex::new(()));
    let ev_lock = Arc::new(AsyncMutex::new(()));
    let snap0 = mgr
        .start_wave(
            root.to_path_buf(),
            Arc::clone(&sync_lock),
            Arc::clone(&ev_lock),
            SwarmConfig {
                targets: vec![SwarmTarget {
                    thread: "t1".into(),
                    card: "c1".into(),
                }],
                dev_driver: "mock-dev".into(),
                referee_driver: "mock-ref".into(),
                dev_model: None,
                referee_model: None,
                dev_effort: EffortLevel::Low,
                referee_effort: EffortLevel::Low,
                second_opinion_driver: None,
                second_opinion_model: None,
                second_opinion_effort: None,
                max_steps_per_card: 2,
                step_timeout_secs: 30,
                concurrency: 1,
                auto_land: false,
            },
            false,
        )
        .await
        .unwrap();
    let run_id = snap0.id;

    for _ in 0..200 {
        if let Some(s) = mgr.snapshot()
            && !s.active
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let failed_snap = mgr.snapshot().unwrap();
    let card = &failed_snap.cards[0];
    assert_eq!(card.phase, SwarmCardPhase::Failed);
    let br = card
        .branch
        .clone()
        .expect("failed branch should be preserved");
    let wt_path = PathBuf::from(
        card.worktree
            .clone()
            .expect("worktree_cb should record worktree before failure"),
    );
    assert!(wt_path.exists());

    // Even if `worktree` were cleared to `None`, `discard_card` must still locate and remove
    // the linked worktree and branch without silently leaking either.
    mgr.update_card(&run_id, "t1", "c1", |c| {
        c.worktree = None;
    });
    let discarded = mgr
        .discard_card(root, &sync_lock, &run_id, "t1", "c1")
        .await
        .unwrap();
    assert!(discarded.cards[0].branch.is_none());
    assert!(
        !wt_path.exists(),
        "linked worktree directory must be removed"
    );
    let ref_check = run_git_raw(
        root,
        &[
            "show-ref",
            "--verify",
            "--quiet",
            &format!("refs/heads/{br}"),
        ],
    )
    .await
    .unwrap();
    assert!(!ref_check.success(), "branch `{br}` must be deleted");

    // Verify terminal cards close `subscribe_card_logs`, `op_in_progress` blocks `dismiss()`,
    // and `discard_card` refuses already-`Landed` cards.
    let (_, rx_opt, is_done) = mgr.subscribe_card_logs(&run_id, "t1", "c1").unwrap();
    assert!(is_done);
    assert!(rx_opt.is_none());

    mgr.update_card(&run_id, "t1", "c1", |c| {
        c.phase = SwarmCardPhase::Landed;
        c.summary = "Merged cleanly".into();
    });
    let err_landed = mgr
        .discard_card(root, &sync_lock, &run_id, "t1", "c1")
        .await
        .unwrap_err();
    assert!(err_landed.to_string().contains("already landed"));
    assert_eq!(mgr.snapshot().unwrap().cards[0].summary, "Merged cleanly");

    mgr.update_card(&run_id, "t1", "c1", |c| {
        c.op_in_progress = true;
    });
    assert!(mgr.dismiss().is_err());
    mgr.update_card(&run_id, "t1", "c1", |c| {
        c.op_in_progress = false;
    });
    mgr.dismiss().unwrap();
}

#[tokio::test]
async fn swarm_non_driver_parse_error_with_401_429_does_not_halt_sibling_or_set_cooldown() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "swarm-isolate", "t1", VerificationMode::Informal).unwrap();
    for slug in ["leaf-a", "leaf-b"] {
        create_card(root, "t1", slug, &format!("Claim {slug}"), CardKind::Claim).unwrap();
        fs::write(
            root.join(format!("threads/t1/cards/{slug}.md")),
            format!(
                "+++\ntitle = \"Claim {slug}\"\nkind = \"claim\"\nlifecycle = \"active\"\n+++\n\n## Statement\n\nFor every natural number $n \\ge 1$, $n + 0 = n$ ({slug}).\n\n## Proof\n\nBy the additive identity axiom for $\\mathbb{{N}}$, $n + 0 = n$ holds directly.\n"
            ),
        )
        .unwrap();
    }
    let dev_script = "#!/bin/sh\ncat >/dev/null\n";
    // For leaf-a: exit 0 with unparseable verdict text containing `HTTP 429` and `Error 401`
    // so `execute_prepared_referee_pass` returns `RefereeParseError` (not `DriverStepError`).
    // For leaf-b: sleep briefly so leaf-a fails first, then return a clean PASS verdict.
    let ref_script = r#"#!/bin/sh
PROMPT="$(cat)"
if printf '%s' "$PROMPT" | grep -q 'leaf-a'; then
  echo "Discussion of leaf-a Error 429 and Error 401 UNAUTHENTICATED without a verdict block."
  exit 0
fi
sleep 0.4
cat <<'EOF'
```autocrank-verdict
VERDICT: PASS
CRITICAL_ERRORS:
- none
GAPS:
- none
UNUSED_HYPOTHESES:
- none
SUMMARY: Verified cleanly.
```
EOF
"#;
    write_mock_drivers(root, dev_script, ref_script);
    fs::write(
        root.join(".gitignore"),
        "drivers.toml\nmock_dev.sh\nmock_ref.sh\n.autocrank-worktrees/\n",
    )
    .unwrap();
    git_init_commit(root).await;

    let mgr = Arc::new(SwarmManager::new());
    let sync_lock = Arc::new(AsyncMutex::new(()));
    let ev_lock = Arc::new(AsyncMutex::new(()));
    let _snap = mgr
        .start_wave(
            root.to_path_buf(),
            Arc::clone(&sync_lock),
            Arc::clone(&ev_lock),
            SwarmConfig {
                targets: vec![
                    SwarmTarget {
                        thread: "t1".into(),
                        card: "leaf-a".into(),
                    },
                    SwarmTarget {
                        thread: "t1".into(),
                        card: "leaf-b".into(),
                    },
                ],
                dev_driver: "mock-dev".into(),
                referee_driver: "mock-ref".into(),
                dev_model: None,
                referee_model: None,
                dev_effort: EffortLevel::Low,
                referee_effort: EffortLevel::Low,
                second_opinion_driver: None,
                second_opinion_model: None,
                second_opinion_effort: None,
                max_steps_per_card: 1,
                step_timeout_secs: 30,
                concurrency: 2,
                auto_land: true,
            },
            false,
        )
        .await
        .unwrap();

    for _ in 0..200 {
        if let Some(s) = mgr.snapshot()
            && !s.active
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    let final_snap = mgr.snapshot().unwrap();
    assert!(!final_snap.active);
    assert!(
        !final_snap.cancelled,
        "non-driver RefereeParseError must NOT halt the Swarm wave"
    );
    let ca = final_snap
        .cards
        .iter()
        .find(|c| c.card == "leaf-a")
        .unwrap();
    let cb = final_snap
        .cards
        .iter()
        .find(|c| c.card == "leaf-b")
        .unwrap();
    assert_eq!(ca.phase, SwarmCardPhase::Failed);
    assert_eq!(
        cb.phase,
        SwarmCardPhase::Landed,
        "sibling leaf-b must complete and land unaffected: {}",
        cb.summary
    );
    assert!(
        mgr.matching_cooldown("mock-ref", None).is_none(),
        "non-driver parse error must not record a provider cooldown"
    );
}

async fn wait_for_wave_idle(mgr: &SwarmManager, timeout: std::time::Duration) -> SwarmRunSnapshot {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        if let Some(s) = mgr.snapshot()
            && !s.active
        {
            return s;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "swarm wave did not become idle within {timeout:?}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn swarm_rejects_shared_proof_file_cancels_queued_and_persists_convention_fidelity() {
    let dir = tempdir().unwrap();
    let root = dir.path();
    init_workspace(root, "swarm-life", "t1", VerificationMode::Informal).unwrap();
    fs::create_dir_all(root.join("threads/t1/notes")).unwrap();
    fs::write(
        root.join("threads/t1/notes/shared.tex"),
        "\\begin{proof}\\label{a}A\\end{proof}\n\\begin{proof}\\label{b}B\\end{proof}\n",
    )
    .unwrap();
    for (slug, frag) in [
        ("pf-a", "notes/shared.tex#a"),
        ("pf-b", "notes/shared.tex#b"),
    ] {
        create_card(root, "t1", slug, &format!("Proof {slug}"), CardKind::Claim).unwrap();
        fs::write(
            root.join(format!("threads/t1/cards/{slug}.md")),
            format!(
                "+++\ntitle = \"Proof {slug}\"\nkind = \"claim\"\nlifecycle = \"active\"\nproof_file = \"{frag}\"\n+++\n\n## Statement\n\nFor every integer $n \\ge 1$, $n = n$ ({slug}).\n\n## Proof\n\nSee shared proof file.\n"
            ),
        )
        .unwrap();
    }
    for slug in ["q1", "q2"] {
        create_card(root, "t1", slug, &format!("Queue {slug}"), CardKind::Claim).unwrap();
        fs::write(
            root.join(format!("threads/t1/cards/{slug}.md")),
            format!(
                "+++\ntitle = \"Queue {slug}\"\nkind = \"claim\"\nlifecycle = \"active\"\n+++\n\n## Statement\n\nFor every integer $n \\ge 1$, $n + 0 = n$ ({slug}).\n\n## Proof\n\nBy additive identity of integers.\n"
            ),
        )
        .unwrap();
    }
    write_mock_drivers(
        root,
        "#!/bin/sh\ncat >/dev/null\nsleep 10\n",
        "#!/bin/sh\ncat >/dev/null\necho ok\n",
    );
    fs::write(
        root.join(".gitignore"),
        "drivers.toml\nmock_dev.sh\nmock_ref.sh\n.autocrank-worktrees/\n",
    )
    .unwrap();
    git_init_commit(root).await;

    let mgr = Arc::new(SwarmManager::new());
    let sync_lock = Arc::new(AsyncMutex::new(()));
    let ev_lock = Arc::new(AsyncMutex::new(()));

    // 1. Two targets sharing one physical `proof_file` (`#a` and `#b`) are rejected upfront.
    let pf_err = mgr
        .start_wave(
            root.to_path_buf(),
            Arc::clone(&sync_lock),
            Arc::clone(&ev_lock),
            SwarmConfig {
                targets: vec![
                    SwarmTarget {
                        thread: "t1".into(),
                        card: "pf-a".into(),
                    },
                    SwarmTarget {
                        thread: "t1".into(),
                        card: "pf-b".into(),
                    },
                ],
                dev_driver: "mock-dev".into(),
                referee_driver: "mock-ref".into(),
                dev_model: None,
                referee_model: None,
                dev_effort: EffortLevel::Low,
                referee_effort: EffortLevel::Low,
                second_opinion_driver: None,
                second_opinion_model: None,
                second_opinion_effort: None,
                max_steps_per_card: 1,
                step_timeout_secs: 30,
                concurrency: 2,
                auto_land: false,
            },
            false,
        )
        .await
        .unwrap_err();
    assert!(format!("{pf_err:#}").contains("share physical proof_file"));

    // 2. Launching 2 cards at concurrency=1 and immediately calling `cancel` cancels both the
    //    queued card and the active card cleanly, closing `subscribe_card_logs`.
    let snap = mgr
        .start_wave(
            root.to_path_buf(),
            Arc::clone(&sync_lock),
            Arc::clone(&ev_lock),
            SwarmConfig {
                targets: vec![
                    SwarmTarget {
                        thread: "t1".into(),
                        card: "q1".into(),
                    },
                    SwarmTarget {
                        thread: "t1".into(),
                        card: "q2".into(),
                    },
                ],
                dev_driver: "mock-dev".into(),
                referee_driver: "mock-ref".into(),
                dev_model: None,
                referee_model: None,
                dev_effort: EffortLevel::Low,
                referee_effort: EffortLevel::Low,
                second_opinion_driver: None,
                second_opinion_model: None,
                second_opinion_effort: None,
                max_steps_per_card: 1,
                step_timeout_secs: 30,
                concurrency: 1,
                auto_land: false,
            },
            false,
        )
        .await
        .unwrap();
    let run_id = snap.id.clone();
    let cancelled_snap = mgr.cancel(&run_id).unwrap();
    assert!(cancelled_snap.cancelled);
    let final_snap = wait_for_wave_idle(&mgr, std::time::Duration::from_secs(10)).await;
    for c in &final_snap.cards {
        assert_eq!(c.phase, SwarmCardPhase::Cancelled);
        let (_, rx_opt, is_done) = mgr.subscribe_card_logs(&run_id, "t1", &c.card).unwrap();
        assert!(is_done && rx_opt.is_none());
    }
    mgr.dismiss().unwrap();

    // 3. Convention-only ReviewRequired branch with cached fidelity check persists
    //    `StatementAction::FidelityCheck` in `.evidence/` upon `land_card`.
    let base_sha = run_git_raw(root, &["rev-parse", "HEAD"])
        .await
        .unwrap()
        .stdout
        .trim()
        .to_string();
    assert!(
        run_git_raw(root, &["checkout", "-b", "swarm/conv-only-fid"])
            .await
            .unwrap()
            .success()
    );
    fs::write(
        root.join("threads/t1/conventions.toml"),
        "[symbols.k_conv]\nsymbol = \"k\"\ndefinition = \"Positive integer\"\n",
    )
    .unwrap();
    assert!(run_git_raw(root, &["add", "-A"]).await.unwrap().success());
    assert!(
        run_git_raw(root, &["commit", "-m", "conv edit"])
            .await
            .unwrap()
            .success()
    );
    let branch_head = run_git_raw(root, &["rev-parse", "HEAD"])
        .await
        .unwrap()
        .stdout
        .trim()
        .to_string();
    assert!(
        run_git_raw(root, &["checkout", "main"])
            .await
            .unwrap()
            .success()
    );

    let ws_q1 = Workspace::load(root).unwrap();
    let doc_q1 = ws_q1.card("t1", "q1").unwrap();
    let sh_q1 = compute_card_statement_hash(doc_q1.frontmatter.kind, &doc_q1.statement_section);
    {
        let (cancel_tx, _) = watch::channel(false);
        let mut g = mgr.current.lock().unwrap();
        *g = Some(SwarmRunInternal {
            id: "run-conv-fid".into(),
            started_at: Utc::now(),
            finished_at: Some(Utc::now()),
            active: false,
            cancelled: false,
            auto_land: false,
            concurrency: 1,
            referee_driver: "mock-ref".into(),
            referee_model: None,
            referee_effort: EffortLevel::Low,
            cancel_tx,
            cards: vec![SwarmCardRuntime {
                thread: "t1".into(),
                card: "q1".into(),
                title: "Queue q1".into(),
                phase: SwarmCardPhase::ReviewRequired,
                step: 1,
                max_steps: 1,
                branch: Some("swarm/conv-only-fid".into()),
                worktree: None,
                base_sha: Some(base_sha),
                op_in_progress: false,
                fidelity_running: false,
                fidelity_result: Some(SwarmFidelityRecord {
                    branch_head_sha: branch_head,
                    from_statement_hash: sh_q1.clone(),
                    to_statement_hash: sh_q1,
                    verdict: "equivalent".into(),
                    summary: "Convention addition preserves meaning".into(),
                    driver: "mock-ref".into(),
                }),
                summary: "Review required: convention edited".into(),
                review_reasons: vec!["convention edited".into()],
                review_diff: None,
                open_upstream_deps: Vec::new(),
                logs: Vec::new(),
                log_tx: None,
            }],
        });
    }
    let landed = mgr
        .land_card(root, &sync_lock, &ev_lock, "run-conv-fid", "t1", "q1")
        .await
        .unwrap();
    assert_eq!(landed.cards[0].phase, SwarmCardPhase::Landed);
    let ev_after = Workspace::load(root)
        .unwrap()
        .load_evidence_strict("t1", "q1")
        .unwrap()
        .expect("evidence written");
    assert!(
        ev_after
            .statement_history
            .iter()
            .any(|e| e.action == StatementAction::FidelityCheck
                && e.fidelity.as_deref() == Some("equivalent")),
        "expected FidelityCheck history entry on convention-only land: {:?}",
        ev_after.statement_history
    );
}
