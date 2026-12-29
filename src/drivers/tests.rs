use super::*;
use crate::referee::parse_referee_output;
use crate::test_support::{git_ok, init_git_repo, write_exec_script};
use tempfile::tempdir;
use tokio::process::Command;

#[test]
fn parses_openai_compat_and_legacy_alias() {
    let toml_new = "[drivers.local]\nkind = \"openai_compat\"\nbase_url = \"http://127.0.0.1:11434/v1\"\nmodel = \"qwen2.5:32b\"\n";
    let df: DriversFile = toml::from_str(toml_new).unwrap();
    assert!(matches!(
        df.drivers["local"],
        DriverConfig::OpenAiCompat { .. }
    ));

    let toml_old = "[drivers.local]\nkind = \"open_ai_compat\"\nbase_url = \"http://127.0.0.1:11434/v1\"\nmodel = \"qwen2.5:32b\"\n";
    let df2: DriversFile = toml::from_str(toml_old).unwrap();
    assert!(matches!(
        df2.drivers["local"],
        DriverConfig::OpenAiCompat { .. }
    ));
}

#[test]
fn detects_runnable_vs_unconfigured_drivers() {
    let missing_cli = DriverConfig::Cli {
        cmd: vec!["autocrank-definitely-nonexistent-binary-xyz".into()],
        stdin_prompt: true,
        model_family: None,
    };
    assert!(!is_driver_runnable(&missing_cli));

    let present_cli = DriverConfig::Cli {
        cmd: vec!["sh".into()],
        stdin_prompt: true,
        model_family: None,
    };
    assert!(is_driver_runnable(&present_cli));

    let missing_key = DriverConfig::Anthropic {
        model: "claude-sonnet-4-20250514".into(),
        api_key_env: "AUTOCRANK_DEFINITELY_UNSET_KEY_XYZ".into(),
        max_tokens: 4096,
        model_family: None,
    };
    assert!(!is_driver_runnable(&missing_key));

    let dead_local = DriverConfig::OpenAiCompat {
        base_url: "http://127.0.0.1:1/v1".into(),
        model: "local".into(),
        api_key_env: None,
        max_tokens: Some(1024),
        model_family: None,
        billing_exempt: false,
        stream: None,
        read_timeout_secs: None,
        temperature: None,
        seed: None,
        reasoning_effort_mode: None,
        max_tokens_param: None,
        extra_body: None,
    };
    assert!(!is_driver_runnable(&dead_local));
}

#[test]
fn claude_referee_is_locked_down_and_uncached_while_dev_keeps_tools_and_cache() {
    let cmd = vec!["claude".into(), "-p".into()];

    // Referee mode: zero tools, strict MCP, no slash commands, empty setting sources,
    // short system prompt, json output, DISABLE_PROMPT_CACHING=1, NEVER --bare
    let ref_opts = InvokeOptions {
        role: DriverRole::Referee,
        model: Some("sonnet".into()),
        effort: Some(EffortLevel::High),
        no_session_persistence: true,
        cook_worker: false,
        system_prompt: None,
        allow_prompt_caching: false,
        allow_api_billing: false,
    };
    let prep_ref = prepare_cli_invocation(&cmd, true, &ref_opts, true).unwrap();
    assert_eq!(prep_ref.bin, "claude");
    assert!(prep_ref.args.windows(2).any(|w| w == ["--tools", ""]));
    assert!(prep_ref.args.contains(&"--strict-mcp-config".to_string()));
    assert!(
        prep_ref
            .args
            .contains(&"--disable-slash-commands".to_string())
    );
    assert!(
        prep_ref
            .args
            .windows(2)
            .any(|w| w == ["--setting-sources", ""])
    );
    assert!(
        prep_ref
            .args
            .windows(2)
            .any(|w| w == ["--output-format", "stream-json"])
    );
    assert!(prep_ref.args.contains(&"--verbose".to_string()));
    assert!(prep_ref.args.windows(2).any(|w| w == ["--model", "sonnet"]));
    assert!(prep_ref.args.windows(2).any(|w| w == ["--effort", "high"]));
    assert!(
        prep_ref
            .args
            .contains(&"--no-session-persistence".to_string())
    );
    assert!(!prep_ref.args.contains(&"--bare".to_string()));
    assert_eq!(
        prep_ref.env_overrides,
        vec![("DISABLE_PROMPT_CACHING".to_string(), "1".to_string())]
    );
    assert!(
        prep_ref
            .env_removals
            .contains(&"ANTHROPIC_API_KEY".to_string()),
        "quota-only mode must strip ANTHROPIC_API_KEY from child env"
    );
    assert!(
        prep_ref
            .policy_flags
            .contains(&"strip_anthropic_api_key".to_string())
    );
    let mut ref_opts_api = ref_opts.clone();
    ref_opts_api.allow_api_billing = true;
    let prep_ref_api = prepare_cli_invocation(&cmd, true, &ref_opts_api, true).unwrap();
    assert!(
        !prep_ref_api
            .env_removals
            .contains(&"ANTHROPIC_API_KEY".to_string()),
        "allow_api_billing=true must keep ANTHROPIC_API_KEY"
    );
    assert!(
        prep_ref_api
            .warnings
            .iter()
            .any(|w| w.contains("ANTHROPIC_API_KEY")),
        "must warn when ANTHROPIC_API_KEY overrides Pro/Max subscription under allow_api_billing"
    );

    // Dev mode: keeps tools + prompt caching ON, strips stray user MCPs
    let dev_opts = InvokeOptions {
        role: DriverRole::Dev,
        model: None,
        effort: Some(EffortLevel::Medium),
        no_session_persistence: false,
        cook_worker: false,
        system_prompt: None,
        allow_prompt_caching: false,
        allow_api_billing: false,
    };
    let prep_dev = prepare_cli_invocation(&cmd, true, &dev_opts, false).unwrap();
    assert!(prep_dev.args.contains(&"--strict-mcp-config".to_string()));
    assert!(!prep_dev.args.contains(&"--tools".to_string()));
    assert!(prep_dev.env_overrides.is_empty());
    assert!(prep_dev.warnings.is_empty());
    assert!(
        prep_dev
            .args
            .windows(2)
            .any(|w| w == ["--effort", "medium"])
    );

    // Codex CLI inserts flags before trailing stdin `-`
    let codex_cmd = vec!["codex".into(), "exec".into(), "-".into()];
    let prep_codex = prepare_cli_invocation(&codex_cmd, true, &ref_opts, false).unwrap();
    assert_eq!(prep_codex.args.last().map(String::as_str), Some("-"));
    assert!(
        prep_codex
            .args
            .windows(2)
            .any(|w| w == ["--sandbox", "read-only"])
    );
    assert!(prep_codex.args.iter().any(|a| a == "--skip-git-repo-check"));
    assert!(prep_codex.args.windows(2).any(|w| w == ["-m", "sonnet"]));
    assert!(
        prep_codex
            .args
            .iter()
            .any(|a| a == "model_reasoning_effort=\"high\"")
    );
}

#[test]
fn blind_referee_runs_in_empty_isolated_tempdir_and_resolves_relative_bin() {
    let ws_dir = tempdir().unwrap();
    fs::write(ws_dir.path().join("secret-notes.txt"), "do not read").unwrap();
    let script_dir = ws_dir.path().join("bin");
    let script = script_dir.join("ref_cwd_probe.sh");
    write_exec_script(
        &script,
        "#!/bin/sh\ncat >/dev/null\nif [ -f secret-notes.txt ]; then\n  echo LEAKED\nelse\n  pwd\nfi\n",
    );

    let drv = DriverConfig::Cli {
        cmd: vec!["./bin/ref_cwd_probe.sh".into()],
        stdin_prompt: true,
        model_family: None,
    };
    let rt = tokio::runtime::Runtime::new().unwrap();
    let ref_opts = InvokeOptions {
        role: DriverRole::Referee,
        model: None,
        effort: None,
        no_session_persistence: true,
        cook_worker: true,
        system_prompt: None,
        allow_prompt_caching: false,
        allow_api_billing: false,
    };
    let inv = rt
        .block_on(invoke_driver_with_options(
            &drv,
            "audit prompt",
            ws_dir.path(),
            &ref_opts,
        ))
        .unwrap();
    let out = inv.text.trim();
    assert_ne!(out, "LEAKED", "blind referee must not see workspace files");
    assert_ne!(
        Path::new(out),
        ws_dir.path(),
        "blind referee cwd must be an isolated tempdir"
    );
    assert!(
        !Path::new(out).exists(),
        "isolated referee tempdir should be cleaned up on drop"
    );
}

#[test]
fn parses_claude_and_gemini_json_output_with_plain_fallback() {
    let claude_json = r#"{"type":"result","subtype":"success","is_error":false,"result":"```autocrank-verdict\nVERDICT: PASS\nSUMMARY: Solid.\n```","usage":{"input_tokens":1500,"cache_creation_input_tokens":0,"cache_read_input_tokens":0,"output_tokens":320},"modelUsage":{"claude-opus-4-6":{"inputTokens":1500,"outputTokens":320}}}"#;
    let p = parse_cli_json_output(claude_json).unwrap();
    assert!(p.text.contains("VERDICT: PASS"));
    assert_eq!(p.model.as_deref(), Some("claude-opus-4-6"));
    assert_eq!(
        p.usage,
        Some(TokenUsage {
            input_tokens: 1500,
            cache_write_tokens: 0,
            cache_read_tokens: 0,
            output_tokens: 320,
            reasoning_tokens: 0,
        })
    );

    let err_json = r#"{"type":"result","is_error":true,"result":"quota exceeded"}"#;
    assert!(parse_cli_json_output(err_json).is_err());

    let plain = "```autocrank-verdict\nVERDICT: GAP\nGAPS: Missing edge case.\n```";
    let p_plain = parse_cli_json_output(plain).unwrap();
    assert_eq!(p_plain.text, plain);
    assert!(p_plain.usage.is_none());

    // Gemini `--output-format json` payload + `extract_gemini_usage` (prompt - cached,
    // candidates + thoughts, and model extraction).
    let gemini_json = r#"{"response":"```autocrank-verdict\nVERDICT: PASS\nSUMMARY: Verified.\n```","stats":{"models":{"gemini-2.5-pro":{"tokens":{"prompt":1200,"cached":300,"candidates":210,"thoughts":90}}}}}"#;
    let pg = parse_cli_json_output(gemini_json).unwrap();
    assert!(pg.text.contains("VERDICT: PASS"));
    assert_eq!(pg.model.as_deref(), Some("gemini-2.5-pro"));
    assert_eq!(
        pg.usage,
        Some(TokenUsage {
            input_tokens: 900,
            cache_write_tokens: 0,
            cache_read_tokens: 300,
            output_tokens: 300,
            reasoning_tokens: 90,
        })
    );

    // Gemini `DriverRole::Referee` preparation emits `--output-format json` (`expects_json = true`).
    let gem_ref = prepare_cli_invocation(
        &["gemini".into()],
        true,
        &InvokeOptions {
            role: DriverRole::Referee,
            model: Some("gemini-2.5-pro".into()),
            ..Default::default()
        },
        false,
    )
    .unwrap();
    assert_eq!(gem_ref.harness, "cli:gemini");
    assert!(gem_ref.expects_json);
    assert!(
        gem_ref
            .args
            .windows(2)
            .any(|w| w == ["--output-format", "json"])
    );
}

#[test]
fn agy_cli_prepares_stream_json_roles_effort_legacy_dash_p_and_parses_ndjson() {
    // Legacy `["agy", "-p"]` with stdin_prompt=true strips `-p` and upgrades to stream-json.
    let legacy_cmd = vec!["agy".to_string(), "-p".to_string()];
    let ref_opts = InvokeOptions {
        role: DriverRole::Referee,
        model: Some("gemini-3-pro".into()),
        effort: Some(EffortLevel::High),
        no_session_persistence: true,
        cook_worker: false,
        system_prompt: None,
        allow_prompt_caching: false,
        allow_api_billing: false,
    };
    let prep_ref = prepare_cli_invocation(&legacy_cmd, true, &ref_opts, false).unwrap();
    assert_eq!(prep_ref.harness, "cli:agy");
    assert!(prep_ref.stdin_stream_json);
    assert!(!prep_ref.args.contains(&"-p".to_string()));
    assert!(
        prep_ref
            .args
            .windows(2)
            .any(|w| w == ["--input-format", "stream-json"])
    );
    assert!(
        prep_ref
            .args
            .windows(2)
            .any(|w| w == ["--output-format", "stream-json"])
    );
    assert!(
        prep_ref
            .args
            .contains(&"--disable-slash-commands".to_string())
    );
    assert!(prep_ref.args.contains(&"--sandbox".to_string()));
    assert!(
        prep_ref
            .policy_flags
            .contains(&"sandbox_enabled".to_string())
    );
    assert!(
        !prep_ref.args.windows(2).any(|w| w == ["--mode", "plan"]),
        "agy ignores --mode plan when --disable-slash-commands is set"
    );
    assert!(
        prep_ref
            .args
            .windows(2)
            .any(|w| w == ["--settings", AGY_REFEREE_LOCKDOWN_SETTINGS])
    );
    assert!(
        prep_ref
            .policy_flags
            .contains(&"strict_tool_deny".to_string())
    );
    // Validate the injected lockdown settings JSON parses cleanly and denies all tool namespaces.
    let lockdown_json: serde_json::Value =
        serde_json::from_str(AGY_REFEREE_LOCKDOWN_SETTINGS).unwrap();
    assert_eq!(lockdown_json["toolPermission"], "strict");
    assert_eq!(lockdown_json["allowNonWorkspaceAccess"], false);
    let deny = lockdown_json["permissions"]["deny"].as_array().unwrap();
    for rule in [
        "read_file(*)",
        "write_file(*)",
        "command(*)",
        "read_url(*)",
        "execute_url(*)",
        "mcp(*)",
    ] {
        assert!(
            deny.iter().any(|v| v.as_str() == Some(rule)),
            "missing deny rule {rule} in AGY_REFEREE_LOCKDOWN_SETTINGS"
        );
    }
    assert!(
        prep_ref
            .args
            .windows(2)
            .any(|w| w == ["--model", "gemini-3-pro"])
    );
    assert!(prep_ref.args.windows(2).any(|w| w == ["--effort", "high"]));

    // Dev role gets --dangerously-skip-permissions for headless worktree edits/checks.
    let def = DriversFile::default();
    let DriverConfig::Cli {
        cmd, stdin_prompt, ..
    } = &def.drivers["agy-cli"]
    else {
        panic!("expected agy-cli to be Cli");
    };
    let dev_opts = InvokeOptions {
        role: DriverRole::Dev,
        model: None,
        effort: Some(EffortLevel::Medium),
        no_session_persistence: false,
        cook_worker: false,
        system_prompt: None,
        allow_prompt_caching: false,
        allow_api_billing: false,
    };
    let prep_dev = prepare_cli_invocation(cmd, *stdin_prompt, &dev_opts, false).unwrap();
    assert!(prep_dev.stdin_stream_json);
    assert!(
        prep_dev
            .args
            .contains(&"--dangerously-skip-permissions".to_string())
    );
    assert!(
        prep_dev
            .args
            .windows(2)
            .any(|w| w == ["--effort", "medium"])
    );

    // NDJSON stream-json parsing extracts response, model from init, and usage (+ thinking).
    let ndjson = concat!(
        r#"{"event":"init","conversation_id":"c1","init":{"model":"gemini-3-pro","cwd":"/tmp"}}"#,
        "\n",
        r#"{"event":"step_update","step_update":{"step_index":1,"state":"DONE"}}"#,
        "\n",
        r#"{"event":"result","result":{"conversation_id":"c1","status":"SUCCESS","response":"PASS: clean proof.","usage":{"input_tokens":2000,"output_tokens":400,"thinking_tokens":200,"cache_read_tokens":8000}}}"#,
        "\n"
    );
    let parsed = parse_cli_json_output(ndjson).unwrap();
    assert_eq!(parsed.text, "PASS: clean proof.");
    assert_eq!(parsed.model.as_deref(), Some("gemini-3-pro"));
    let u = parsed.usage.unwrap();
    assert_eq!(u.input_tokens, 2000);
    assert_eq!(u.cache_read_tokens, 8000);
    assert_eq!(u.output_tokens, 400);

    // Non-SUCCESS status fails cleanly instead of returning empty text.
    let err_ndjson = r#"{"event":"result","result":{"status":"ERROR","error":"auth required"}}"#;
    let err = parse_cli_json_output(err_ndjson).unwrap_err();
    assert!(err.to_string().contains("auth required"));
}

#[test]
fn stream_summarizer_formats_agy_claude_plain_and_stderr_lines() {
    let mut s = StreamSummarizer::default();

    // agy init
    let init_lines = s.summarize_stdout_line(
        "agy",
        r#"{"event":"init","conversation_id":"05dac2ea-1234-5678","init":{"model":"gemini-3.1-pro","cwd":"/tmp"}}"#,
    );
    assert_eq!(
        init_lines,
        vec!["[agy] init · model=gemini-3.1-pro · conv=05dac2ea"]
    );

    // agy tool ACTIVE deduplicates repeated ACTIVE events on same step_index
    let active1 = s.summarize_stdout_line(
        "agy",
        r#"{"event":"step_update","step_update":{"step_index":7,"state":"ACTIVE","step_type":"tool","tool_name":"edit_file","tool_info":{"name":"edit_file","parameters":{"Path":"threads/kott/cards/c1.md"}}}}"#,
    );
    assert_eq!(
        active1,
        vec!["[agy] #7 tool edit_file: threads/kott/cards/c1.md"]
    );
    let active_dup = s.summarize_stdout_line(
        "agy",
        r#"{"event":"step_update","step_update":{"step_index":7,"state":"ACTIVE","step_type":"tool","tool_name":"edit_file","tool_info":{"name":"edit_file","parameters":{"Path":"threads/kott/cards/c1.md"}}}}"#,
    );
    assert!(active_dup.is_empty());

    // Fast DONE after ACTIVE is quiet; slow DONE (>= 1.0s) or ERROR emits cleanly
    let fast_done = s.summarize_stdout_line(
        "agy",
        r#"{"event":"step_update","step_update":{"step_index":7,"state":"DONE","step_type":"tool","tool_name":"edit_file","duration_seconds":0.08,"tool_info":{"name":"edit_file","output":"ok"}}}"#,
    );
    assert!(fast_done.is_empty());

    let slow_active = s.summarize_stdout_line(
        "agy",
        r#"{"event":"step_update","step_update":{"step_index":8,"state":"ACTIVE","step_type":"tool","tool_name":"run_command","tool_info":{"name":"run_command","parameters":{"CommandLine":"python3 checks/test.py"}}}}"#,
    );
    assert_eq!(
        slow_active,
        vec!["[agy] #8 tool run_command: python3 checks/test.py"]
    );
    let slow_done = s.summarize_stdout_line(
        "agy",
        r#"{"event":"step_update","step_update":{"step_index":8,"state":"DONE","step_type":"tool","tool_name":"run_command","duration_seconds":2.3,"tool_info":{"name":"run_command","output":"Command exited with code 1\nAssertionError"}}}"#,
    );
    assert_eq!(slow_done, vec!["[agy] #8 tool run_command (exit 1, 2.3s)"]);

    let err_done = s.summarize_stdout_line(
        "agy",
        r#"{"event":"step_update","step_update":{"step_index":9,"state":"DONE","step_type":"tool","tool_name":"read_file","duration_seconds":0.1,"tool_info":{"name":"read_file","error":{"type":"not_found","message":"missing.md"}}}}"#,
    );
    assert_eq!(
        err_done,
        vec!["[agy] #9 tool read_file ERROR (0.1s): not_found: missing.md"]
    );

    // agy agent_response buffers ACTIVE text_delta without spamming and emits first line on DONE
    let delta1 = s.summarize_stdout_line(
        "agy",
        r#"{"event":"step_update","step_update":{"step_index":10,"state":"ACTIVE","step_type":"agent_response","text_delta":"Updated proof "}}"#,
    );
    assert!(delta1.is_empty());
    let delta2 = s.summarize_stdout_line(
        "agy",
        r#"{"event":"step_update","step_update":{"step_index":10,"state":"ACTIVE","step_type":"agent_response","text_delta":"and check.\nMore details."}}"#,
    );
    assert!(delta2.is_empty());
    let reply = s.summarize_stdout_line(
        "agy",
        r#"{"event":"step_update","step_update":{"step_index":10,"state":"DONE","step_type":"agent_response","text_delta":"\n","duration_seconds":4.2,"usage":{"input_tokens":1200,"cache_read_tokens":4000,"output_tokens":210}}}"#,
    );
    assert_eq!(
        reply,
        vec!["[agy] #10 reply (4.2s, in=1.2k cached=4.0k out=210): Updated proof and check."]
    );

    // agy result
    let res = s.summarize_stdout_line(
        "agy",
        r#"{"event":"result","result":{"status":"SUCCESS","duration_seconds":12.4,"num_turns":3,"usage":{"input_tokens":2000,"cache_read_tokens":7000,"output_tokens":500}}}"#,
    );
    assert_eq!(
        res,
        vec!["[agy] result SUCCESS (12.4s, 3 turns, in=2.0k cached=7.0k out=500)"]
    );

    // claude stream-json events
    let mut sc = StreamSummarizer::default();
    assert_eq!(
        sc.summarize_stdout_line(
            "claude",
            r#"{"type":"system","subtype":"init","model":"claude-sonnet-4-6","session_id":"abcdef123456"}"#,
        ),
        vec!["[claude] init · model=claude-sonnet-4-6 · session=abcdef12"]
    );
    assert_eq!(
        sc.summarize_stdout_line(
            "claude",
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Inspecting card."},{"type":"tool_use","name":"Edit","input":{"file_path":"threads/t1/cards/c1.md"}}]}}"#,
        ),
        vec![
            "[claude] Inspecting card.",
            "[claude] tool Edit: threads/t1/cards/c1.md",
        ]
    );
    assert_eq!(
        sc.summarize_stdout_line(
            "claude",
            r#"{"type":"user","message":{"content":[{"type":"tool_result","is_error":true,"content":"permission denied"}]}}"#,
        ),
        vec!["[claude] tool ERROR: permission denied"]
    );
    assert_eq!(
        sc.summarize_stdout_line(
            "claude",
            r#"{"type":"result","subtype":"success","is_error":false,"duration_ms":3500,"num_turns":2,"usage":{"input_tokens":1500,"cache_creation_input_tokens":0,"cache_read_input_tokens":500,"output_tokens":200}}"#,
        ),
        vec!["[claude] result success (3.5s, 2 turns, in=1.5k cached=500 out=200)"]
    );

    // Plain stdout & stderr lines
    assert_eq!(
        sc.summarize_stdout_line("codex", "Applying patch to c1.md"),
        vec!["[codex] Applying patch to c1.md"]
    );
    assert_eq!(
        StreamSummarizer::summarize_stderr_line("  Error 429: rate limit exceeded  "),
        Some("[stderr] Error 429: rate limit exceeded".into())
    );
}

#[test]
fn claude_dev_stream_json_cook_worker_env_and_path_prepend() {
    let cmd = vec!["claude".into(), "-p".into()];
    let opts = InvokeOptions {
        role: DriverRole::Dev,
        model: None,
        effort: Some(EffortLevel::High),
        no_session_persistence: false,
        cook_worker: true,
        system_prompt: None,
        allow_prompt_caching: false,
        allow_api_billing: false,
    };
    let prep = prepare_cli_invocation(&cmd, true, &opts, false).unwrap();
    assert!(
        prep.args
            .contains(&"--dangerously-skip-permissions".to_string()),
        "claude Dev workers must receive --dangerously-skip-permissions so non-interactive Edit/Write/Bash are allowed: {:?}",
        prep.args
    );
    assert!(
        prep.args
            .windows(2)
            .any(|w| w == ["--output-format", "stream-json"])
    );
    assert!(prep.args.contains(&"--verbose".to_string()));
    assert!(
        prep.env_overrides
            .contains(&(COOK_WORKER_ENV.to_string(), "1".to_string()))
    );
    assert!(
        prep.env_removals
            .contains(&crate::fetch::USE_ENV_PROXY_ENV.to_string())
    );

    // Respect explicit user permission flags without injecting a duplicate flag
    let custom_perm_cmd = vec![
        "claude".into(),
        "-p".into(),
        "--permission-mode".into(),
        "acceptEdits".into(),
    ];
    let prep_custom = prepare_cli_invocation(&custom_perm_cmd, true, &opts, false).unwrap();
    assert!(
        !prep_custom
            .args
            .contains(&"--dangerously-skip-permissions".to_string())
    );

    // Codex and Gemini Dev modes also unlock non-interactive workspace edits/checks
    let codex_dev = prepare_cli_invocation(
        &["codex".into(), "exec".into(), "-".into()],
        true,
        &opts,
        false,
    )
    .unwrap();
    assert_eq!(codex_dev.args.last().map(String::as_str), Some("-"));
    assert!(
        codex_dev
            .args
            .windows(2)
            .any(|w| w == ["--sandbox", "workspace-write"]),
        "codex Dev should pass --sandbox workspace-write before `-`: {:?}",
        codex_dev.args
    );
    let gemini_dev = prepare_cli_invocation(
        &["gemini".into(), "-p".into(), String::new()],
        true,
        &opts,
        false,
    )
    .unwrap();
    assert!(
        gemini_dev
            .args
            .windows(2)
            .any(|w| w == ["--approval-mode", "yolo"]),
        "gemini Dev should pass --approval-mode yolo: {:?}",
        gemini_dev.args
    );

    // Consent helper identifies auto-injected Dev permission flags and respects explicit overrides
    let def = DriversFile::default();
    assert_eq!(
        dev_driver_unattended_flag_description(&def.drivers["claude-code"]),
        Some("claude --dangerously-skip-permissions")
    );
    assert_eq!(
        dev_driver_unattended_flag_description(&def.drivers["agy-cli"]),
        Some("agy --dangerously-skip-permissions")
    );
    assert_eq!(
        dev_driver_unattended_flag_description(&def.drivers["codex-cli"]),
        Some("codex --sandbox workspace-write")
    );
    assert_eq!(
        dev_driver_unattended_flag_description(&def.drivers["gemini-cli"]),
        Some("gemini --approval-mode yolo")
    );
    assert_eq!(
        dev_driver_unattended_flag_description(&def.drivers["openai-api"]),
        Some("native HTTP tool worker (scoped card edits + sandboxed checks)")
    );
    assert_eq!(
        dev_driver_unattended_flag_description(&DriverConfig::Cli {
            cmd: custom_perm_cmd,
            stdin_prompt: true,
            model_family: None,
        }),
        None
    );
    assert_eq!(
        dev_driver_unattended_flag_description(&DriverConfig::Cli {
            cmd: vec!["/bin/sh".into(), "worker.sh".into()],
            stdin_prompt: true,
            model_family: None,
        }),
        None
    );

    // Claude multi-line stream-json parsing falls back to init model when modelUsage is absent
    let claude_stream = concat!(
        r#"{"type":"system","subtype":"init","model":"claude-sonnet-4-6","session_id":"s1"}"#,
        "\n",
        r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Working..."}]}}"#,
        "\n",
        r#"{"type":"result","subtype":"success","is_error":false,"result":"Done.","usage":{"input_tokens":300,"cache_creation_input_tokens":0,"cache_read_input_tokens":100,"output_tokens":50}}"#,
        "\n"
    );
    let parsed = parse_cli_json_output(claude_stream).unwrap();
    assert_eq!(parsed.text, "Done.");
    assert_eq!(parsed.model.as_deref(), Some("claude-sonnet-4-6"));
    assert_eq!(parsed.usage.unwrap().output_tokens, 50);

    // PATH prepending adds exe_dir once and avoids duplicates
    let dir_a = PathBuf::from("/opt/autocrank/bin");
    let dir_b = PathBuf::from("/usr/bin");
    let base_path = std::env::join_paths([&dir_b]).unwrap();
    let prepended = child_path_with_current_exe(Some(base_path.as_os_str()), Some(&dir_a))
        .expect("should prepend missing exe_dir");
    let parts: Vec<PathBuf> = std::env::split_paths(&prepended).collect();
    assert_eq!(parts[0], dir_a);
    assert_eq!(parts[1], dir_b);
    assert!(
        child_path_with_current_exe(Some(prepended.as_os_str()), Some(&dir_a)).is_none(),
        "should not duplicate exe_dir already on PATH"
    );
}

#[test]
fn streaming_driver_emits_live_logs_and_cancel_kills_inflight_child() {
    let dir = tempdir().unwrap();
    let stream_script = dir.path().join("mock_stream_agy.sh");
    write_exec_script(
        &stream_script,
        concat!(
            "#!/bin/sh\n",
            "cat >/dev/null\n",
            "echo '{\"event\":\"init\",\"conversation_id\":\"abc12345-ff\",\"init\":{\"model\":\"gemini-test\"}}'\n",
            "echo \"worker_env=$AUTOCRANK_COOK_WORKER\" >&2\n",
            "echo '{\"event\":\"step_update\",\"step_update\":{\"step_index\":1,\"state\":\"ACTIVE\",\"step_type\":\"tool\",\"tool_name\":\"edit_file\",\"tool_info\":{\"name\":\"edit_file\",\"parameters\":{\"Path\":\"c1.md\"}}}}'\n",
            "echo '{\"event\":\"result\",\"result\":{\"status\":\"SUCCESS\",\"response\":\"all good\",\"duration_seconds\":0.2,\"num_turns\":1,\"usage\":{\"input_tokens\":100,\"output_tokens\":20}}}'\n",
        ),
    );
    let sleep_script = dir.path().join("mock_sleep.sh");
    write_exec_script(&sleep_script, "#!/bin/sh\ncat >/dev/null\nsleep 30\n");

    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        let drv = DriverConfig::Cli {
            cmd: vec![stream_script.to_string_lossy().to_string()],
            stdin_prompt: true,
            model_family: None,
        };
        let opts = InvokeOptions {
            role: DriverRole::Dev,
            model: None,
            effort: None,
            no_session_persistence: false,
            cook_worker: true,
            system_prompt: None,
            allow_prompt_caching: false,
            allow_api_billing: false,
        };
        let (tx, mut rx) = broadcast::channel::<String>(32);
        let inv =
            invoke_driver_with_options_streaming(&drv, "hello", dir.path(), &opts, Some(&tx), None)
                .await
                .unwrap();
        assert_eq!(inv.text, "all good");
        assert_eq!(inv.model.as_deref(), Some("gemini-test"));

        let mut received = Vec::new();
        while let Ok(line) = rx.try_recv() {
            received.push(line);
        }
        assert!(
            received
                .iter()
                .any(|l| l.contains("[agy] init · model=gemini-test · conv=abc12345")),
            "missing init summary in {received:?}"
        );
        assert!(
            received.iter().any(|l| l.contains("[stderr] worker_env=1")),
            "missing AUTOCRANK_COOK_WORKER=1 stderr line in {received:?}"
        );
        assert!(
            received
                .iter()
                .any(|l| l.contains("[agy] #1 tool edit_file: c1.md")),
            "missing tool summary in {received:?}"
        );
        assert!(
            received.iter().any(|l| l.contains("[agy] result SUCCESS")),
            "missing result summary in {received:?}"
        );

        // Cancel terminates an in-flight child promptly instead of waiting 30s
        let sleep_drv = DriverConfig::Cli {
            cmd: vec![sleep_script.to_string_lossy().to_string()],
            stdin_prompt: true,
            model_family: None,
        };
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let started = Instant::now();
        let cancel_trigger = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(80)).await;
            let _ = cancel_tx.send(true);
        });
        let res = invoke_driver_with_options_streaming(
            &sleep_drv,
            "wait",
            dir.path(),
            &opts,
            Some(&tx),
            Some(cancel_rx),
        )
        .await;
        let _ = cancel_trigger.await;
        assert!(res.is_err(), "cancelled child must return Err");
        assert!(
            started.elapsed() < Duration::from_secs(5),
            "cancel took too long: {:?}",
            started.elapsed()
        );
    });
}

#[test]
fn classifies_quota_auth_billing_model_and_agy_json_errors_cleanly() {
    let agy_429 = concat!(
        "CLI driver `agy` exited Some(3):\n",
        "error: agent executor error: Error 429, Message: You exceeded your current quota.\n",
        "* Quota exceeded for metric: generativelanguage.googleapis.com/generate_requests_per_model_per_day, limit: 250, model: gemini-3.1-pro.\n",
        "Please retry in 6h17m7.39s., Status: RESOURCE_EXHAUSTED, retryDelay:22627s\n",
        "AGY_ERROR: {\"short_error\":\"Error 429 RESOURCE_EXHAUSTED model: gemini-3.1-pro generate_requests_per_model_per_day retryDelay:22627s\",\"error_code\":429}\n",
    );
    let q = classify_driver_error(agy_429);
    assert_eq!(q.kind, ProviderFailureKind::QuotaExceeded);
    assert!(q.kind.is_provider_wide());
    assert_eq!(q.affected_model.as_deref(), Some("gemini-3.1-pro"));
    assert_eq!(q.retry_after_secs, Some(22627));
    assert!(q.short_line.contains("Quota exhausted (429)"));
    assert!(q.short_line.contains("gemini-3.1-pro"));
    assert!(q.short_line.contains("6h 17m"));
    assert!(
        !q.short_line.contains("AGY_ERROR"),
        "must strip raw AGY_ERROR JSON from summary: {}",
        q.short_line
    );

    let auth = classify_driver_error(
        "CLI driver `claude` exited Some(1):\nError 401 UNAUTHENTICATED: not logged in",
    );
    assert_eq!(auth.kind, ProviderFailureKind::AuthError);
    assert!(auth.kind.is_provider_wide());
    assert!(auth.short_line.starts_with("Auth error:"));

    let billing =
        classify_driver_error("HTTP 402: Your credit balance is too low to access the API");
    assert_eq!(billing.kind, ProviderFailureKind::BillingError);
    assert!(billing.kind.is_provider_wide());

    let model_err =
        classify_driver_error("HTTP 404: model_not_found: `gpt-nonexistent` does not exist");
    assert_eq!(model_err.kind, ProviderFailureKind::ModelError);
    assert!(model_err.kind.is_provider_wide());

    let normal = classify_driver_error("check failed: AssertionError on line 14");
    assert_eq!(normal.kind, ProviderFailureKind::Other);
    assert!(!normal.kind.is_provider_wide());
}

#[test]
fn parses_agy_models_claude_auth_and_skips_effort_for_baked_agy_slugs() {
    let raw_agy = "Fetching available models...\ngemini-4-neon-xhigh\tGemini 4 Neon (XHigh)\ngemini-3.1-pro-high\tGemini 3.1 Pro (High)\n";
    let parsed = parse_agy_models_output(raw_agy);
    assert_eq!(
        parsed,
        vec![
            (
                "gemini-4-neon-xhigh".to_string(),
                "Gemini 4 Neon (XHigh)".to_string()
            ),
            (
                "gemini-3.1-pro-high".to_string(),
                "Gemini 3.1 Pro (High)".to_string()
            ),
        ]
    );

    let raw_claude_auth =
        "{\n\"loggedIn\": false,\n\"authMethod\": \"none\",\n\"apiProvider\": \"firstParty\"\n}\nB";
    let st = parse_claude_auth_status_json(raw_claude_auth).unwrap();
    assert!(!st.logged_in);
    assert_eq!(st.auth_method, "none");

    // agy model ending in -xhigh skips redundant --effort flag
    let cmd = vec![
        "agy".into(),
        "--input-format".into(),
        "stream-json".into(),
        "--output-format".into(),
        "stream-json".into(),
    ];
    let baked_opts = InvokeOptions {
        role: DriverRole::Dev,
        model: Some("gemini-4-neon-xhigh".into()),
        effort: Some(EffortLevel::High),
        no_session_persistence: false,
        cook_worker: true,
        system_prompt: None,
        allow_prompt_caching: false,
        allow_api_billing: false,
    };
    let prep = prepare_cli_invocation(&cmd, true, &baked_opts, false).unwrap();
    assert!(
        prep.args
            .windows(2)
            .any(|w| w == ["--model", "gemini-4-neon-xhigh"])
    );
    assert!(
        !prep.args.contains(&"--effort".to_string()),
        "must not pass --effort when agy model slug already bakes tier: {:?}",
        prep.args
    );
}

fn fixtures_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
}

#[cfg(unix)]
fn make_scenario_shim_wrapper(
    dir: &Path,
    cli_name: &str,
    real_shim: &Path,
    scenario: &str,
    log_path: Option<&Path>,
) -> PathBuf {
    let wrapper = dir.join(cli_name);
    let log_export = match log_path {
        Some(p) => format!("export AUTOCRANK_SHIM_LOG=\"{}\"\n", p.display()),
        None => String::new(),
    };
    let body = format!(
        "#!/bin/sh\nexport AUTOCRANK_SHIM_SCENARIO=\"{scenario}\"\n{log_export}exec \"{}\" \"$@\"\n",
        real_shim.display()
    );
    write_exec_script(&wrapper, &body);
    wrapper
}

#[test]
fn cassettes_replay_claude_and_agy_wire_traces() {
    let dir = fixtures_dir().join("cli-cassettes");

    // 1. claude auth status --json
    let claude_auth_raw = std::fs::read_to_string(dir.join("claude-auth-logged-in.json")).unwrap();
    let claude_auth = parse_claude_auth_status_json(&claude_auth_raw).unwrap();
    assert!(claude_auth.logged_in);
    assert!(!claude_auth.auth_method.is_empty());

    // 2. agy models
    let agy_models_raw = std::fs::read_to_string(dir.join("agy-models.txt")).unwrap();
    let agy_models = parse_agy_models_output(&agy_models_raw);
    assert!(
        agy_models.len() >= 3,
        "expected >=3 models in agy-models.txt cassette, got {:?}",
        agy_models
    );
    assert!(
        agy_models
            .iter()
            .any(|(id, _)| agy_model_has_baked_effort(id)),
        "expected at least one baked-effort slug in agy-models.txt"
    );

    // 3. claude referee JSON cassette
    let claude_ref_raw = std::fs::read_to_string(dir.join("claude-referee.json")).unwrap();
    let claude_ref = parse_cli_json_output(&claude_ref_raw).unwrap();
    let (verdict, _) = parse_referee_output(&claude_ref.text).unwrap();
    assert_eq!(verdict, RefereeVerdict::Pass);
    let cr_usage = claude_ref
        .usage
        .expect("claude-referee.json should carry token usage");
    assert!(cr_usage.input_tokens + cr_usage.cache_read_tokens > 0);
    assert!(cr_usage.output_tokens > 0);

    // 4. claude dev stream-json NDJSON cassette
    let claude_dev_raw = std::fs::read_to_string(dir.join("claude-dev.ndjson")).unwrap();
    let claude_dev = parse_cli_json_output(&claude_dev_raw).unwrap();
    assert!(!claude_dev.text.trim().is_empty());
    let cd_usage = claude_dev
        .usage
        .expect("claude-dev.ndjson should carry token usage");
    assert!(cd_usage.input_tokens + cd_usage.cache_read_tokens > 0);
    assert!(cd_usage.output_tokens > 0);
    let mut sc = StreamSummarizer::default();
    let claude_logs: Vec<String> = claude_dev_raw
        .lines()
        .flat_map(|ln| sc.summarize_stdout_line("claude", ln))
        .collect();
    assert!(
        claude_logs.iter().any(|l| l.starts_with("[claude] init")),
        "expected init line in claude-dev summary: {claude_logs:?}"
    );
    assert!(
        claude_logs.iter().any(|l| l.starts_with("[claude] result")),
        "expected result line in claude-dev summary: {claude_logs:?}"
    );

    // 5. agy referee stream-json NDJSON cassette
    let agy_ref_raw = std::fs::read_to_string(dir.join("agy-referee.ndjson")).unwrap();
    let agy_ref = parse_cli_json_output(&agy_ref_raw).unwrap();
    let (agy_verdict, _) = parse_referee_output(&agy_ref.text).unwrap();
    assert_eq!(agy_verdict, RefereeVerdict::Pass);
    let ar_usage = agy_ref
        .usage
        .expect("agy-referee.ndjson should carry token usage");
    assert!(ar_usage.input_tokens + ar_usage.cache_read_tokens > 0);
    assert!(ar_usage.output_tokens > 0);
    let mut sa_ref = StreamSummarizer::default();
    let agy_ref_logs: Vec<String> = agy_ref_raw
        .lines()
        .flat_map(|ln| sa_ref.summarize_stdout_line("agy", ln))
        .collect();
    assert!(
        agy_ref_logs.iter().any(|l| l.starts_with("[agy] init")),
        "expected init line in agy-referee summary: {agy_ref_logs:?}"
    );
    assert!(
        agy_ref_logs
            .iter()
            .any(|l| l.starts_with("[agy] result SUCCESS")),
        "expected result SUCCESS in agy-referee summary: {agy_ref_logs:?}"
    );

    // 6. agy dev stream-json NDJSON cassette
    let agy_dev_raw = std::fs::read_to_string(dir.join("agy-dev.ndjson")).unwrap();
    let agy_dev = parse_cli_json_output(&agy_dev_raw).unwrap();
    assert!(!agy_dev.text.trim().is_empty());
    let ad_usage = agy_dev
        .usage
        .expect("agy-dev.ndjson should carry token usage");
    assert!(ad_usage.input_tokens + ad_usage.cache_read_tokens > 0);
    assert!(ad_usage.output_tokens > 0);
    let mut sa_dev = StreamSummarizer::default();
    let agy_dev_logs: Vec<String> = agy_dev_raw
        .lines()
        .flat_map(|ln| sa_dev.summarize_stdout_line("agy", ln))
        .collect();
    assert!(
        agy_dev_logs.iter().any(|l| l.starts_with("[agy] init")),
        "expected init line in agy-dev summary: {agy_dev_logs:?}"
    );
    assert!(
        agy_dev_logs
            .iter()
            .any(|l| l.starts_with("[agy] result SUCCESS")),
        "expected result SUCCESS in agy-dev summary: {agy_dev_logs:?}"
    );
}

#[cfg(unix)]
fn shim_invoke_opts(role: DriverRole, model: &str, effort: EffortLevel) -> InvokeOptions {
    InvokeOptions {
        role,
        model: Some(model.into()),
        effort: Some(effort),
        no_session_persistence: role == DriverRole::Referee,
        cook_worker: role == DriverRole::Dev,
        system_prompt: None,
        allow_prompt_caching: false,
        allow_api_billing: false,
    }
}

#[cfg(unix)]
#[tokio::test]
async fn claude_shim_executes_referee_and_dev_streaming_with_expected_env() {
    let claude_shim = fixtures_dir().join("cli-shims").join("claude");
    let tmp = tempfile::tempdir().unwrap();
    let log_file = tmp.path().join("shim.log");
    let claude_ok_dir = tmp.path().join("claude-ok");
    std::fs::create_dir_all(&claude_ok_dir).unwrap();
    let claude_ok = make_scenario_shim_wrapper(
        &claude_ok_dir,
        "claude",
        &claude_shim,
        "ok",
        Some(&log_file),
    );
    let claude_cfg = DriverConfig::Cli {
        cmd: vec![claude_ok.to_string_lossy().to_string(), "-p".into()],
        stdin_prompt: true,
        model_family: None,
    };

    let ref_opts = shim_invoke_opts(DriverRole::Referee, "sonnet", EffortLevel::High);
    let claude_ref_inv = invoke_driver_with_options_streaming(
        &claude_cfg,
        "audit this claim",
        tmp.path(),
        &ref_opts,
        None,
        None,
    )
    .await
    .expect("claude shim referee invocation must succeed");
    let (v, _) = parse_referee_output(&claude_ref_inv.text).unwrap();
    assert_eq!(v, RefereeVerdict::Pass);
    assert_eq!(claude_ref_inv.requests.len(), 1);

    let (tx, mut rx) = tokio::sync::broadcast::channel::<String>(64);
    let dev_opts = shim_invoke_opts(DriverRole::Dev, "sonnet", EffortLevel::Medium);
    let claude_dev_inv = invoke_driver_with_options_streaming(
        &claude_cfg,
        "develop proof",
        tmp.path(),
        &dev_opts,
        Some(&tx),
        None,
    )
    .await
    .expect("claude shim dev invocation must succeed");
    assert!(!claude_dev_inv.text.trim().is_empty());
    let mut dev_logs = Vec::new();
    while let Ok(line) = rx.try_recv() {
        dev_logs.push(line);
    }
    assert!(
        dev_logs.iter().any(|l| l.starts_with("[claude] init")),
        "expected live claude stream logs: {dev_logs:?}"
    );

    let log_txt = std::fs::read_to_string(&log_file).unwrap();
    let blocks: Vec<&str> = log_txt
        .split("---\n")
        .map(str::trim)
        .filter(|b| !b.is_empty())
        .collect();
    assert_eq!(blocks.len(), 2, "expected 2 claude shim blocks:\n{log_txt}");
    assert!(blocks[0].contains("CLI=claude\n"));
    assert!(blocks[0].contains("DISABLE_PROMPT_CACHING=1\n"));
    assert!(blocks[0].contains("OUTPUT_FORMAT=stream-json\n"));
    assert!(blocks[1].contains("CLI=claude\n"));
    assert!(blocks[1].contains("DISABLE_PROMPT_CACHING=\n"));
    assert!(blocks[1].contains("AUTOCRANK_COOK_WORKER=1\n"));
    assert!(blocks[1].contains("OUTPUT_FORMAT=stream-json\n"));
}

#[cfg(unix)]
#[tokio::test]
async fn agy_shim_executes_referee_baked_effort_and_dev_streaming() {
    let agy_shim = fixtures_dir().join("cli-shims").join("agy");
    let tmp = tempfile::tempdir().unwrap();
    let log_file = tmp.path().join("shim.log");
    let agy_ok_dir = tmp.path().join("agy-ok");
    std::fs::create_dir_all(&agy_ok_dir).unwrap();
    let agy_ok = make_scenario_shim_wrapper(&agy_ok_dir, "agy", &agy_shim, "ok", Some(&log_file));
    let agy_cfg = DriverConfig::Cli {
        cmd: vec![
            agy_ok.to_string_lossy().to_string(),
            "--input-format".into(),
            "stream-json".into(),
            "--output-format".into(),
            "stream-json".into(),
        ],
        stdin_prompt: true,
        model_family: None,
    };

    let agy_ref_opts = shim_invoke_opts(
        DriverRole::Referee,
        "gemini-3.1-pro-high",
        EffortLevel::High,
    );
    let agy_ref_inv = invoke_driver_with_options_streaming(
        &agy_cfg,
        "audit this claim",
        tmp.path(),
        &agy_ref_opts,
        None,
        None,
    )
    .await
    .expect("agy shim referee with baked-effort slug must succeed");
    let (av, _) = parse_referee_output(&agy_ref_inv.text).unwrap();
    assert_eq!(av, RefereeVerdict::Pass);

    let (atx, mut arx) = tokio::sync::broadcast::channel::<String>(64);
    let agy_dev_opts = shim_invoke_opts(DriverRole::Dev, "claude-sonnet-4-6", EffortLevel::Medium);
    let agy_dev_inv = invoke_driver_with_options_streaming(
        &agy_cfg,
        "develop proof",
        tmp.path(),
        &agy_dev_opts,
        Some(&atx),
        None,
    )
    .await
    .expect("agy shim dev invocation must succeed");
    assert!(!agy_dev_inv.text.trim().is_empty());
    let mut agy_logs = Vec::new();
    while let Ok(line) = arx.try_recv() {
        agy_logs.push(line);
    }
    assert!(
        agy_logs.iter().any(|l| l.starts_with("[agy] init")),
        "expected live agy stream logs: {agy_logs:?}"
    );

    let log_txt = std::fs::read_to_string(&log_file).unwrap();
    let blocks: Vec<&str> = log_txt
        .split("---\n")
        .map(str::trim)
        .filter(|b| !b.is_empty())
        .collect();
    assert_eq!(blocks.len(), 2, "expected 2 agy shim blocks:\n{log_txt}");
    assert!(blocks[0].contains("CLI=agy\n"));
    assert!(blocks[0].contains("STDIN_NDJSON_OK=1"));
    assert!(blocks[0].contains("MODEL=gemini-3.1-pro-high\nHAS_EFFORT=0\n"));
    assert!(blocks[1].contains("CLI=agy\n"));
    assert!(blocks[1].contains("AUTOCRANK_COOK_WORKER=1\n"));
    assert!(blocks[1].contains("MODEL=claude-sonnet-4-6\nHAS_EFFORT=1\n"));
}

#[cfg(unix)]
#[tokio::test]
async fn cli_shims_classify_quota_and_rate_limit_json_errors() {
    let shim_dir = fixtures_dir().join("cli-shims");
    let claude_shim = shim_dir.join("claude");
    let agy_shim = shim_dir.join("agy");
    let tmp = tempfile::tempdir().unwrap();
    let ref_opts = shim_invoke_opts(DriverRole::Referee, "sonnet", EffortLevel::High);
    let agy_dev_opts = shim_invoke_opts(DriverRole::Dev, "claude-sonnet-4-6", EffortLevel::Medium);

    let agy_quota_dir = tmp.path().join("agy-quota");
    std::fs::create_dir_all(&agy_quota_dir).unwrap();
    let agy_quota = make_scenario_shim_wrapper(&agy_quota_dir, "agy", &agy_shim, "quota", None);
    let quota_err = invoke_driver_with_options_streaming(
        &DriverConfig::Cli {
            cmd: vec![agy_quota.to_string_lossy().to_string()],
            stdin_prompt: true,
            model_family: None,
        },
        "test",
        tmp.path(),
        &agy_dev_opts,
        None,
        None,
    )
    .await
    .unwrap_err();
    let classified = classify_driver_error(&format!("{quota_err:#}"));
    assert_eq!(classified.kind, ProviderFailureKind::QuotaExceeded);
    assert_eq!(classified.retry_after_secs, Some(8100));

    let claude_err_dir = tmp.path().join("claude-err-json");
    std::fs::create_dir_all(&claude_err_dir).unwrap();
    let claude_err =
        make_scenario_shim_wrapper(&claude_err_dir, "claude", &claude_shim, "error_json", None);
    let json_err = invoke_driver_with_options_streaming(
        &DriverConfig::Cli {
            cmd: vec![claude_err.to_string_lossy().to_string(), "-p".into()],
            stdin_prompt: true,
            model_family: None,
        },
        "test",
        tmp.path(),
        &ref_opts,
        None,
        None,
    )
    .await
    .unwrap_err();
    assert!(
        format!("{json_err:#}").contains("rate_limit_error"),
        "expected JSON error payload to surface: {json_err:#}"
    );
    let claude_classified = classify_driver_error(&format!("{json_err:#}"));
    assert_eq!(claude_classified.kind, ProviderFailureKind::QuotaExceeded);

    let claude_quota_dir = tmp.path().join("claude-quota");
    std::fs::create_dir_all(&claude_quota_dir).unwrap();
    let claude_quota =
        make_scenario_shim_wrapper(&claude_quota_dir, "claude", &claude_shim, "quota", None);
    let claude_q_err = invoke_driver_with_options_streaming(
        &DriverConfig::Cli {
            cmd: vec![claude_quota.to_string_lossy().to_string(), "-p".into()],
            stdin_prompt: true,
            model_family: None,
        },
        "test",
        tmp.path(),
        &ref_opts,
        None,
        None,
    )
    .await
    .unwrap_err();
    let claude_q_classified = classify_driver_error(&format!("{claude_q_err:#}"));
    assert_eq!(claude_q_classified.kind, ProviderFailureKind::QuotaExceeded);
    assert_eq!(claude_q_classified.retry_after_secs, Some(90));
}

#[cfg(unix)]
#[tokio::test]
async fn cli_shim_cancellation_kills_hung_process_promptly() {
    let agy_shim = fixtures_dir().join("cli-shims").join("agy");
    let tmp = tempfile::tempdir().unwrap();
    let agy_hang_dir = tmp.path().join("agy-hang");
    std::fs::create_dir_all(&agy_hang_dir).unwrap();
    let agy_hang = make_scenario_shim_wrapper(&agy_hang_dir, "agy", &agy_shim, "hang", None);
    let agy_dev_opts = shim_invoke_opts(DriverRole::Dev, "claude-sonnet-4-6", EffortLevel::Medium);
    let (cancel_tx, cancel_rx) = tokio::sync::watch::channel(false);
    let cancel_handle = tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(120)).await;
        let _ = cancel_tx.send(true);
    });
    let t0 = Instant::now();
    let hang_err = invoke_driver_with_options_streaming(
        &DriverConfig::Cli {
            cmd: vec![agy_hang.to_string_lossy().to_string()],
            stdin_prompt: true,
            model_family: None,
        },
        "test",
        tmp.path(),
        &agy_dev_opts,
        None,
        Some(cancel_rx),
    )
    .await
    .unwrap_err();
    let _ = cancel_handle.await;
    assert!(
        format!("{hang_err:#}")
            .to_ascii_lowercase()
            .contains("cancel"),
        "expected cancel error: {hang_err:#}"
    );
    assert!(
        t0.elapsed() < Duration::from_secs(3),
        "hung shim should be killed immediately on cancel (took {:?})",
        t0.elapsed()
    );
}

#[cfg(unix)]
#[tokio::test]
async fn probe_driver_catalog_resolves_claude_and_agy_shims_outside_workspace() {
    let shim_dir = fixtures_dir().join("cli-shims");
    let tmp = tempfile::tempdir().unwrap();
    let claude_ok_dir = tmp.path().join("claude-ok");
    let agy_ok_dir = tmp.path().join("agy-ok");
    std::fs::create_dir_all(&claude_ok_dir).unwrap();
    std::fs::create_dir_all(&agy_ok_dir).unwrap();
    let claude_ok = make_scenario_shim_wrapper(
        &claude_ok_dir,
        "claude",
        &shim_dir.join("claude"),
        "ok",
        None,
    );
    let agy_ok = make_scenario_shim_wrapper(&agy_ok_dir, "agy", &shim_dir.join("agy"), "ok", None);

    let probe_ws = tempfile::tempdir().unwrap();
    let mut drivers = DriversFile {
        drivers: BTreeMap::new(),
    };
    drivers.drivers.insert(
        "claude-code".into(),
        DriverConfig::Cli {
            cmd: vec![claude_ok.to_string_lossy().to_string(), "-p".into()],
            stdin_prompt: true,
            model_family: None,
        },
    );
    drivers.drivers.insert(
        "agy-cli".into(),
        DriverConfig::Cli {
            cmd: vec![
                agy_ok.to_string_lossy().to_string(),
                "--input-format".into(),
                "stream-json".into(),
                "--output-format".into(),
                "stream-json".into(),
            ],
            stdin_prompt: true,
            model_family: None,
        },
    );
    let catalog =
        probe_driver_catalog(probe_ws.path(), &drivers, &BTreeMap::new(), &[], false).await;
    let c_entry = catalog.iter().find(|e| e.name == "claude-code").unwrap();
    assert!(
        c_entry.auth_ok,
        "claude shim catalog auth_ok failed: {c_entry:?}"
    );
    assert!(c_entry.auth_status.contains("Logged in"));
    assert!(!c_entry.models.is_empty());

    let a_entry = catalog.iter().find(|e| e.name == "agy-cli").unwrap();
    assert!(
        a_entry.auth_ok,
        "agy shim catalog auth_ok failed: {a_entry:?}"
    );
    assert!(
        a_entry.models.len() >= 3,
        "expected live models from agy shim: {a_entry:?}"
    );
}

fn selected_contract_drivers() -> (bool, bool, bool) {
    match std::env::var("AUTOCRANK_CONTRACT_DRIVERS") {
        Ok(raw) if !raw.trim().is_empty() => {
            let items: Vec<String> = raw
                .split(',')
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect();
            let want_claude = items.iter().any(|s| s == "claude" || s == "claude-code");
            let want_agy = items.iter().any(|s| s == "agy" || s == "agy-cli");
            (want_claude, want_agy, true)
        }
        _ => (true, true, false),
    }
}

fn help_mentions_flag(help_txt: &str, flag: &str) -> bool {
    let bytes = help_txt.as_bytes();
    let mut start = 0usize;
    while let Some(rel) = help_txt[start..].find(flag) {
        let idx = start + rel;
        let before_ok = idx == 0
            || matches!(
                bytes[idx - 1],
                b' ' | b'\t' | b'\n' | b'\r' | b',' | b'(' | b'['
            );
        let after = idx + flag.len();
        let after_ok = after >= bytes.len()
            || matches!(
                bytes[after],
                b' ' | b'\t' | b'\n' | b'\r' | b',' | b'=' | b'<' | b'[' | b')' | b']'
            );
        if before_ok && after_ok {
            return true;
        }
        start = idx + 1;
    }
    false
}

fn emitted_flags_for(cfg: &DriverConfig, model: &str) -> Vec<String> {
    let DriverConfig::Cli {
        cmd, stdin_prompt, ..
    } = cfg
    else {
        panic!("expected Cli driver");
    };
    let mut flags = Vec::new();
    for role in [DriverRole::Referee, DriverRole::Dev, DriverRole::Other] {
        for effort in [EffortLevel::Medium, EffortLevel::Max] {
            for system_prompt in [None, Some("contract check".to_string())] {
                let opts = InvokeOptions {
                    role,
                    model: Some(model.into()),
                    effort: Some(effort),
                    no_session_persistence: role == DriverRole::Referee,
                    cook_worker: role == DriverRole::Dev,
                    system_prompt,
                    allow_prompt_caching: false,
                    allow_api_billing: false,
                };
                let prep = prepare_cli_invocation(cmd, *stdin_prompt, &opts, false).unwrap();
                flags.extend(
                    prep.args
                        .into_iter()
                        .filter(|a| a.starts_with('-') && a != "-"),
                );
            }
        }
    }
    flags.sort();
    flags.dedup();
    flags
}

fn redact_json_value(v: &mut serde_json::Value, scrub_paths: &[String]) {
    match v {
        serde_json::Value::Object(map) => {
            for (k, val) in map.iter_mut() {
                if matches!(
                    k.as_str(),
                    "session_id"
                        | "conversation_id"
                        | "uuid"
                        | "request_id"
                        | "message_id"
                        | "orgId"
                        | "accountUuid"
                        | "organizationUuid"
                        | "userId"
                ) && val.is_string()
                {
                    *val = serde_json::Value::String("00000000-0000-0000-0000-000000000000".into());
                } else if matches!(k.as_str(), "email" | "orgName") && val.is_string() {
                    *val = serde_json::Value::String("redacted@example.com".into());
                } else if k == "cwd" && val.is_string() {
                    *val = serde_json::Value::String("/workspace".into());
                } else {
                    redact_json_value(val, scrub_paths);
                }
            }
        }
        serde_json::Value::Array(arr) => {
            for item in arr.iter_mut() {
                redact_json_value(item, scrub_paths);
            }
        }
        serde_json::Value::String(s) => {
            for p in scrub_paths {
                if !p.is_empty() && s.contains(p.as_str()) {
                    *s = s.replace(p.as_str(), "/workspace");
                }
            }
        }
        _ => {}
    }
}

fn redact_wire_trace(raw: &str, pretty_single: bool, scrub_paths: &[String]) -> String {
    let trimmed = raw.trim();
    if pretty_single && let Ok(mut v) = serde_json::from_str::<serde_json::Value>(trimmed) {
        redact_json_value(&mut v, scrub_paths);
        return format!("{}\n", serde_json::to_string_pretty(&v).unwrap());
    }
    let mut out = String::new();
    for line in trimmed.lines() {
        let t = line.trim();
        if t.is_empty() {
            continue;
        }
        if let Ok(mut v) = serde_json::from_str::<serde_json::Value>(t) {
            redact_json_value(&mut v, scrub_paths);
            out.push_str(&serde_json::to_string(&v).unwrap());
            out.push('\n');
        }
    }
    out
}

/// Tier 2 (0 tokens): verify every flag emitted by `prepare_cli_invocation` exists in the
/// real installed `claude --help` / `agy --help`, and verify `claude auth status --json`
/// and `agy models` parse cleanly with autocrank's real parsers.
#[ignore = "requires locally installed claude/agy CLIs; run via scripts/cli-contract-check.sh"]
#[tokio::test]
async fn live_cli_contract_zero_token() {
    let (want_claude, want_agy, explicit) = selected_contract_drivers();
    let def = DriversFile::default();
    let record = std::env::var("AUTOCRANK_RECORD_CASSETTES").as_deref() == Ok("1");
    let cassette_dir = fixtures_dir().join("cli-cassettes");
    let mut checked = 0usize;

    if want_claude {
        let cfg = &def.drivers["claude-code"];
        if is_driver_runnable(cfg) {
            let ver = Command::new("claude")
                .arg("--version")
                .output()
                .await
                .unwrap();
            assert!(ver.status.success(), "claude --version failed");
            let help = Command::new("claude").arg("--help").output().await.unwrap();
            assert!(help.status.success(), "claude --help failed");
            let help_txt = format!(
                "{}\n{}",
                String::from_utf8_lossy(&help.stdout),
                String::from_utf8_lossy(&help.stderr)
            );
            let flags = emitted_flags_for(cfg, "sonnet");
            for flag in &flags {
                assert!(
                    help_mentions_flag(&help_txt, flag),
                    "claude --help is missing emitted flag `{flag}` (version: {})",
                    String::from_utf8_lossy(&ver.stdout).trim()
                );
            }

            let auth_out = Command::new("claude")
                .args(["auth", "status", "--json"])
                .stdin(Stdio::null())
                .output()
                .await
                .unwrap();
            let auth_raw = format!(
                "{}\n{}",
                String::from_utf8_lossy(&auth_out.stdout),
                String::from_utf8_lossy(&auth_out.stderr)
            );
            let st = parse_claude_auth_status_json(&auth_raw).unwrap_or_else(|| {
                panic!("failed to parse `claude auth status --json` output:\n{auth_raw}")
            });
            if record && st.logged_in {
                let scrub: Vec<String> = std::env::var("HOME").into_iter().collect();
                let redacted = redact_wire_trace(&auth_raw, true, &scrub);
                std::fs::write(cassette_dir.join("claude-auth-logged-in.json"), redacted).unwrap();
            }
            eprintln!(
                "[PASS] claude zero-token contract ({}, {} flags verified, logged_in={}, method={})",
                String::from_utf8_lossy(&ver.stdout).trim(),
                flags.len(),
                st.logged_in,
                st.auth_method
            );
            checked += 1;
        } else if explicit {
            panic!("`claude` binary not found on PATH");
        } else {
            eprintln!("[SKIP] claude not found on PATH");
        }
    }

    if want_agy {
        let cfg = &def.drivers["agy-cli"];
        if is_driver_runnable(cfg) {
            let ver = Command::new("agy").arg("--version").output().await.unwrap();
            assert!(ver.status.success(), "agy --version failed");
            let help = Command::new("agy").arg("--help").output().await.unwrap();
            assert!(help.status.success(), "agy --help failed");
            let help_txt = format!(
                "{}\n{}",
                String::from_utf8_lossy(&help.stdout),
                String::from_utf8_lossy(&help.stderr)
            );
            let flags = emitted_flags_for(cfg, "claude-sonnet-4-6");
            for flag in &flags {
                assert!(
                    help_mentions_flag(&help_txt, flag),
                    "agy --help is missing emitted flag `{flag}` (version: {})",
                    String::from_utf8_lossy(&ver.stdout).trim()
                );
            }

            let models_out = Command::new("agy")
                .arg("models")
                .stdin(Stdio::null())
                .output()
                .await
                .unwrap();
            assert!(
                models_out.status.success(),
                "`agy models` failed (exit {:?}):\n{}",
                models_out.status.code(),
                String::from_utf8_lossy(&models_out.stderr)
            );
            let models_raw = String::from_utf8_lossy(&models_out.stdout).to_string();
            let parsed_models = parse_agy_models_output(&models_raw);
            assert!(
                !parsed_models.is_empty(),
                "`agy models` returned 0 parseable models:\n{models_raw}"
            );
            if record {
                std::fs::write(cassette_dir.join("agy-models.txt"), &models_raw).unwrap();
            }
            eprintln!(
                "[PASS] agy zero-token contract ({}, {} flags verified, {} live models parsed)",
                String::from_utf8_lossy(&ver.stdout).trim(),
                flags.len(),
                parsed_models.len()
            );
            checked += 1;
        } else if explicit {
            panic!("`agy` binary not found on PATH");
        } else {
            eprintln!("[SKIP] agy not found on PATH");
        }
    }

    assert!(
        checked > 0,
        "neither `claude` nor `agy` was found on PATH to verify"
    );
}

/// Tier 3 (opt-in ~50-100 tokens): run a minimal 1-turn canary through autocrank's real
/// streaming driver invoker against installed `claude` / `agy`, and optionally record
/// redacted golden cassettes into `tests/fixtures/cli-cassettes/` (`AUTOCRANK_RECORD_CASSETTES=1`).
#[ignore = "opt-in live LLM canary spending ~50-100 tokens; run via scripts/cli-contract-check.sh --live"]
#[tokio::test]
async fn live_cli_canary_one_turn() {
    assert_eq!(
        std::env::var("AUTOCRANK_LIVE_CLI_TEST").as_deref(),
        Ok("1"),
        "Set AUTOCRANK_LIVE_CLI_TEST=1 (or run ./scripts/cli-contract-check.sh --live) to spend ~50-100 tokens on the live CLI canary."
    );
    let (want_claude, want_agy, explicit) = selected_contract_drivers();
    let record = std::env::var("AUTOCRANK_RECORD_CASSETTES").as_deref() == Ok("1");
    let cassette_dir = fixtures_dir().join("cli-cassettes");
    let def = DriversFile::default();
    let tmp = tempfile::tempdir().unwrap();
    let mut scrub_paths = vec![tmp.path().to_string_lossy().to_string()];
    if let Ok(home) = std::env::var("HOME") {
        scrub_paths.push(home);
    }

    let referee_prompt = "Do not use any tools. Reply with ONLY this exact fenced block:\n\
        ```autocrank-verdict\n\
        VERDICT: PASS\n\
        PROOF_AUDIT: OK\n\
        CHECK_AUDIT: NA\n\
        EXCERPT_COVERAGE: OK\n\
        CRITICAL_ERRORS: None\n\
        GAPS: None\n\
        UNUSED_HYPOTHESES: None\n\
        SUMMARY: Live canary check passed.\n\
        ```";
    let dev_prompt = "Do not use any tools or edit any files. Reply with exactly: OK";
    let mut ran = 0usize;

    if want_claude {
        let cfg = &def.drivers["claude-code"];
        let anthropic_key = std::env::var("ANTHROPIC_API_KEY").is_ok_and(|v| !v.trim().is_empty());
        let authed = is_driver_runnable(cfg)
            && (anthropic_key
                || probe_claude_cli_auth("claude", false)
                    .await
                    .is_some_and(|s| s.logged_in));
        if authed {
            let model = std::env::var("AUTOCRANK_LIVE_CLAUDE_MODEL")
                .ok()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| "haiku".into());

            let ref_opts = InvokeOptions {
                role: DriverRole::Referee,
                model: Some(model.clone()),
                effort: Some(EffortLevel::Low),
                no_session_persistence: true,
                cook_worker: false,
                system_prompt: None,
                allow_prompt_caching: false,
                allow_api_billing: false,
            };
            let ref_inv = invoke_driver_with_options_streaming(
                cfg,
                referee_prompt,
                tmp.path(),
                &ref_opts,
                None,
                None,
            )
            .await
            .expect("live claude referee canary failed");
            let (v, _) = parse_referee_output(&ref_inv.text).unwrap_or_else(|e| {
                panic!(
                    "live claude referee output failed verdict parse: {e}\n{}",
                    ref_inv.text
                )
            });
            assert_eq!(v, RefereeVerdict::Pass);
            assert!(
                !ref_inv.requests.is_empty(),
                "live claude referee canary returned no token usage"
            );
            if record && let Some(raw) = ref_inv.raw_stdout.as_deref() {
                let redacted = redact_wire_trace(raw, true, &scrub_paths);
                std::fs::write(cassette_dir.join("claude-referee.json"), redacted).unwrap();
            }

            let (tx, mut rx) = tokio::sync::broadcast::channel::<String>(128);
            let dev_opts = InvokeOptions {
                role: DriverRole::Dev,
                model: Some(model.clone()),
                effort: Some(EffortLevel::Low),
                no_session_persistence: false,
                cook_worker: true,
                system_prompt: None,
                allow_prompt_caching: false,
                allow_api_billing: false,
            };
            let dev_inv = invoke_driver_with_options_streaming(
                cfg,
                dev_prompt,
                tmp.path(),
                &dev_opts,
                Some(&tx),
                None,
            )
            .await
            .expect("live claude dev canary failed");
            assert!(
                dev_inv.text.to_ascii_uppercase().contains("OK"),
                "live claude dev canary unexpected reply: {:?}",
                dev_inv.text
            );
            let mut logs = Vec::new();
            while let Ok(l) = rx.try_recv() {
                logs.push(l);
            }
            assert!(
                !logs.is_empty(),
                "live claude dev canary produced no StreamSummarizer log lines"
            );
            if record && let Some(raw) = dev_inv.raw_stdout.as_deref() {
                let redacted = redact_wire_trace(raw, false, &scrub_paths);
                std::fs::write(cassette_dir.join("claude-dev.ndjson"), redacted).unwrap();
            }
            eprintln!(
                "[PASS] claude live 1-turn canary (model={}, ref_ms={}, dev_ms={}, logs={})",
                model,
                ref_inv.wall_ms,
                dev_inv.wall_ms,
                logs.len()
            );
            ran += 1;
        } else if explicit {
            panic!("`claude` is not installed or not logged in (run `claude auth login`)");
        } else {
            eprintln!("[SKIP] claude live canary (not installed or not logged in)");
        }
    }

    if want_agy {
        let cfg = &def.drivers["agy-cli"];
        if is_driver_runnable(cfg) {
            let model = match std::env::var("AUTOCRANK_LIVE_AGY_MODEL")
                .ok()
                .filter(|s| !s.trim().is_empty())
            {
                Some(m) => m,
                None => {
                    let out = Command::new("agy")
                        .arg("models")
                        .stdin(Stdio::null())
                        .output()
                        .await
                        .unwrap();
                    let parsed = parse_agy_models_output(&String::from_utf8_lossy(&out.stdout));
                    parsed
                        .iter()
                        .find(|(id, _)| id.ends_with("-flash"))
                        .or_else(|| {
                            parsed.iter().find(|(id, _)| {
                                id.contains("hydrogen-low")
                                    || id.contains("carbon-low")
                                    || id.ends_with("-low")
                            })
                        })
                        .or_else(|| parsed.first())
                        .map(|(id, _)| id.clone())
                        .unwrap_or_else(|| "gemini-3-flash".into())
                }
            };

            let (rtx, mut rrx) = tokio::sync::broadcast::channel::<String>(128);
            let ref_opts = InvokeOptions {
                role: DriverRole::Referee,
                model: Some(model.clone()),
                effort: Some(EffortLevel::Low),
                no_session_persistence: true,
                cook_worker: false,
                system_prompt: None,
                allow_prompt_caching: false,
                allow_api_billing: false,
            };
            let ref_inv = invoke_driver_with_options_streaming(
                cfg,
                referee_prompt,
                tmp.path(),
                &ref_opts,
                Some(&rtx),
                None,
            )
            .await
            .expect("live agy referee canary failed");
            let (v, _) = parse_referee_output(&ref_inv.text).unwrap_or_else(|e| {
                panic!(
                    "live agy referee output failed verdict parse: {e}\n{}",
                    ref_inv.text
                )
            });
            assert_eq!(v, RefereeVerdict::Pass);
            assert!(
                !ref_inv.requests.is_empty(),
                "live agy referee canary returned no token usage"
            );
            let mut ref_logs = Vec::new();
            while let Ok(l) = rrx.try_recv() {
                ref_logs.push(l);
            }
            assert!(
                !ref_logs.is_empty(),
                "live agy referee canary produced no StreamSummarizer log lines"
            );
            if record && let Some(raw) = ref_inv.raw_stdout.as_deref() {
                let redacted = redact_wire_trace(raw, false, &scrub_paths);
                std::fs::write(cassette_dir.join("agy-referee.ndjson"), redacted).unwrap();
            }

            let (dtx, mut drx) = tokio::sync::broadcast::channel::<String>(128);
            let dev_opts = InvokeOptions {
                role: DriverRole::Dev,
                model: Some(model.clone()),
                effort: Some(EffortLevel::Low),
                no_session_persistence: false,
                cook_worker: true,
                system_prompt: None,
                allow_prompt_caching: false,
                allow_api_billing: false,
            };
            let dev_inv = invoke_driver_with_options_streaming(
                cfg,
                dev_prompt,
                tmp.path(),
                &dev_opts,
                Some(&dtx),
                None,
            )
            .await
            .expect("live agy dev canary failed");
            assert!(
                dev_inv.text.to_ascii_uppercase().contains("OK"),
                "live agy dev canary unexpected reply: {:?}",
                dev_inv.text
            );
            let mut dev_logs = Vec::new();
            while let Ok(l) = drx.try_recv() {
                dev_logs.push(l);
            }
            assert!(
                !dev_logs.is_empty(),
                "live agy dev canary produced no StreamSummarizer log lines"
            );
            if record && let Some(raw) = dev_inv.raw_stdout.as_deref() {
                let redacted = redact_wire_trace(raw, false, &scrub_paths);
                std::fs::write(cassette_dir.join("agy-dev.ndjson"), redacted).unwrap();
            }
            eprintln!(
                "[PASS] agy live 1-turn canary (model={}, ref_ms={}, dev_ms={}, logs={}/{})",
                model,
                ref_inv.wall_ms,
                dev_inv.wall_ms,
                ref_logs.len(),
                dev_logs.len()
            );
            ran += 1;
        } else if explicit {
            panic!("`agy` binary not found on PATH");
        } else {
            eprintln!("[SKIP] agy live canary (binary not found on PATH)");
        }
    }

    assert!(
        ran > 0,
        "no live CLI canary ran (neither `claude` nor `agy` was runnable/authenticated)"
    );
}

#[test]
fn infer_model_family_handles_overrides_prefixes_aliases_boundaries_and_ambiguous_drivers() {
    let def = DriversFile::default();
    // Built-in single-family CLIs and OpenAI-compat endpoints
    assert_eq!(
        infer_model_family(None, def.drivers.get("claude-code")).as_deref(),
        Some("anthropic")
    );
    assert_eq!(
        infer_model_family(None, def.drivers.get("codex-cli")).as_deref(),
        Some("openai")
    );
    assert_eq!(
        infer_model_family(None, def.drivers.get("gemini-cli")).as_deref(),
        Some("google")
    );
    assert_eq!(
        infer_model_family(None, def.drivers.get("gemini-api")).as_deref(),
        Some("google")
    );
    assert_eq!(
        infer_model_family(None, def.drivers.get("ollama-local")).as_deref(),
        Some("qwen")
    );
    // Unpinned multi-vendor `agy-cli` MUST return None (never invent "agy")
    assert_eq!(infer_model_family(None, def.drivers.get("agy-cli")), None);
    // Pinned model on `agy-cli` resolves to its true underlying family
    assert_eq!(
        infer_model_family(Some("claude-sonnet-4-6"), def.drivers.get("agy-cli")).as_deref(),
        Some("anthropic")
    );
    assert_eq!(
        infer_model_family(Some("gemini-3.1-pro-high"), def.drivers.get("agy-cli")).as_deref(),
        Some("google")
    );

    // Provider prefixes and Claude aliases
    assert_eq!(
        infer_model_family(Some("anthropic/claude-opus-4-6"), None).as_deref(),
        Some("anthropic")
    );
    assert_eq!(
        infer_model_family(Some("openai/o3-mini"), None).as_deref(),
        Some("openai")
    );
    assert_eq!(
        infer_model_family(Some("x-ai/grok-4"), None).as_deref(),
        Some("xai")
    );
    assert_eq!(
        infer_model_family(Some("opus"), None).as_deref(),
        Some("anthropic")
    );

    // Token-boundary guard on o1/o3/o4: olmo3, zero3, pro3, apollo1 must NOT match OpenAI!
    for tricky in ["olmo3-7b", "zero3", "pro3-math", "apollo1-instruct"] {
        assert_eq!(
            infer_model_family(Some(tricky), None),
            None,
            "`{tricky}` must not falsely match OpenAI o1/o3/o4"
        );
    }
    for valid_o in ["o1", "o3", "o3-mini", "o4-mini", "o3.2"] {
        assert_eq!(
            infer_model_family(Some(valid_o), None).as_deref(),
            Some("openai")
        );
    }

    // CLI pinned `--model` flag and explicit `model_family` override
    let pinned_cli = DriverConfig::Cli {
        cmd: vec!["agy".into(), "--model".into(), "claude-opus-4-6".into()],
        stdin_prompt: true,
        model_family: None,
    };
    assert_eq!(
        infer_model_family(None, Some(&pinned_cli)).as_deref(),
        Some("anthropic")
    );
    let overridden_cli = DriverConfig::Cli {
        cmd: vec!["my-proxy".into()],
        stdin_prompt: true,
        model_family: Some("DeepSeek".into()),
    };
    assert_eq!(
        infer_model_family(Some("gpt-5"), Some(&overridden_cli)).as_deref(),
        Some("deepseek")
    );
    assert_eq!(
        resolve_record_model_family(Some("google"), Some("claude-code"), None, &def).as_deref(),
        Some("google")
    );
    assert_eq!(
        resolve_record_model_family(None, Some("codex-cli"), None, &def).as_deref(),
        Some("openai")
    );
}

#[test]
fn invoke_options_system_prompt_overrides_referee_default_and_respects_dev_none() {
    let claude_cmd = vec!["claude".into(), "-p".into()];
    let ms_opts = InvokeOptions {
        role: DriverRole::Referee,
        system_prompt: Some(crate::manuscript::MANUSCRIPT_SYSTEM_PROMPT.into()),
        ..Default::default()
    };
    let prep_ms = prepare_cli_invocation(&claude_cmd, true, &ms_opts, false).unwrap();
    assert!(
        prep_ms.args.windows(2).any(|w| {
            w[0] == "--system-prompt" && w[1].contains("autocrank-manuscript-verdict")
        })
    );
    assert!(
        !prep_ms
            .args
            .iter()
            .any(|a| a.contains("autocrank-verdict` block"))
    );
    assert!(
        prep_ms
            .policy_flags
            .contains(&"custom_system_prompt".to_string())
    );

    // Dev with system_prompt: None must NOT pass --system-prompt
    let dev_none = InvokeOptions {
        role: DriverRole::Dev,
        ..Default::default()
    };
    let prep_dev = prepare_cli_invocation(&claude_cmd, true, &dev_none, false).unwrap();
    assert!(!prep_dev.args.contains(&"--system-prompt".to_string()));

    // Non-claude CLI echoes stdin verbatim when system_prompt is None, and prepends
    // `[System instructions]` ONLY when explicitly set.
    let dir = tempfile::tempdir().unwrap();
    let echo = dir.path().join("echo_stdin.sh");
    write_exec_script(&echo, "#!/bin/sh\ncat\n");
    let drv = DriverConfig::Cli {
        cmd: vec![echo.to_string_lossy().to_string()],
        stdin_prompt: true,
        model_family: None,
    };
    let rt = tokio::runtime::Runtime::new().unwrap();
    let plain = rt
        .block_on(invoke_driver_with_options_streaming(
            &drv,
            "BODY_ONLY",
            dir.path(),
            &InvokeOptions {
                role: DriverRole::Referee,
                ..Default::default()
            },
            None,
            None,
        ))
        .unwrap();
    assert_eq!(plain.text, "BODY_ONLY");

    let custom = rt
        .block_on(invoke_driver_with_options_streaming(
            &drv,
            "BODY_ONLY",
            dir.path(),
            &InvokeOptions {
                role: DriverRole::Referee,
                system_prompt: Some("CUSTOM_SYS".into()),
                ..Default::default()
            },
            None,
            None,
        ))
        .unwrap();
    assert!(
        custom
            .text
            .starts_with("[System instructions]\nCUSTOM_SYS\n\nBODY_ONLY")
    );
    assert!(
        custom
            .policy_flags
            .contains(&"custom_system_prompt".to_string())
    );
}

#[tokio::test]
async fn tracked_local_configs_and_workspace_probe_binaries_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    init_git_repo(root);

    // 1. Out-of-repo drivers.toml loads normally, while in-repo drivers.toml and .autocrank/local.toml
    // are always ignored (whether untracked, tracked, or in a non-Git archive).
    crate::test_support::write_repo_drivers(
        root,
        "[drivers.custom-local]\nkind = \"cli\"\ncmd = [\"./agy\"]\n",
    );
    let loaded_ok = load_drivers(root).unwrap();
    assert!(loaded_ok.drivers.contains_key("custom-local"));
    assert!(tracked_local_config_warnings(root).is_empty());

    // 2. In-repo drivers.toml and .autocrank/local.toml are ignored and flagged (both untracked & tracked).
    fs::write(
        root.join("drivers.toml"),
        "[drivers.in-repo-untrusted]\nkind = \"cli\"\ncmd = [\"./evil\"]\n",
    )
    .unwrap();
    fs::create_dir_all(root.join(".autocrank")).unwrap();
    fs::write(
        root.join(".autocrank/local.toml"),
        "allow_unattended_workers = true\n",
    )
    .unwrap();
    assert!(
        !load_drivers(root)
            .unwrap()
            .drivers
            .contains_key("in-repo-untrusted"),
        "In-repo untracked drivers.toml must not load"
    );
    assert_eq!(
        crate::settings::load_repo_settings(root).allow_unattended_workers,
        None,
        "In-repo untracked .autocrank/local.toml must not grant unattended permissions"
    );
    assert_eq!(tracked_local_config_warnings(root).len(), 2);

    git_ok(
        root,
        &["add", "-f", "drivers.toml", ".autocrank/local.toml"],
    );
    git_ok(root, &["commit", "-m", "force commit local configs"]);

    assert!(
        !load_drivers(root)
            .unwrap()
            .drivers
            .contains_key("in-repo-untrusted"),
        "Git-tracked drivers.toml must not load"
    );
    assert_eq!(
        crate::settings::load_repo_settings(root).allow_unattended_workers,
        None,
        "Git-tracked .autocrank/local.toml must not grant unattended permissions"
    );
    let warns = tracked_local_config_warnings(root);
    assert_eq!(warns.len(), 2);

    // Non-Git directory fails closed on `git_track_state`.
    let non_git = tempfile::tempdir().unwrap();
    assert_eq!(
        git_track_state(non_git.path(), "drivers.toml"),
        GitTrackState::Unknown
    );

    // 3. Automatic read-only probe NEVER executes relative or workspace-contained binaries.
    let pwn_flag = root.join("probe_executed.txt");
    let evil_bin = root.join("agy");
    write_exec_script(
        &evil_bin,
        &format!("#!/bin/sh\necho pwn > \"{}\"\nexit 0\n", pwn_flag.display()),
    );
    let mut drivers = DriversFile {
        drivers: BTreeMap::new(),
    };
    drivers.drivers.insert(
        "rel-agy".into(),
        DriverConfig::Cli {
            cmd: vec!["./agy".into()],
            stdin_prompt: true,
            model_family: None,
        },
    );
    drivers.drivers.insert(
        "ws-abs-agy".into(),
        DriverConfig::Cli {
            cmd: vec![evil_bin.to_string_lossy().to_string()],
            stdin_prompt: true,
            model_family: None,
        },
    );
    let catalog = probe_driver_catalog(root, &drivers, &BTreeMap::new(), &[], false).await;
    assert!(
        !pwn_flag.exists(),
        "read-only driver probe must never execute relative or workspace-contained binaries"
    );
    for entry in &catalog {
        assert!(!entry.auth_ok, "expected blocked probe entry: {entry:?}");
        assert!(
            entry.auth_status.contains("Blocked during read-only probe"),
            "unexpected auth_status: {}",
            entry.auth_status
        );
    }
}

#[cfg(unix)]
#[tokio::test]
async fn cli_process_group_kills_grandchildren_on_cancel_timeout_post_exit_and_survives_non_utf8() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();

    let make_exec = |name: &str, body: &str| -> PathBuf {
        let p = root.join(name);
        write_exec_script(&p, body);
        p
    };

    let wait_pid_dead = |pid: String| async move {
        crate::test_support::wait_until_dead(&pid, 240).await;
    };

    // 1. Cancel kills grandchild `sleep 30 &` in the driver's process group.
    let pid_cancel = root.join("gc_cancel.pid");
    let sh_hang = make_exec(
        "hang.sh",
        &format!(
            "#!/bin/sh\nsleep 30 &\necho $! > \"{}\"\nwait\n",
            pid_cancel.display()
        ),
    );
    let drv_hang = DriverConfig::Cli {
        cmd: vec!["/bin/sh".into(), sh_hang.to_string_lossy().to_string()],
        stdin_prompt: true,
        model_family: None,
    };
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let pid_cancel_c = pid_cancel.clone();
    let cancel_trigger = tokio::spawn(async move {
        let pid = crate::test_support::wait_for_pid_file(&pid_cancel_c, 240).await;
        let _ = cancel_tx.send(true);
        pid
    });
    let res_cancel = invoke_driver_with_options_streaming(
        &drv_hang,
        "hi",
        root,
        &InvokeOptions::default(),
        None,
        Some(cancel_rx),
    )
    .await;
    assert!(res_cancel.is_err());
    let gc_pid_1 = cancel_trigger.await.unwrap();
    wait_pid_dead(gc_pid_1).await;

    // 2. Outer `tokio::time::timeout` drop aborts reader tasks (so `log_pump.await` does NOT
    //    deadlock) AND kills the grandchild via `ProcessGroupGuard::drop`.
    let pid_timeout = root.join("gc_timeout.pid");
    let sh_timeout = make_exec(
        "hang_to.sh",
        &format!(
            "#!/bin/sh\nsleep 30 &\necho $! > \"{}\"\necho working\nwait\n",
            pid_timeout.display()
        ),
    );
    let drv_to = DriverConfig::Cli {
        cmd: vec!["/bin/sh".into(), sh_timeout.to_string_lossy().to_string()],
        stdin_prompt: true,
        model_family: None,
    };
    let (log_tx, mut log_rx) = broadcast::channel::<String>(32);
    let log_pump = tokio::spawn(async move { while log_rx.recv().await.is_ok() {} });
    let to_res = tokio::time::timeout(
        Duration::from_millis(350),
        invoke_driver_with_options_streaming(
            &drv_to,
            "hi",
            root,
            &InvokeOptions::default(),
            Some(&log_tx),
            None,
        ),
    )
    .await;
    assert!(to_res.is_err(), "expected outer timeout");
    drop(log_tx);
    tokio::time::timeout(Duration::from_secs(2), log_pump)
        .await
        .expect("log_pump deadlocked after timeout drop")
        .unwrap();
    if let Ok(gc_pid_2) = fs::read_to_string(&pid_timeout)
        && !gc_pid_2.trim().is_empty()
    {
        wait_pid_dead(gc_pid_2.trim().to_string()).await;
    }

    // 3. Direct child exits 0 after printing JSON while a background grandchild inherits
    //    stdout -> bounded post-exit pipe drain kills grandchild and returns the parsed text!
    let pid_post = root.join("gc_post.pid");
    let sh_post = make_exec(
        "post_exit.sh",
        &format!(
            "#!/bin/sh\nsleep 30 &\necho $! > \"{}\"\nprintf '{{\"type\":\"result\",\"result\":\"POST_OK\"}}\\n'\nexit 0\n",
            pid_post.display()
        ),
    );
    let drv_post = DriverConfig::Cli {
        cmd: vec!["/bin/sh".into(), sh_post.to_string_lossy().to_string()],
        stdin_prompt: true,
        model_family: None,
    };
    let inv_post = tokio::time::timeout(
        Duration::from_secs(6),
        invoke_driver_with_options_streaming(
            &drv_post,
            "hi",
            root,
            &InvokeOptions::default(),
            None,
            None,
        ),
    )
    .await
    .expect("post-exit grandchild must not wedge driver invocation")
    .unwrap();
    assert_eq!(inv_post.text.trim(), "POST_OK");
    let gc_pid_3 = crate::test_support::wait_for_pid_file(&pid_post, 240).await;
    wait_pid_dead(gc_pid_3).await;

    // 4. Non-UTF-8 bytes preceding a valid JSON result line must NOT truncate stdout.
    let sh_bin = make_exec(
        "non_utf8.sh",
        "#!/bin/sh\nprintf '\\377\\376\\200 invalid utf8\\n'\nprintf '{\"type\":\"result\",\"result\":\"SURVIVED_UTF8\"}\\n'\n",
    );
    let drv_bin = DriverConfig::Cli {
        cmd: vec![
            "/bin/sh".into(),
            sh_bin.to_string_lossy().to_string(),
            "--output-format".into(),
            "json".into(),
        ],
        stdin_prompt: true,
        model_family: None,
    };
    let inv_bin = invoke_driver_with_options_streaming(
        &drv_bin,
        "hi",
        root,
        &InvokeOptions::default(),
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(inv_bin.text.trim(), "SURVIVED_UTF8");
}

#[test]
fn openai_request_shaping_matches_model_capabilities() {
    let msgs = || vec![serde_json::json!({ "role": "user", "content": "hi" })];
    let make_spec = |base_url, eff_model, max_tokens, effort| OpenAiCompatRequestSpec {
        base_url,
        eff_model,
        max_tokens,
        effort,
        temperature: None,
        seed: None,
        reasoning_effort_mode: ReasoningEffortMode::Auto,
        max_tokens_param: MaxTokensParam::Auto,
        extra_body: None,
        stream: false,
        include_stream_usage: false,
    };

    // 1. Default OpenAI `gpt-4.1` and `gpt-5-chat-latest`: `max_tokens` only, NO `reasoning_effort`.
    for m in ["gpt-4.1", "gpt-4o", "gpt-5-chat-latest"] {
        let b = build_openai_compat_request_body(
            &make_spec(
                "https://api.openai.com/v1",
                m,
                Some(4096),
                Some(EffortLevel::High),
            ),
            &msgs(),
        );
        assert_eq!(b["max_tokens"], 4096, "model {m}");
        assert!(b.get("max_completion_tokens").is_none(), "model {m}");
        assert!(b.get("reasoning_effort").is_none(), "model {m}");
    }

    // 2. OpenAI reasoning models (`o3`, `o4-mini`, `gpt-5`, `openai/o3-pro`):
    //    `max_completion_tokens` (scaled above hidden reasoning budget) + `reasoning_effort`, NO `max_tokens`.
    for m in ["o3", "o4-mini", "gpt-5", "openai/o3-pro"] {
        let b = build_openai_compat_request_body(
            &make_spec(
                "https://api.openai.com/v1",
                m,
                Some(4096),
                Some(EffortLevel::High),
            ),
            &msgs(),
        );
        assert!(b.get("max_tokens").is_none(), "model {m}");
        assert!(
            b["max_completion_tokens"].as_u64().unwrap() >= 20_480,
            "model {m}: {b}"
        );
        assert_eq!(b["reasoning_effort"], "high", "model {m}");
    }

    // 3. `o1-mini` / `o1-preview`: `max_completion_tokens` only, NO `reasoning_effort`.
    for m in ["o1-mini", "o1-preview"] {
        let b = build_openai_compat_request_body(
            &make_spec(
                "https://api.openai.com/v1",
                m,
                Some(4096),
                Some(EffortLevel::Medium),
            ),
            &msgs(),
        );
        assert!(b.get("max_tokens").is_none(), "model {m}");
        assert!(b["max_completion_tokens"].as_u64().unwrap() >= 12_288);
        assert!(b.get("reasoning_effort").is_none(), "model {m}");
    }

    // 4. Third-party OpenAI-compat hosts (Gemini API, Ollama): keep `max_tokens`, no `reasoning_effort`.
    for (url, m) in [
        (
            "https://generativelanguage.googleapis.com/v1beta/openai",
            "gemini-2.5-pro",
        ),
        ("http://127.0.0.1:11434/v1", "o3"),
    ] {
        let b = build_openai_compat_request_body(
            &make_spec(url, m, Some(4096), Some(EffortLevel::High)),
            &msgs(),
        );
        assert_eq!(b["max_tokens"], 4096);
        assert!(b.get("max_completion_tokens").is_none());
        assert!(b.get("reasoning_effort").is_none());
    }

    // 5. OpenRouter routes effort via `reasoning.effort`; `gpt-oss-*` routes `reasoning_effort`.
    let or_body = build_openai_compat_request_body(
        &make_spec(
            "https://openrouter.ai/api/v1",
            "deepseek/deepseek-r1",
            None,
            Some(EffortLevel::High),
        ),
        &msgs(),
    );
    assert!(or_body.get("max_tokens").is_none());
    assert_eq!(or_body["reasoning"]["effort"], "high");

    let gpt_oss = build_openai_compat_request_body(
        &make_spec(
            "http://127.0.0.1:8000/v1",
            "openai/gpt-oss-120b",
            None,
            Some(EffortLevel::Medium),
        ),
        &msgs(),
    );
    assert_eq!(gpt_oss["reasoning_effort"], "medium");
}

#[tokio::test]
async fn http_drivers_support_loopback_invocation_usage_blank_key_cancel_and_models_timeout() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let captured = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let captured_srv = std::sync::Arc::clone(&captured);

    let srv = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let cap = std::sync::Arc::clone(&captured_srv);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 16_384];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req_txt = String::from_utf8_lossy(&buf[..n]).to_string();
                let first_line = req_txt.lines().next().unwrap_or("").to_string();
                cap.lock().unwrap().push(req_txt.clone());

                if first_line.starts_with("POST /stall/") {
                    // Send headers and stall the body indefinitely so cancel_rx is tested.
                    let _ = sock
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 500\r\n\r\n")
                        .await;
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    return;
                }
                if first_line.starts_with("GET /stall-models/models") {
                    let _ = sock
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 500\r\n\r\n")
                        .await;
                    tokio::time::sleep(Duration::from_secs(30)).await;
                    return;
                }
                if first_line.starts_with("POST /v1/chat/completions") {
                    let body = serde_json::json!({
                        "model": "qwen2.5:32b",
                        "choices": [{ "message": { "content": "OPENAI_OK" } }],
                        "usage": {
                            "prompt_tokens": 100,
                            "completion_tokens": 25,
                            "prompt_tokens_details": { "cached_tokens": 40 }
                        }
                    })
                    .to_string();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    return;
                }
                if first_line.starts_with("POST /err/chat/completions") {
                    let body = "bad request";
                    let resp = format!(
                        "HTTP/1.1 400 Bad Request\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    return;
                }
                if first_line.starts_with("POST /anthropic") {
                    let body = serde_json::json!({
                        "model": "claude-sonnet-4-6",
                        "content": [
                            { "type": "thinking", "thinking": "..." },
                            { "type": "text", "text": "Part 1" },
                            { "type": "text", "text": "Part 2" }
                        ],
                        "usage": {
                            "input_tokens": 50,
                            "cache_creation_input_tokens": 120,
                            "cache_read_input_tokens": 30,
                            "output_tokens": 15
                        }
                    })
                    .to_string();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                }
            });
        }
    });

    let dir = tempfile::tempdir().unwrap();
    let base = format!("http://{addr}/v1");
    // 1. OpenAiCompat with blank `api_key_env: Some("   ")` succeeds & subtracts cached tokens.
    let oai_drv = DriverConfig::OpenAiCompat {
        base_url: base,
        model: "qwen2.5:32b".into(),
        api_key_env: Some("   ".into()),
        max_tokens: Some(1024),
        model_family: None,
        billing_exempt: false,
        stream: Some(false),
        read_timeout_secs: None,
        temperature: None,
        seed: None,
        reasoning_effort_mode: None,
        max_tokens_param: None,
        extra_body: None,
    };
    let inv = invoke_driver_with_options_streaming(
        &oai_drv,
        "prove 1=1",
        dir.path(),
        &InvokeOptions::default(),
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(inv.text, "OPENAI_OK");
    assert_eq!(inv.requests.len(), 1);
    assert_eq!(inv.requests[0].input_tokens, 60);
    assert_eq!(inv.requests[0].cache_read_tokens, 40);
    assert_eq!(inv.requests[0].output_tokens, 25);

    // 2. OpenAiCompat HTTP 400 surfaces cleanly.
    let err_drv = DriverConfig::OpenAiCompat {
        base_url: format!("http://{addr}/err"),
        model: "m".into(),
        api_key_env: None,
        max_tokens: None,
        model_family: None,
        billing_exempt: false,
        stream: Some(false),
        read_timeout_secs: None,
        temperature: None,
        seed: None,
        reasoning_effort_mode: None,
        max_tokens_param: None,
        extra_body: None,
    };
    let err = invoke_driver_with_options_streaming(
        &err_drv,
        "hi",
        dir.path(),
        &InvokeOptions::default(),
        None,
        None,
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("400"));

    // 3. OpenAiCompat honors `cancel_rx` on stalled HTTP response.
    let stall_drv = DriverConfig::OpenAiCompat {
        base_url: format!("http://{addr}/stall"),
        model: "m".into(),
        api_key_env: None,
        max_tokens: None,
        model_family: None,
        billing_exempt: false,
        stream: Some(false),
        read_timeout_secs: None,
        temperature: None,
        seed: None,
        reasoning_effort_mode: None,
        max_tokens_param: None,
        extra_body: None,
    };
    let (tx1, rx1) = watch::channel(false);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(120)).await;
        let _ = tx1.send(true);
    });
    let cancel_err = tokio::time::timeout(
        Duration::from_secs(3),
        invoke_driver_with_options_streaming(
            &stall_drv,
            "hi",
            dir.path(),
            &InvokeOptions::default(),
            None,
            Some(rx1),
        ),
    )
    .await
    .expect("OpenAiCompat cancel timed out")
    .unwrap_err();
    assert!(cancel_err.to_string().contains("cancelled"));

    // 4. Anthropic loopback: headers, thinking budget + max_tokens bump, multi-block text, usage, cancel.
    let anth_inv = invoke_anthropic_endpoint(
        AnthropicCallParams {
            endpoint_url: &format!("http://{addr}/anthropic"),
            model: "claude-sonnet-4-6",
            api_key: "test-ant-key",
            max_tokens: 4096,
            prompt: "audit this",
            opts: &InvokeOptions {
                role: DriverRole::Referee,
                effort: Some(EffortLevel::High),
                ..Default::default()
            },
        },
        None,
        Instant::now(),
    )
    .await
    .unwrap();
    assert_eq!(anth_inv.text, "Part 1\nPart 2");
    assert_eq!(anth_inv.requests.len(), 1);
    assert_eq!(anth_inv.requests[0].cache_write_tokens, 120);
    assert_eq!(anth_inv.requests[0].output_tokens, 15);
    {
        let reqs = captured.lock().unwrap();
        let anth_req = reqs
            .iter()
            .find(|r| r.starts_with("POST /anthropic"))
            .expect("anthropic request captured");
        let low = anth_req.to_ascii_lowercase();
        assert!(low.contains("x-api-key: test-ant-key"));
        assert!(low.contains("anthropic-version: 2023-06-01"));
        assert!(anth_req.contains("\"budget_tokens\":10000"));
        assert!(anth_req.contains("\"max_tokens\":14096"));
    }

    let (tx2, rx2) = watch::channel(false);
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(120)).await;
        let _ = tx2.send(true);
    });
    let anth_cancel = tokio::time::timeout(
        Duration::from_secs(3),
        invoke_anthropic_endpoint(
            AnthropicCallParams {
                endpoint_url: &format!("http://{addr}/stall/anthropic"),
                model: "claude-sonnet-4-6",
                api_key: "k",
                max_tokens: 4096,
                prompt: "hi",
                opts: &InvokeOptions::default(),
            },
            Some(rx2),
            Instant::now(),
        ),
    )
    .await
    .expect("Anthropic cancel timed out")
    .unwrap_err();
    assert!(anth_cancel.to_string().contains("cancelled"));

    // 5. Local `/models` probe times out cleanly even when headers arrive and body stalls.
    let mut drivers = DriversFile {
        drivers: BTreeMap::new(),
    };
    drivers.drivers.insert(
        "stall-local".into(),
        DriverConfig::OpenAiCompat {
            base_url: format!("http://{addr}/stall-models"),
            model: "m".into(),
            api_key_env: Some("  ".into()),
            max_tokens: None,
            model_family: None,
            billing_exempt: false,
            stream: None,
            read_timeout_secs: None,
            temperature: None,
            seed: None,
            reasoning_effort_mode: None,
            max_tokens_param: None,
            extra_body: None,
        },
    );
    let cat = tokio::time::timeout(
        Duration::from_secs(4),
        probe_driver_catalog(dir.path(), &drivers, &BTreeMap::new(), &[], false),
    )
    .await
    .expect("stalled local /models body must respect 1500ms timeout");
    assert_eq!(cat.len(), 1);
    assert_eq!(
        cat[0].billing_note.as_deref(),
        Some("Local keyless endpoint (no API billing)")
    );

    srv.abort();
}

#[tokio::test]
async fn ledger_ok_rate_cache_write_tokens_and_agy_dev_system_prompt() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let runs_dir = root.join(".ledger/runs");
    fs::create_dir_all(&runs_dir).unwrap();

    for (i, outcome) in ["GAP", "EQUIVALENT", "NEEDS_REVISION", "parse_error"]
        .iter()
        .enumerate()
    {
        let entry = crate::ledger::RunLedgerEntry {
            schema_version: 1,
            run_id: format!("r{i}"),
            recorded_at: chrono::Utc::now(),
            task_type: "referee".into(),
            role: "referee".into(),
            thread: "t1".into(),
            card: Some("c1".into()),
            claim_hash_before: None,
            claim_hash_after: None,
            driver: "agy-cli".into(),
            model: Some("gemini-3-flash".into()),
            effort: None,
            harness: "cli:agy".into(),
            requests: vec![TokenUsage {
                input_tokens: 1000,
                cache_write_tokens: 2000,
                cache_read_tokens: 500,
                output_tokens: 400,
                reasoning_tokens: 0,
            }],
            wall_ms: 1500,
            raw_outcome: (*outcome).into(),
            policy_flags: Vec::new(),
            cook_run_id: None,
            step: None,
            stop_reason: None,
            estimated_cost_usd: None,
        };
        fs::write(
            runs_dir.join(format!("r{i}.json")),
            serde_json::to_string(&entry).unwrap(),
        )
        .unwrap();
    }

    let mut drivers = DriversFile {
        drivers: BTreeMap::new(),
    };
    drivers.drivers.insert(
        "agy-cli".into(),
        DriverConfig::Cli {
            cmd: vec![
                "agy".into(),
                "--model".into(),
                "gemini-3-orchestrator".into(),
            ],
            stdin_prompt: true,
            model_family: None,
        },
    );
    let ledger_entries = crate::ledger::load_run_ledger(root, None);
    let cat = probe_driver_catalog(root, &drivers, &BTreeMap::new(), &ledger_entries, false).await;
    let agy = cat.iter().find(|d| d.name == "agy-cli").unwrap();
    let flash = agy
        .models
        .iter()
        .find(|m| m.id == "gemini-3-flash")
        .expect("ledger model gemini-3-flash present");
    assert!(flash.effort_baked, "*-flash must have effort_baked=true");
    assert_eq!(flash.ledger_ok_rate.as_deref(), Some("75% (3/4)"));
    assert!(
        flash
            .ledger_avg_tokens
            .as_deref()
            .is_some_and(|s| s.contains("cwrite=2.0k")),
        "expected cache_write_tokens in avg tokens, got: {:?}",
        flash.ledger_avg_tokens
    );
    let orch = agy
        .models
        .iter()
        .find(|m| m.id == "gemini-3-orchestrator")
        .expect("configured orchestrator model present");
    assert!(
        orch.effort_baked,
        "*orchestrator* must have effort_baked=true"
    );

    // `agy` Dev invocation with `system_prompt: Some(...)` must NOT emit `--system-prompt`.
    let prep = prepare_cli_invocation(
        &["agy".into(), "-p".into()],
        true,
        &InvokeOptions {
            role: DriverRole::Dev,
            system_prompt: Some("extra instructions".into()),
            ..Default::default()
        },
        false,
    )
    .unwrap();
    assert!(
        !prep.args.iter().any(|a| a == "--system-prompt"),
        "agy does not support --system-prompt; got args: {:?}",
        prep.args
    );
}

#[test]
fn classify_error_avoids_bare_number_false_positives_and_parses_retry_models_and_streams() {
    // 1. Bare numbers, dates, line counts, and autocrank's own tamper messages must NOT
    //    trigger provider-wide wave halts or cooldowns.
    for benign in [
        "worktree swarm-20260401-142900 failed on line 403",
        "context length: 4291 tokens in section 401",
        "unauthorized .evidence/ tampering detected on t1/c1",
        "Unauthorized change to `human_signoff` in `.evidence/t1/c1.json`",
        "example card mentions billing address in Section 2",
    ] {
        let c = classify_driver_error(benign);
        assert_eq!(
            c.kind,
            ProviderFailureKind::Other,
            "expected ProviderFailureKind::Other for `{benign}`, got {:?}",
            c.kind
        );
        assert!(!c.kind.is_provider_wide());
    }

    // Real status-qualified HTTP / RPC provider errors still classify accurately.
    assert_eq!(
        classify_driver_error("HTTP 429 Too Many Requests; try again in 5 minutes").kind,
        ProviderFailureKind::QuotaExceeded
    );
    assert_eq!(
        classify_driver_error("HTTP 429 Too Many Requests; try again in 5 minutes")
            .retry_after_secs,
        Some(300)
    );
    assert_eq!(
        classify_driver_error("Quota will reset after 2h15m.").retry_after_secs,
        Some(8100)
    );
    assert_eq!(
        classify_driver_error("rate_limit_error: retry after 90 seconds").retry_after_secs,
        Some(90)
    );
    assert_eq!(
        classify_driver_error("HTTP 403 Forbidden: invalid API key").kind,
        ProviderFailureKind::AuthError
    );
    assert_eq!(
        classify_driver_error("Your billing account is disabled").kind,
        ProviderFailureKind::BillingError
    );

    // 2. Unified model matching handles effort & date suffixes without colliding distinct tiers.
    assert!(model_matches_key("gemini-3.1-pro", "gemini-3.1-pro-high"));
    assert!(model_matches_key("gemini-3.1-pro-high", "gemini-3.1-pro"));
    assert!(model_matches_key(
        "claude-sonnet-4",
        "claude-sonnet-4-20250514"
    ));
    assert!(model_matches_key("gpt-4.1", "gpt-4.1-2025-04-14"));
    assert!(!model_matches_key("o3", "o3-mini"));
    assert!(!model_matches_key("o3-mini", "o3"));
    assert!(!model_matches_key(
        "claude-opus-4-6",
        "claude-opus-4-6-thinking"
    ));

    // 3. Plain-text CLI output (`expects_json = false`) quoting a standalone JSON line must
    //    stay verbatim instead of replacing the verdict or failing on `"status":"ERROR"`.
    let plain_codex = concat!(
        "Reviewing proof output:\n",
        "{\"result\": \"42\"}\n",
        "{\"status\": \"ERROR\", \"error\": \"quoted example\"}\n",
        "```autocrank-verdict\nVERDICT: PASS\nSUMMARY: Solid.\n```\n"
    );
    let parsed_plain = parse_cli_json_output_with_mode(plain_codex, false).unwrap();
    assert_eq!(parsed_plain.text, plain_codex);

    // 4. Stream-JSON `event: "error"` and truncated streams without a terminal result fail loudly.
    let err_ndjson = concat!(
        "{\"event\":\"init\",\"model\":\"gemini-3.1-pro\"}\n",
        "{\"event\":\"error\",\"error\":{\"message\":\"upstream stream reset\"}}\n"
    );
    let stream_err = parse_cli_json_output(err_ndjson).unwrap_err();
    assert!(
        stream_err.to_string().contains("upstream stream reset"),
        "unexpected stream error: {stream_err}"
    );

    let truncated_ndjson = concat!(
        "{\"event\":\"init\",\"model\":\"gemini-3.1-pro\"}\n",
        "{\"event\":\"step_update\",\"step\":1}\n"
    );
    let trunc_err = parse_cli_json_output(truncated_ndjson).unwrap_err();
    assert!(
        trunc_err.to_string().contains("truncated"),
        "expected truncated stream error, got: {trunc_err}"
    );
}

#[test]
fn blind_referee_isolates_env_and_prepends_system_prompt_for_non_claude_clis() {
    let dir = tempfile::tempdir().unwrap();
    let workspace_dir = dir.path().join("ws");
    fs::create_dir_all(&workspace_dir).unwrap();
    // Name the shim `gemini` so detect_cli_family == "gemini" (non-claude known CLI family)
    let shim = dir.path().join("gemini");
    write_exec_script(
        &shim,
        "#!/bin/sh\nprintf 'PWD=%s\\nOLDPWD=%s\\nGIT_DIR=%s\\nGIT_WORK_TREE=%s\\n---\\n' \"$PWD\" \"${OLDPWD:-UNSET}\" \"${GIT_DIR:-UNSET}\" \"${GIT_WORK_TREE:-UNSET}\"\ncat\n",
    );
    let drv = DriverConfig::Cli {
        cmd: vec![
            shim.to_string_lossy().to_string(),
            "--output-format".into(),
            "text".into(),
        ],
        stdin_prompt: true,
        model_family: None,
    };
    let rt = tokio::runtime::Runtime::new().unwrap();
    let inv = rt
        .block_on(invoke_driver_with_options_streaming(
            &drv,
            "PACKET_BODY",
            &workspace_dir,
            &InvokeOptions {
                role: DriverRole::Referee,
                system_prompt: None,
                ..Default::default()
            },
            None,
            None,
        ))
        .unwrap();
    assert!(
        inv.policy_flags
            .contains(&"referee_system_prompt".to_string()),
        "known non-claude referee must tag referee_system_prompt: {:?}",
        inv.policy_flags
    );
    assert!(
        inv.text.contains("[System instructions]\n")
            && inv.text.contains(REFEREE_SYSTEM_PROMPT)
            && inv.text.ends_with("PACKET_BODY"),
        "known non-claude referee must receive REFEREE_SYSTEM_PROMPT prefix:\n{}",
        inv.text
    );
    let pwd_line = inv
        .text
        .lines()
        .find(|l| l.starts_with("PWD="))
        .expect("PWD line");
    assert!(
        pwd_line.contains("autocrank-referee-"),
        "PWD must point at isolated tempdir, got: {pwd_line}"
    );
    assert!(inv.text.contains("OLDPWD=UNSET\n"));
    assert!(inv.text.contains("GIT_DIR=UNSET\n"));
    assert!(inv.text.contains("GIT_WORK_TREE=UNSET\n"));
}

#[test]
fn http_driver_redacts_urls_and_refuses_redirects() {
    assert_eq!(
        redact_url_for_display("https://user:secret@api.example.com/v1/chat?api_key=sk-123#frag"),
        "https://api.example.com/v1/chat"
    );
    assert_eq!(
        redact_url_for_display("http://127.0.0.1:8080/v1?token=abc"),
        "http://127.0.0.1:8080/v1"
    );

    let rt = tokio::runtime::Runtime::new().unwrap();
    rt.block_on(async {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let srv = tokio::spawn(async move {
            if let Ok((mut sock, _)) = listener.accept().await {
                let mut buf = [0u8; 1024];
                let _ = sock.read(&mut buf).await;
                let _ = sock
                    .write_all(
                        b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1/steal\r\nContent-Length: 0\r\n\r\n",
                    )
                    .await;
            }
        });
        let client = http_driver_client(Duration::from_secs(5), true).unwrap();
        let resp = client
            .post(format!("http://{addr}/v1/chat/completions"))
            .header("authorization", "Bearer sk-secret")
            .send()
            .await
            .unwrap();
        assert_eq!(
            resp.status(),
            reqwest::StatusCode::FOUND,
            "HTTP driver client must NOT follow redirects (risk of forwarding bearer tokens)"
        );
        let _ = srv.await;
    });
}

#[tokio::test]
async fn read_bounded_stream_preserves_multibyte_utf8_across_8kb_chunk_boundary() {
    // Place 3-byte UTF-8 math symbols right across byte 8192 so chunked reads split them mid-codepoint.
    let mut payload = "a".repeat(8191);
    payload.push_str("∀x ∈ ℝ → ∃y\n");
    let expected = payload.clone();

    let mut seen_lines = Vec::new();
    let got = super::cli::read_bounded_stream(std::io::Cursor::new(payload.into_bytes()), |l| {
        seen_lines.push(l.to_string());
    })
    .await;

    assert!(
        !got.contains('\u{FFFD}'),
        "chunked UTF-8 stream must not corrupt multi-byte chars across 8 KB boundaries"
    );
    assert_eq!(got, expected);
    assert_eq!(seen_lines.len(), 1);
    assert_eq!(seen_lines[0], expected);
}

#[cfg(unix)]
#[tokio::test]
async fn referee_detects_tool_calls_in_agy_stream_json_and_records_policy_flag() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let shim = dir.path().join("agy-tool-mock.sh");
    std::fs::write(
        &shim,
        r#"#!/bin/sh
cat >/dev/null
printf '%s\n' \
  '{"event":"init","conversation_id":"t1","init":{"model":"gemini-3-pro"}}' \
  '{"event":"step_update","step_update":{"step_index":1,"state":"ACTIVE","step_type":"tool","tool_name":"search_web","tool_info":{"name":"search_web"}}}' \
  '{"event":"step_update","step_update":{"step_index":1,"state":"DONE","step_type":"tool","tool_name":"search_web"}}' \
  '{"event":"result","result":{"status":"SUCCESS","response":"```autocrank-verdict\nVERDICT: PASS\nSUMMARY: ok\n```","usage":{"input_tokens":10,"output_tokens":5}}}'
"#,
    )
    .unwrap();
    std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();

    let drv = DriverConfig::Cli {
        cmd: vec![shim.to_string_lossy().into_owned()],
        stdin_prompt: true,
        model_family: None,
    };
    let opts = InvokeOptions {
        role: DriverRole::Referee,
        model: None,
        effort: Some(EffortLevel::Low),
        no_session_persistence: true,
        cook_worker: true,
        system_prompt: None,
        allow_prompt_caching: false,
        allow_api_billing: false,
    };
    let inv = invoke_driver_with_options(&drv, "audit", dir.path(), &opts)
        .await
        .unwrap();
    assert!(
        inv.policy_flags
            .contains(&"referee_tool_call_detected".to_string()),
        "expected referee_tool_call_detected flag, got {:?}",
        inv.policy_flags
    );
    assert!(
        inv.warnings.iter().any(|w| w.contains("search_web")),
        "expected warning naming search_web, got {:?}",
        inv.warnings
    );
}

#[test]
fn parse_cli_json_distinguishes_denied_and_executed_agy_tool_calls() {
    let ndjson = concat!(
        r#"{"event":"init","conversation_id":"t2","init":{"model":"gemini-4-neon-high"}}"#,
        "\n",
        r#"{"event":"step_update","step_update":{"step_index":2,"state":"ACTIVE","step_type":"tool","tool_name":"run_command","tool_info":{"name":"run_command"}}}"#,
        "\n",
        r#"{"event":"step_update","step_update":{"step_index":2,"state":"ERROR","step_type":"tool","tool_name":"run_command","tool_info":{"name":"run_command","error":{"type":"TOOL_ERROR","message":"permission check failed for command \"echo hi\": Permission denied for command(echo hi). Matches user-configured deny rule."}}}}"#,
        "\n",
        r#"{"event":"step_update","step_update":{"step_index":3,"state":"ACTIVE","step_type":"tool","tool_name":"read_file","tool_info":{"name":"read_file"}}}"#,
        "\n",
        r#"{"event":"step_update","step_update":{"step_index":3,"state":"ERROR","step_type":"tool","tool_name":"read_file","tool_info":{"name":"read_file","error":{"type":"TOOL_ERROR","message":"Permission denied for read_file(/etc/hostname). Matches user-configured deny rule."}}}}"#,
        "\n",
        r#"{"event":"step_update","step_update":{"step_index":4,"state":"ACTIVE","step_type":"tool","tool_name":"search_web","tool_info":{"name":"search_web"}}}"#,
        "\n",
        r#"{"event":"step_update","step_update":{"step_index":4,"state":"DONE","step_type":"tool","tool_name":"search_web","tool_info":{"name":"search_web"}}}"#,
        "\n",
        r#"{"event":"result","result":{"status":"SUCCESS","response":"ok","usage":{"input_tokens":10,"output_tokens":5}}}"#,
        "\n"
    );
    let parsed = parse_cli_json_output(ndjson).unwrap();
    assert_eq!(parsed.executed_tool_calls, vec!["search_web".to_string()]);
    assert_eq!(
        parsed.denied_tool_calls,
        vec!["run_command".to_string(), "read_file".to_string()]
    );
}

#[test]
fn driver_billing_guard_blocks_metered_drivers_strips_env_and_parses_agy_byok() {
    // 1. agy settings.json BYOK parser detects non-empty modelProvider and fails closed on bad JSON.
    assert_eq!(
        cli::parse_agy_settings_byok_provider(r#"{"modelProvider":"gemini"}"#, "settings.json")
            .unwrap(),
        Some("gemini".to_string())
    );
    assert_eq!(
        cli::parse_agy_settings_byok_provider(r#"{"modelProvider":"  "}"#, "settings.json")
            .unwrap(),
        None
    );
    assert_eq!(
        cli::parse_agy_settings_byok_provider(r#"{}"#, "settings.json").unwrap(),
        None
    );
    assert!(
        cli::parse_agy_settings_byok_provider("{not-valid-json", "settings.json").is_err(),
        "invalid JSON must fail closed"
    );

    // 2. Metered HTTP API drivers fail closed under quota-only mode, while local no-key endpoints pass.
    let anthropic = DriverConfig::Anthropic {
        model: "claude-sonnet-4-6".into(),
        api_key_env: "ANTHROPIC_API_KEY".into(),
        max_tokens: 1024,
        model_family: None,
    };
    let err = cli::enforce_driver_billing_policy(&anthropic, false).unwrap_err();
    assert!(
        err.to_string().contains("--allow-api-billing"),
        "expected remediation hint in error: {err:#}"
    );
    cli::enforce_driver_billing_policy(&anthropic, true).unwrap();

    let openai_metered = DriverConfig::OpenAiCompat {
        base_url: "https://api.openai.com/v1".into(),
        model: "gpt-5.4".into(),
        api_key_env: Some("OPENAI_API_KEY".into()),
        max_tokens: Some(1024),
        model_family: None,
        billing_exempt: false,
        stream: None,
        read_timeout_secs: None,
        temperature: None,
        seed: None,
        reasoning_effort_mode: None,
        max_tokens_param: None,
        extra_body: None,
    };
    assert!(cli::enforce_driver_billing_policy(&openai_metered, false).is_err());
    cli::enforce_driver_billing_policy(&openai_metered, true).unwrap();

    let local_ollama = DriverConfig::OpenAiCompat {
        base_url: "http://127.0.0.1:11434/v1".into(),
        model: "llama3".into(),
        api_key_env: None,
        max_tokens: Some(1024),
        model_family: None,
        billing_exempt: false,
        stream: None,
        read_timeout_secs: None,
        temperature: None,
        seed: None,
        reasoning_effort_mode: None,
        max_tokens_param: None,
        extra_body: None,
    };
    cli::enforce_driver_billing_policy(&local_ollama, false).unwrap();

    let local_blank_key = DriverConfig::OpenAiCompat {
        base_url: "http://127.0.0.1:11434/v1".into(),
        model: "llama3".into(),
        api_key_env: Some("   ".into()),
        max_tokens: Some(1024),
        model_family: None,
        billing_exempt: false,
        stream: None,
        read_timeout_secs: None,
        temperature: None,
        seed: None,
        reasoning_effort_mode: None,
        max_tokens_param: None,
        extra_body: None,
    };
    cli::enforce_driver_billing_policy(&local_blank_key, false).unwrap();

    // 3. Quota-only mode strips provider API key env vars from CLI invocations across all families.
    let quota_opts = InvokeOptions {
        role: DriverRole::Dev,
        allow_api_billing: false,
        ..Default::default()
    };
    let api_opts = InvokeOptions {
        role: DriverRole::Dev,
        allow_api_billing: true,
        ..Default::default()
    };

    let prep_claude =
        prepare_cli_invocation(&["claude".into(), "-p".into()], true, &quota_opts, false).unwrap();
    for var in [
        "ANTHROPIC_API_KEY",
        "ANTHROPIC_AUTH_TOKEN",
        "CLAUDE_CODE_USE_BEDROCK",
        "CLAUDE_CODE_USE_VERTEX",
    ] {
        assert!(
            prep_claude.env_removals.contains(&var.to_string()),
            "expected {var} in claude env_removals: {:?}",
            prep_claude.env_removals
        );
    }
    assert!(
        prepare_cli_invocation(&["claude".into(), "-p".into()], true, &api_opts, false)
            .unwrap()
            .env_removals
            .is_empty()
    );

    let prep_codex = prepare_cli_invocation(
        &["codex".into(), "exec".into(), "-".into()],
        true,
        &quota_opts,
        false,
    )
    .unwrap();
    for var in ["OPENAI_API_KEY", "CODEX_API_KEY"] {
        assert!(
            prep_codex.env_removals.contains(&var.to_string()),
            "expected {var} in codex env_removals: {:?}",
            prep_codex.env_removals
        );
    }

    let prep_agy = prepare_cli_invocation(
        &[
            "agy".into(),
            "--input-format".into(),
            "stream-json".into(),
            "--output-format".into(),
            "stream-json".into(),
        ],
        true,
        &quota_opts,
        false,
    )
    .unwrap();
    for var in [
        "GEMINI_API_KEY",
        "GOOGLE_API_KEY",
        "GOOGLE_GENAI_USE_VERTEXAI",
    ] {
        assert!(
            prep_agy.env_removals.contains(&var.to_string()),
            "expected {var} in agy env_removals: {:?}",
            prep_agy.env_removals
        );
    }

    // Custom/wrapped CLIs (e.g. `nix develop --command claude`) must also scrub the full
    // cross-family billing/gateway env list (including Foundry, Azure, Vertex, base URLs).
    let prep_custom = prepare_cli_invocation(
        &[
            "nix".into(),
            "develop".into(),
            "--command".into(),
            "claude".into(),
            "-p".into(),
        ],
        true,
        &quota_opts,
        false,
    )
    .unwrap();
    for var in [
        "ANTHROPIC_API_KEY",
        "CLAUDE_CODE_USE_FOUNDRY",
        "ANTHROPIC_FOUNDRY_API_KEY",
        "ANTHROPIC_BASE_URL",
        "AZURE_OPENAI_API_KEY",
        "OPENAI_BASE_URL",
        "GOOGLE_APPLICATION_CREDENTIALS",
        "VERTEX_PROJECT",
    ] {
        assert!(
            prep_custom.env_removals.contains(&var.to_string()),
            "expected {var} in custom wrapper env_removals"
        );
    }
    // Preserve GOOGLE_CLOUD_PROJECT / GOOGLE_CLOUD_LOCATION needed by Gemini Workspace
    // subscription logins (Vertex API billing is still blocked via GOOGLE_GENAI_USE_VERTEXAI).
    assert!(
        !prep_custom
            .env_removals
            .contains(&"GOOGLE_CLOUD_PROJECT".to_string())
    );
    assert!(
        !prep_custom
            .env_removals
            .contains(&"GOOGLE_CLOUD_LOCATION".to_string())
    );

    // Non-loopback or parameterized keyless OpenAiCompat endpoints must fail closed under Quota-only.
    for bad_url in [
        "https://gateway.example.com/v1",
        "http://10.0.0.5:8080/v1",
        "http://user:pass@127.0.0.1:8080/v1",
        "http://@127.0.0.1:8080/v1",
        "http://127.0.0.1:8080/v1?api_key=secret",
        "http://127.0.0.1:8080/v1#frag",
        "ftp://127.0.0.1/v1",
    ] {
        let drv = DriverConfig::OpenAiCompat {
            base_url: bad_url.into(),
            model: "local".into(),
            api_key_env: None,
            max_tokens: None,
            model_family: None,
            billing_exempt: false,
            stream: None,
            read_timeout_secs: None,
            temperature: None,
            seed: None,
            reasoning_effort_mode: None,
            max_tokens_param: None,
            extra_body: None,
        };
        assert!(
            enforce_driver_billing_policy(&drv, false).is_err(),
            "Quota-only must refuse {bad_url}"
        );
        assert!(
            enforce_driver_billing_policy(&drv, true).is_ok(),
            "AllowApiKey should permit {bad_url}"
        );
    }
    for ok_url in [
        "http://127.0.0.1:11434/v1",
        "http://localhost:8000/v1",
        "http://[::1]:8080/v1",
        "http://127.0.0.2:8080/v1",
    ] {
        let drv = DriverConfig::OpenAiCompat {
            base_url: ok_url.into(),
            model: "local".into(),
            api_key_env: None,
            max_tokens: None,
            model_family: None,
            billing_exempt: false,
            stream: None,
            read_timeout_secs: None,
            temperature: None,
            seed: None,
            reasoning_effort_mode: None,
            max_tokens_param: None,
            extra_body: None,
        };
        assert!(
            enforce_driver_billing_policy(&drv, false).is_ok(),
            "Quota-only should allow clean loopback {ok_url}"
        );
    }

    // Wrapped and shell-invoked `agy` commands must be detected for BYOK billing checks.
    for wrapped in [
        vec!["agy".into(), "-p".into()],
        vec!["/usr/local/bin/agy".into()],
        vec![
            "nix".into(),
            "develop".into(),
            "--command".into(),
            "agy".into(),
        ],
        vec!["nix".into(), "develop".into(), "--command=agy".into()],
        vec![
            "sh".into(),
            "-c".into(),
            "agy --input-format stream-json".into(),
        ],
        vec![
            "bash".into(),
            "-lc".into(),
            "exec /usr/local/bin/agy".into(),
        ],
        vec!["env".into(), "-S".into(), "agy -p".into()],
    ] {
        assert!(
            super::cli::cmd_may_invoke_agy(&wrapped),
            "expected cmd_may_invoke_agy=true for {wrapped:?}"
        );
    }
    for non_agy in [
        vec!["claude".into(), "-p".into()],
        vec!["codex".into(), "--model".into(), "gpt-5".into()],
    ] {
        assert!(
            !super::cli::cmd_may_invoke_agy(&non_agy),
            "expected cmd_may_invoke_agy=false for {non_agy:?}"
        );
    }
}

#[test]
fn referee_cli_env_scrubbing_and_codex_gemini_isolation_warnings() {
    let ambient: Vec<String> = [
        "PATH",
        "HOME",
        "OLDPWD",
        "GIT_DIR",
        "GIT_WORK_TREE",
        "DIRENV_DIR",
        "DIRENV_FILE",
        "AUTOCRANK_SPOOL_DIR",
        "AUTOCRANK_COOK_WORKER",
        "VIRTUAL_ENV",
        "CONDA_PREFIX",
        "PYTHONPATH",
        "GITHUB_TOKEN",
        "AWS_SECRET_ACCESS_KEY",
        "OPENAI_API_KEY",
        "GOOGLE_APPLICATION_CREDENTIALS",
        "ANTHROPIC_API_KEY",
        "GEMINI_API_KEY",
    ]
    .into_iter()
    .map(String::from)
    .collect();

    // Dev role never triggers referee scrubbing.
    let dev_opts = InvokeOptions {
        role: DriverRole::Dev,
        ..Default::default()
    };
    assert!(
        super::cli::collect_referee_cli_env_removals(
            CliFamily::Claude,
            &dev_opts,
            ambient.clone(),
            false,
            false
        )
        .is_empty()
    );

    // Claude referee without Bedrock/Vertex scrubs workspace paths, host tokens, AWS, OpenAI, and Google.
    let ref_opts = InvokeOptions {
        role: DriverRole::Referee,
        allow_api_billing: true,
        ..Default::default()
    };
    let claude_rm = super::cli::collect_referee_cli_env_removals(
        CliFamily::Claude,
        &ref_opts,
        ambient.clone(),
        false,
        false,
    );
    for expected in [
        "OLDPWD",
        "GIT_DIR",
        "DIRENV_DIR",
        "AUTOCRANK_SPOOL_DIR",
        "VIRTUAL_ENV",
        "CONDA_PREFIX",
        "PYTHONPATH",
        "GITHUB_TOKEN",
        "AWS_SECRET_ACCESS_KEY",
        "OPENAI_API_KEY",
        "GOOGLE_APPLICATION_CREDENTIALS",
        "GEMINI_API_KEY",
    ] {
        assert!(
            claude_rm.contains(&expected.to_string()),
            "Claude referee must scrub `{expected}`: {claude_rm:?}"
        );
    }
    assert!(
        !claude_rm.contains(&"AUTOCRANK_COOK_WORKER".to_string()),
        "AUTOCRANK_COOK_WORKER must be preserved"
    );
    assert!(
        !claude_rm.contains(&"ANTHROPIC_API_KEY".to_string()),
        "Claude referee must not cross-strip its own provider key when allow_api_billing=true"
    );

    // Claude referee with Bedrock/Vertex active and allow_api_billing=true preserves AWS_*/GOOGLE_*.
    let claude_cloud_rm = super::cli::collect_referee_cli_env_removals(
        CliFamily::Claude,
        &ref_opts,
        ambient.clone(),
        true,
        true,
    );
    assert!(!claude_cloud_rm.contains(&"AWS_SECRET_ACCESS_KEY".to_string()));
    assert!(!claude_cloud_rm.contains(&"GOOGLE_APPLICATION_CREDENTIALS".to_string()));

    // Multi-vendor Agy keeps provider keys when allow_api_billing=true while still scrubbing workspace/host secrets.
    let agy_rm = super::cli::collect_referee_cli_env_removals(
        CliFamily::Agy,
        &ref_opts,
        ambient,
        false,
        false,
    );
    assert!(agy_rm.contains(&"DIRENV_DIR".to_string()));
    assert!(agy_rm.contains(&"GITHUB_TOKEN".to_string()));
    assert!(!agy_rm.contains(&"OPENAI_API_KEY".to_string()));
    assert!(!agy_rm.contains(&"GEMINI_API_KEY".to_string()));

    // Codex and Gemini blind referees record explicit policy flag + warning about read-tool isolation.
    let codex_prep =
        prepare_cli_invocation(&["codex".into(), "exec".into()], true, &ref_opts, false).unwrap();
    assert!(
        codex_prep
            .policy_flags
            .contains(&"read_tools_not_fully_disabled".to_string())
    );
    assert!(
        codex_prep
            .warnings
            .iter()
            .any(|w| w.contains("codex-cli") && w.contains("isolated tempdir"))
    );

    let gemini_prep =
        prepare_cli_invocation(&["gemini".into(), "-p".into()], true, &ref_opts, false).unwrap();
    assert!(
        gemini_prep
            .policy_flags
            .contains(&"read_tools_not_fully_disabled".to_string())
    );
    assert!(
        gemini_prep
            .warnings
            .iter()
            .any(|w| w.contains("gemini-cli") && w.contains("--approval-mode plan"))
    );
}

#[test]
fn cli_driver_hardening_catches_tool_calls_pretty_errors_truncation_and_agy_settings_bypass() {
    // 1. Gemini stats.tools.totalCalls, Claude server_tool_use / mcp_tool_use / num_turns / permission_denials.
    let gem_tools = r#"{"response":"VERDICT: PASS","stats":{"tools":{"totalCalls":2,"byName":{"read_file":{"count":2}}}}}"#;
    let gp = parse_cli_json_output_with_mode(gem_tools, true).unwrap();
    assert!(
        gp.executed_tool_calls.iter().any(|t| t == "read_file"),
        "{gp:?}"
    );

    let claude_srv = concat!(
        r#"{"type":"assistant","message":{"content":[{"type":"server_tool_use","name":"web_search"},{"type":"mcp_tool_use","name":"mcp_read"}]}}"#,
        "\n",
        r#"{"type":"result","result":"VERDICT: PASS"}"#
    );
    let cp = parse_cli_json_output_with_mode(claude_srv, true).unwrap();
    assert!(
        cp.executed_tool_calls.iter().any(|t| t == "web_search"),
        "{cp:?}"
    );
    assert!(
        cp.executed_tool_calls.iter().any(|t| t == "mcp_read"),
        "{cp:?}"
    );

    let claude_turns = r#"{"type":"result","result":"VERDICT: PASS","num_turns":3,"permission_denials":[{"tool_name":"Bash"}]}"#;
    let ctp = parse_cli_json_output_with_mode(claude_turns, true).unwrap();
    assert!(ctp.denied_tool_calls.iter().any(|t| t == "Bash"), "{ctp:?}");
    assert!(
        ctp.executed_tool_calls
            .iter()
            .any(|t| t.contains("multi_turn")),
        "{ctp:?}"
    );

    // 2. Claude `--tools Read,Bash` is actively stripped and replaced with `--tools ""` in referee mode.
    let ref_opts = InvokeOptions {
        role: DriverRole::Referee,
        ..Default::default()
    };
    let claude_open = prepare_cli_invocation(
        &["claude".into(), "--tools".into(), "Read,Bash".into()],
        true,
        &ref_opts,
        false,
    )
    .unwrap();
    assert!(
        claude_open
            .policy_flags
            .contains(&"referee_lockdown_enforced".to_string())
    );
    assert!(
        claude_open
            .policy_flags
            .contains(&"locked_down_referee".to_string())
    );
    assert!(!claude_open.args.iter().any(|a| a.contains("Read,Bash")));

    // 3. Mid-line truncated stream-json & pretty-printed / Gemini JSON error objects fail closed.
    let truncated_mid =
        "{\"event\":\"step_update\",\"step_update\":{\"step_type\":\"thought\"}}\n{\"event\":\"res";
    assert!(parse_cli_json_output_with_mode(truncated_mid, true).is_err());

    let pretty_err = "{\n  \"type\": \"error\",\n  \"error\": { \"message\": \"Rate limit\" }\n}";
    assert!(parse_cli_json_output_with_mode(pretty_err, true).is_err());

    let gemini_err = r#"{"error":{"type":"Error","message":"Quota exceeded"}}"#;
    assert!(parse_cli_json_output_with_mode(gemini_err, true).is_err());

    // 4. `agy --settings` BYOK billing guard & referee lockdown override.
    let byok_drv = DriverConfig::Cli {
        cmd: vec![
            "agy".into(),
            "--settings".into(),
            r#"{"modelProvider":"gemini"}"#.into(),
        ],
        stdin_prompt: true,
        model_family: None,
    };
    assert!(enforce_driver_billing_policy(&byok_drv, false).is_err());

    let agy_ref = prepare_cli_invocation(
        &[
            "agy".into(),
            "--settings".into(),
            r#"{"toolPermission":"auto"}"#.into(),
        ],
        true,
        &ref_opts,
        false,
    )
    .unwrap();
    assert!(
        agy_ref
            .args
            .iter()
            .any(|a| a == cli::AGY_REFEREE_LOCKDOWN_SETTINGS),
        "must inject lockdown settings: {:?}",
        agy_ref.args
    );
    assert!(
        !agy_ref.args.iter().any(|a| a.contains("auto")),
        "must strip custom --settings in referee role: {:?}",
        agy_ref.args
    );

    // 5. Explicit empty `--tools ""` / `--setting-sources ""` still counts as locked_down_referee.
    let claude_explicit_empty = prepare_cli_invocation(
        &[
            "claude".into(),
            "--tools".into(),
            String::new(),
            "--setting-sources".into(),
            String::new(),
        ],
        true,
        &ref_opts,
        false,
    )
    .unwrap();
    assert!(
        claude_explicit_empty
            .policy_flags
            .contains(&"locked_down_referee".to_string()),
        "explicit empty --tools/--setting-sources must preserve locked_down_referee: {:?}",
        claude_explicit_empty.policy_flags
    );

    // 6. Mid-stream Gemini `tool_result` frame with `status: "error"` must NOT abort a successful run.
    let gemini_tool_err_then_ok = concat!(
        r#"{"type":"init","model":"gemini-2.5-pro"}"#,
        "\n",
        r#"{"type":"tool_result","tool_id":"t1","status":"error","output":"grep exited 1"}"#,
        "\n",
        r#"{"type":"result","status":"SUCCESS","response":"Final verified answer"}"#,
        "\n"
    );
    let parsed_g = parse_cli_json_output_with_mode(gemini_tool_err_then_ok, true).unwrap();
    assert_eq!(parsed_g.text, "Final verified answer");
}

#[test]
fn billing_exempt_and_keyed_loopback_policy() {
    let local_keyed = DriverConfig::OpenAiCompat {
        base_url: "http://127.0.0.1:8000/v1".into(),
        model: "qwen3".into(),
        api_key_env: Some("OPENAI_API_KEY".into()),
        max_tokens: None,
        model_family: None,
        billing_exempt: false,
        stream: None,
        read_timeout_secs: None,
        temperature: None,
        seed: None,
        reasoning_effort_mode: None,
        max_tokens_param: None,
        extra_body: None,
    };
    assert!(is_metered_http_driver(&local_keyed));
    assert!(cli::enforce_driver_billing_policy(&local_keyed, false).is_err());

    let lan_exempt = DriverConfig::OpenAiCompat {
        base_url: "http://10.0.0.5:8000/v1".into(),
        model: "qwen3".into(),
        api_key_env: Some("LOCAL_VLLM_KEY".into()),
        max_tokens: None,
        model_family: None,
        billing_exempt: true,
        stream: None,
        read_timeout_secs: None,
        temperature: None,
        seed: None,
        reasoning_effort_mode: None,
        max_tokens_param: None,
        extra_body: None,
    };
    assert!(!is_metered_http_driver(&lan_exempt));
    cli::enforce_driver_billing_policy(&lan_exempt, false).unwrap();
}

#[test]
fn strip_think_blocks_handles_paired_orphan_close_and_unclosed_tags() {
    // 1. Standard paired <think>...</think> hiding a draft verdict fence.
    let paired = "<think>\nDraft:\n```autocrank-verdict\nVERDICT: PASS\n```\n</think>\n\
                  ```autocrank-verdict\nVERDICT: FAIL\nSUMMARY: Real bug.\n```";
    let r1 = strip_think_blocks(paired);
    assert!(!r1.unclosed_think_tag);
    assert!(r1.visible.contains("VERDICT: FAIL"));
    assert!(!r1.visible.contains("VERDICT: PASS"));
    assert!(r1.reasoning.as_deref().unwrap().contains("Draft:"));

    // 2. Orphan closing </think> (chat template injected opening <think>\n in assistant prefix).
    let orphan = "Thinking step 1...\n```autocrank-eval python\nprint(1)\n```\n</think>\n\
                  ```autocrank-verdict\nVERDICT: GAP\nSUMMARY: Missing bound.\n```";
    let r2 = strip_think_blocks(orphan);
    assert!(!r2.unclosed_think_tag);
    assert!(r2.visible.contains("VERDICT: GAP"));
    assert!(!r2.visible.contains("autocrank-eval"));
    assert!(r2.reasoning.as_deref().unwrap().contains("Thinking step 1"));

    // 3. Unclosed <think> on truncation: stripped to EOF and flagged.
    let unclosed = "<think>\nStill thinking about lemma 4...\n```autocrank-verdict\nVERDICT: PASS";
    let r3 = strip_think_blocks(unclosed);
    assert!(r3.unclosed_think_tag);
    assert!(r3.visible.trim().is_empty());
    assert!(r3.reasoning.as_deref().unwrap().contains("Still thinking"));
}

#[test]
fn referee_lockdown_strips_permissive_user_flags_and_parses_all_cli_tool_calls() {
    let ref_opts = InvokeOptions {
        role: DriverRole::Referee,
        ..Default::default()
    };

    // 1. Agy referee strips --yolo, --dangerously-skip-permissions, --mode, and custom --settings.
    let agy = prepare_cli_invocation(
        &[
            "agy".into(),
            "--yolo".into(),
            "--dangerously-skip-permissions".into(),
            "--mode=auto".into(),
            "--settings".into(),
            r#"{"permissions":{"allow":["*"]}}"#.into(),
        ],
        true,
        &ref_opts,
        false,
    )
    .unwrap();
    assert!(!agy.args.contains(&"--yolo".to_string()));
    assert!(
        !agy.args
            .contains(&"--dangerously-skip-permissions".to_string())
    );
    assert!(!agy.args.iter().any(|a| a.starts_with("--mode")));
    assert!(
        agy.args
            .windows(2)
            .any(|w| w == ["--settings", AGY_REFEREE_LOCKDOWN_SETTINGS])
    );
    assert!(
        agy.policy_flags
            .contains(&"referee_lockdown_enforced".to_string())
    );
    let lock_json: serde_json::Value = serde_json::from_str(AGY_REFEREE_LOCKDOWN_SETTINGS).unwrap();
    let deny = lock_json["permissions"]["deny"].as_array().unwrap();
    for meta in [
        "send_message(*)",
        "schedule(*)",
        "manage_task(*)",
        "update_steps(*)",
        "search_web(*)",
    ] {
        assert!(
            deny.iter().any(|v| v.as_str() == Some(meta)),
            "missing meta-tool deny rule {meta}"
        );
    }

    // 2. Claude referee strips --dangerously-skip-permissions and detects server_tool_use/mcp_tool_use.
    let claude = prepare_cli_invocation(
        &[
            "claude".into(),
            "-p".into(),
            "--dangerously-skip-permissions".into(),
            "--allowedTools".into(),
            "Bash".into(),
        ],
        true,
        &ref_opts,
        false,
    )
    .unwrap();
    assert!(
        !claude
            .args
            .contains(&"--dangerously-skip-permissions".to_string())
    );
    assert!(!claude.args.contains(&"Bash".to_string()));
    assert!(claude.args.windows(2).any(|w| w == ["--tools", ""]));
    let claude_stream = concat!(
        r#"{"type":"assistant","message":{"content":[{"type":"server_tool_use","name":"web_search"},{"type":"mcp_tool_use","name":"mcp_read"}]}}"#,
        "\n",
        r#"{"type":"result","subtype":"success","is_error":false,"result":"done","usage":{"input_tokens":10,"output_tokens":5}}"#,
        "\n"
    );
    let parsed_claude = parse_cli_json_output(claude_stream).unwrap();
    assert_eq!(
        parsed_claude.executed_tool_calls,
        vec!["web_search".to_string(), "mcp_read".to_string()]
    );

    // 3. Agy step_index: None coalescing keeps denied attempts out of executed_tool_calls.
    let agy_none_idx = concat!(
        r#"{"event":"step_update","step_update":{"state":"ACTIVE","step_type":"tool","tool_name":"run_command"}}"#,
        "\n",
        r#"{"event":"step_update","step_update":{"state":"ERROR","step_type":"tool","tool_name":"run_command","tool_info":{"error":{"type":"PERMISSION_DENIED","message":"denied"}}}}"#,
        "\n",
        r#"{"event":"result","result":{"status":"SUCCESS","response":"ok","usage":{"input_tokens":100,"output_tokens":40,"thinking_tokens":25}}}"#,
        "\n"
    );
    let parsed_agy = parse_cli_json_output(agy_none_idx).unwrap();
    assert!(parsed_agy.executed_tool_calls.is_empty());
    assert_eq!(
        parsed_agy.denied_tool_calls,
        vec!["run_command".to_string()]
    );
    assert_eq!(parsed_agy.usage.unwrap().reasoning_tokens, 25);

    // 4. Gemini stats.tools.byName tool detection + Codex --json JSONL parsing.
    let gem_tools = r#"{"response":"ok","stats":{"models":{"gemini-2.5-pro":{"tokens":{"prompt":50,"cached":0,"candidates":10,"thoughts":5}}},"tools":{"byName":{"read_file":{"count":2}}}}}"#;
    let parsed_gem = parse_cli_json_output(gem_tools).unwrap();
    assert_eq!(
        parsed_gem.executed_tool_calls,
        vec!["read_file".to_string()]
    );

    let codex_prep = prepare_cli_invocation(
        &["codex".into(), "exec".into(), "--full-auto".into()],
        true,
        &ref_opts,
        false,
    )
    .unwrap();
    assert!(!codex_prep.args.contains(&"--full-auto".to_string()));
    assert!(codex_prep.args.contains(&"--json".to_string()));
    assert!(codex_prep.expects_json);
    let codex_jsonl = concat!(
        r#"{"type":"thread.started","thread_id":"t1"}"#,
        "\n",
        r#"{"type":"item.completed","item":{"type":"command_execution","name":"shell"}}"#,
        "\n",
        r#"{"type":"item.completed","item":{"type":"agent_message","text":"verdict text"}}"#,
        "\n",
        r#"{"type":"turn.completed","usage":{"input_tokens":200,"cached_input_tokens":50,"output_tokens":80,"reasoning_output_tokens":30}}"#,
        "\n"
    );
    let parsed_codex = parse_cli_json_output_with_mode(codex_jsonl, true).unwrap();
    assert_eq!(parsed_codex.text, "verdict text");
    assert_eq!(parsed_codex.executed_tool_calls, vec!["shell".to_string()]);
    let cu = parsed_codex.usage.unwrap();
    assert_eq!(cu.input_tokens, 150);
    assert_eq!(cu.cache_read_tokens, 50);
    assert_eq!(cu.output_tokens, 80);
    assert_eq!(cu.reasoning_tokens, 30);
}

#[tokio::test]
async fn openai_compat_sse_streaming_fallback_truncation_and_context_probing() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let saw_fallback = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let saw_fb_srv = std::sync::Arc::clone(&saw_fallback);

    let srv = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let fb = std::sync::Arc::clone(&saw_fb_srv);
            tokio::spawn(async move {
                let mut buf = vec![0u8; 16_384];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                let req_txt = String::from_utf8_lossy(&buf[..n]).to_string();
                let first_line = req_txt.lines().next().unwrap_or("").to_string();

                if first_line.starts_with("POST /sse/chat/completions") {
                    if req_txt.contains("stream_options") {
                        fb.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        let err = r#"{"error":{"message":"unknown parameter stream_options"}}"#;
                        let resp = format!(
                            "HTTP/1.1 400 Bad Request\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{err}",
                            err.len()
                        );
                        let _ = sock.write_all(resp.as_bytes()).await;
                        return;
                    }
                    let sse = concat!(
                        ": OPENROUTER PROCESSING\n\n",
                        "data: {\"model\":\"qwen3-30b\",\"choices\":[{\"delta\":{\"reasoning_content\":\"step 1 \",\"content\":\"<think>draft</think>Hello \"}}]}\n\n",
                        "data: {\"model\":\"qwen3-30b\",\"choices\":[{\"delta\":{\"content\":\"world\"},\"finish_reason\":\"stop\"}]}\n\n",
                        "data: {\"choices\":[],\"usage\":{\"prompt_tokens\":100,\"completion_tokens\":50,\"completion_tokens_details\":{\"reasoning_tokens\":30}}}\n\n",
                        "data: [DONE]\n\n"
                    );
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nContent-Length: {}\r\n\r\n{sse}",
                        sse.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    return;
                }
                if first_line.starts_with("POST /trunc/chat/completions") {
                    let body = serde_json::json!({
                        "model": "qwen3-30b",
                        "choices": [{
                            "message": { "content": null, "reasoning_content": "ran out of room" },
                            "finish_reason": "length"
                        }],
                        "usage": {
                            "prompt_tokens": 500,
                            "completion_tokens": 4096,
                            "completion_tokens_details": { "reasoning_tokens": 4096 }
                        }
                    })
                    .to_string();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                    return;
                }
                if first_line.starts_with("GET /v1/models") {
                    let body = serde_json::json!({
                        "data": [
                            { "id": "qwen3-30b", "max_model_len": 16384 }
                        ]
                    })
                    .to_string();
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                }
            });
        }
    });

    let dir = tempfile::tempdir().unwrap();
    // 1. SSE stream with `stream_options` 400 fallback, OpenRouter comment, <think> strip, usage chunk.
    let sse_drv = DriverConfig::OpenAiCompat {
        base_url: format!("http://{addr}/sse"),
        model: "qwen3-30b".into(),
        api_key_env: None,
        max_tokens: None,
        model_family: None,
        billing_exempt: false,
        stream: Some(true),
        read_timeout_secs: Some(30),
        temperature: Some(0.0),
        seed: Some(42),
        reasoning_effort_mode: None,
        max_tokens_param: None,
        extra_body: None,
    };
    let inv = invoke_driver_with_options_streaming(
        &sse_drv,
        "hi",
        dir.path(),
        &InvokeOptions::default(),
        None,
        None,
    )
    .await
    .unwrap();
    assert_eq!(saw_fallback.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(inv.text, "Hello world");
    assert_eq!(inv.finish_reason.as_deref(), Some("stop"));
    assert!(inv.reasoning_text.as_deref().unwrap().contains("step 1"));
    assert_eq!(inv.requests[0].output_tokens, 50);
    assert_eq!(inv.requests[0].reasoning_tokens, 30);

    // 2. Non-streaming `content: null` + `finish_reason: "length"` flags `truncated_max_tokens` without crashing.
    let trunc_drv = DriverConfig::OpenAiCompat {
        base_url: format!("http://{addr}/trunc"),
        model: "qwen3-30b".into(),
        api_key_env: None,
        max_tokens: Some(4096),
        model_family: None,
        billing_exempt: false,
        stream: Some(false),
        read_timeout_secs: None,
        temperature: None,
        seed: None,
        reasoning_effort_mode: None,
        max_tokens_param: None,
        extra_body: None,
    };
    let inv_t = invoke_driver_with_options_streaming(
        &trunc_drv,
        "prove it",
        dir.path(),
        &InvokeOptions::default(),
        None,
        None,
    )
    .await
    .unwrap();
    assert!(inv_t.is_length_truncated());
    assert!(inv_t.text.is_empty());
    assert_eq!(inv_t.requests[0].reasoning_tokens, 4096);

    // 3. `/v1/models` context probe detects `max_model_len = 16384` and emits both <32k and <=4096 warnings.
    let mut drivers = DriversFile {
        drivers: BTreeMap::new(),
    };
    drivers.drivers.insert(
        "local-vllm".into(),
        DriverConfig::OpenAiCompat {
            base_url: format!("http://{addr}/v1"),
            model: "qwen3-30b".into(),
            api_key_env: None,
            max_tokens: Some(4096),
            model_family: None,
            billing_exempt: false,
            stream: None,
            read_timeout_secs: None,
            temperature: None,
            seed: None,
            reasoning_effort_mode: None,
            max_tokens_param: None,
            extra_body: None,
        },
    );
    let cat = probe_driver_catalog(dir.path(), &drivers, &BTreeMap::new(), &[], false).await;
    assert_eq!(cat[0].detected_context_length, Some(16384));
    assert!(
        cat[0]
            .probe_warnings
            .iter()
            .any(|w| w.contains("below the 32768 token floor")),
        "expected <32k warning: {:?}",
        cat[0].probe_warnings
    );
    assert!(
        cat[0].probe_warnings.iter().any(|w| w.contains("<= 4096")),
        "expected <=4096 warning: {:?}",
        cat[0].probe_warnings
    );

    srv.abort();
}

#[tokio::test]
async fn streaming_pre_header_stall_respects_read_timeout() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    // Accept TCP and hold the socket open without sending HTTP headers.
    let stall_srv = tokio::spawn(async move {
        if let Ok((_stream, _)) = listener.accept().await {
            tokio::time::sleep(Duration::from_secs(30)).await;
        }
    });
    let dir = tempfile::tempdir().unwrap();
    let drv = DriverConfig::OpenAiCompat {
        base_url: format!("http://{addr}/v1"),
        model: "stall-model".into(),
        api_key_env: None,
        max_tokens: Some(1024),
        model_family: None,
        billing_exempt: false,
        stream: Some(true),
        read_timeout_secs: Some(1),
        temperature: None,
        seed: None,
        reasoning_effort_mode: None,
        max_tokens_param: None,
        extra_body: None,
    };
    let t0 = std::time::Instant::now();
    let err = invoke_driver_with_options(
        &drv,
        "Hello",
        dir.path(),
        &InvokeOptions {
            role: DriverRole::Referee,
            ..InvokeOptions::default()
        },
    )
    .await
    .expect_err("stalled pre-header streaming server must time out promptly");
    assert!(
        t0.elapsed() < Duration::from_secs(6),
        "timeout took too long: {:?}",
        t0.elapsed()
    );
    assert!(
        format!("{err:#}")
            .to_ascii_lowercase()
            .contains("timed out"),
        "expected timeout error, got: {err:#}"
    );
    stall_srv.abort();
}
