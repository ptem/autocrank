use crate::cli::resolve_root;
use crate::cli::telemetry::{CLI_JSON_SCHEMA_VERSION, wrap_json_command_result};
use crate::drivers::{
    CliFamily, DriverConfig, detect_cli_family, load_drivers, load_drivers_optional_ws,
    probe_driver_catalog_optional_ws,
};
use crate::settings::ENV_TOOL_SPECS;
use crate::workspace::{Workspace, detect_default_drivers, find_executable};
use anyhow::Result;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

const DOCTOR_CLIS: &[(&str, &str)] = &[
    ("claude", "claude-code"),
    ("codex", "codex-cli"),
    ("agy", "agy-cli"),
    ("gemini", "gemini-cli"),
    ("ollama", "ollama-local"),
];

pub(crate) fn format_doctor_install_hints(
    missing: &BTreeSet<&str>,
    is_macos: bool,
    has_nix_flake: bool,
) -> Vec<String> {
    if missing.is_empty() {
        return Vec::new();
    }
    if has_nix_flake {
        return vec![
            "Nix flake detected: add optional tools to `tools = [ ... ]` in `flake.nix`, then run `direnv allow` or `nix develop`."
                .to_string(),
        ];
    }
    let mut hints = Vec::new();
    if missing.contains("git") {
        hints.push(if is_macos {
            "Git (required):             xcode-select --install   # or: brew install git".into()
        } else {
            "Git (required):             sudo apt install git".into()
        });
    }
    if missing.contains("pdftotext") || missing.contains("pdftoppm") {
        hints.push(if is_macos {
            "PDF search/render (rec.):   brew install poppler".into()
        } else {
            "PDF search/render (rec.):   sudo apt install poppler-utils   # dnf: poppler-utils | pacman: poppler".into()
        });
    }
    if missing.contains("python3") {
        hints.push(if is_macos {
            "Python checks (optional):   brew install python".into()
        } else {
            "Python checks (optional):   sudo apt install python3".into()
        });
    }
    if missing.contains("lean") || missing.contains("lake") || missing.contains("leanchecker") {
        hints.push(if is_macos {
            "Lean 4 (optional):          brew install elan-init   # or: curl https://elan.lean-lang.org/elan-init.sh -sSf | sh".into()
        } else {
            "Lean 4 (optional):          curl https://elan.lean-lang.org/elan-init.sh -sSf | sh".into()
        });
    }
    if missing.contains("gp") {
        hints.push(if is_macos {
            "PARI/GP (optional):         brew install pari".into()
        } else {
            "PARI/GP (optional):         sudo apt install pari-gp".into()
        });
    }
    if missing.contains("sage") {
        hints.push(if is_macos {
            "SageMath (optional):        brew install --cask sage".into()
        } else {
            "SageMath (optional):        conda create -n sage -c conda-forge sage   # (not in Ubuntu 24.04 apt; or use Nix)".into()
        });
    }
    if missing.contains("pdflatex") {
        hints.push(if is_macos {
            "LaTeX PDFs (optional):      brew install --cask basictex".into()
        } else {
            "LaTeX PDFs (optional):      sudo apt install texlive-latex-base".into()
        });
    }
    if missing.contains("typst") {
        hints.push(if is_macos {
            "Typst PDFs (optional):      brew install typst".into()
        } else {
            "Typst PDFs (optional):      snap install typst   # or: cargo install --locked typst-cli".into()
        });
    }
    hints
}

fn print_workspace_driver_checks(root: &std::path::Path, ws: &Workspace, rec_ref: &str) -> bool {
    println!("\nWorkspace `{}` ({}):", ws.config.name, root.display());
    match load_drivers(root) {
        Err(e) => println!("  [error]   drivers config failed to load: {e}"),
        Ok(drivers) => {
            let eff = crate::settings::load_effective_settings(ws);
            let allow_api_billing = eff.effective_allow_api_billing(false);
            let billing_scope = if crate::settings::load_repo_settings(root)
                .driver_billing
                .is_some()
            {
                "repo override"
            } else if crate::settings::load_global_settings()
                .driver_billing
                .is_some()
            {
                "global setting"
            } else {
                "default"
            };
            println!(
                "  [info]    effective runner billing = `{}` ({}{})",
                eff.driver_billing.as_str(),
                billing_scope,
                if crate::settings::allow_api_billing_env() {
                    "; overridden by AUTOCRANK_ALLOW_API_BILLING"
                } else {
                    ""
                }
            );
            for (role, drv_opt) in [
                ("default_dev_driver", eff.default_dev_driver.as_deref()),
                (
                    "default_referee_driver",
                    eff.default_referee_driver.as_deref(),
                ),
            ] {
                let Some(name) = drv_opt else {
                    println!("  [warn]    {role} is unset");
                    continue;
                };
                match drivers.drivers.get(name) {
                    None => println!("  [error]   {role} = `{name}` not found in drivers.toml"),
                    Some(DriverConfig::Cli { cmd, .. }) => {
                        let bin = cmd.first().map_or("", |s| s.as_str());
                        if find_executable(bin).is_some() || std::path::Path::new(bin).is_file() {
                            println!("  [ok]      {role} = `{name}` (CLI `{bin}` found)");
                            if detect_cli_family(bin) == CliFamily::Claude
                                && std::env::var("ANTHROPIC_API_KEY")
                                    .is_ok_and(|v| !v.trim().is_empty())
                            {
                                if allow_api_billing {
                                    println!(
                                        "  [warn]    ANTHROPIC_API_KEY is set in this shell: `{bin}` will bill API credits instead of Claude Pro/Max subscription OAuth"
                                    );
                                } else {
                                    println!(
                                        "  [info]    ANTHROPIC_API_KEY is set in this shell, but Quota-only mode strips it before launching `{bin}`"
                                    );
                                }
                            }
                        } else {
                            println!(
                                "  [warn]    {role} = `{name}` requires CLI `{bin}`, which is not in PATH"
                            );
                        }
                    }
                    Some(DriverConfig::Anthropic { api_key_env, .. }) => {
                        let set = std::env::var(api_key_env).is_ok_and(|v| !v.trim().is_empty());
                        if set && !allow_api_billing {
                            println!(
                                "  [warn]    {role} = `{name}` ({api_key_env} set, but blocked by Subscriptions-only API billing guard; pass --allow-api-billing or switch Settings -> Drivers & Sync -> API billing guard)"
                            );
                        } else if set {
                            println!("  [ok]      {role} = `{name}` ({api_key_env} set)");
                        } else if rec_ref != name {
                            println!(
                                "  [warn]    {role} = `{name}` needs `{api_key_env}` (unset; consider setting `{rec_ref}` in project.toml)"
                            );
                        } else {
                            println!(
                                "  [warn]    {role} = `{name}` needs `{api_key_env}` (unset; export it or install a subscription CLI like claude/codex/gemini)"
                            );
                        }
                    }
                    Some(
                        drv_cfg @ DriverConfig::OpenAiCompat {
                            api_key_env,
                            base_url,
                            billing_exempt,
                            ..
                        },
                    ) => {
                        let metered = crate::drivers::is_metered_http_driver(drv_cfg);
                        match api_key_env.as_deref().filter(|k| !k.trim().is_empty()) {
                            Some(env_k) => {
                                let set = std::env::var(env_k).is_ok_and(|v| !v.trim().is_empty());
                                if set && metered && !allow_api_billing {
                                    println!(
                                        "  [warn]    {role} = `{name}` ({env_k} set, but blocked by Subscriptions-only API billing guard; set `billing_exempt = true` for self-hosted servers, pass --allow-api-billing, or switch Settings -> Drivers & Sync -> API billing guard)"
                                    );
                                } else if set {
                                    let suffix = if *billing_exempt {
                                        " (billing_exempt)"
                                    } else {
                                        ""
                                    };
                                    println!("  [ok]      {role} = `{name}` ({env_k} set{suffix})");
                                } else {
                                    println!(
                                        "  [warn]    {role} = `{name}` needs `{env_k}` (unset; consider `{rec_ref}`)"
                                    );
                                }
                            }
                            None => {
                                if metered && !allow_api_billing {
                                    println!(
                                        "  [warn]    {role} = `{name}` (remote endpoint {base_url} blocked by Subscriptions-only API billing guard; set `billing_exempt = true` for self-hosted LAN/Tailscale servers or pass --allow-api-billing)"
                                    );
                                } else {
                                    println!(
                                        "  [ok]      {role} = `{name}` (local endpoint {base_url})"
                                    );
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    if root.join("flake.nix").is_file() && find_executable("nix").is_some() {
        let missing_runners: Vec<String> = ws
            .config
            .runners
            .values()
            .filter_map(|cmd| cmd.first())
            .filter(|bin| {
                !bin.is_empty()
                    && find_executable(bin).is_none()
                    && !std::path::Path::new(bin).is_file()
            })
            .cloned()
            .collect();
        if !missing_runners.is_empty() {
            if find_executable("direnv").is_some() {
                println!(
                    "  [hint]    flake.nix present and runner(s) missing from PATH ({}): run `direnv allow` (then `direnv exec . autocrank ...`) or `nix develop --command autocrank ...`",
                    missing_runners.join(", ")
                );
            } else {
                println!(
                    "  [hint]    flake.nix present and runner(s) missing from PATH ({}): enter `nix develop` or run `nix develop --command autocrank ...`",
                    missing_runners.join(", ")
                );
            }
        }
        return true;
    }
    false
}

pub(crate) async fn run_doctor_command(
    cli_root: Option<PathBuf>,
    probe: bool,
    json: bool,
) -> Result<()> {
    let global_billing = crate::settings::load_global_settings()
        .driver_billing
        .unwrap_or_default();
    let billing_env = crate::settings::allow_api_billing_env();
    let (rec_dev, rec_ref) = detect_default_drivers();
    let resolved_root = resolve_root(cli_root).ok();

    if json {
        return wrap_json_command_result(
            true,
            "doctor",
            run_doctor_json(
                resolved_root.as_deref(),
                probe,
                global_billing,
                billing_env,
                &rec_dev,
                &rec_ref,
            )
            .await,
        );
    }

    println!("== autocrank doctor ==");
    println!("\nSubscription CLIs & local models:");
    for &(bin, drv) in DOCTOR_CLIS {
        match find_executable(bin) {
            Some(p) => println!("  [ok]      {bin:<12} ({drv}) -> {}", p.display()),
            None => println!("  [missing] {bin:<12} ({drv})"),
        }
    }
    match crate::drivers::detect_agy_byok_provider() {
        Ok(Some((path, provider))) => println!(
            "  [warn]    agy-cli BYOK -> {} sets modelProvider=\"{provider}\" (routes to API billing; blocked in Quota-only mode)",
            path.display()
        ),
        Ok(None) => println!("  [ok]      agy-cli mode -> account quota (no BYOK modelProvider)"),
        Err(e) => println!("  [warn]    agy-cli mode -> failed to parse settings.json: {e}"),
    }
    println!(
        "  [info]    global runner billing -> {}{}",
        global_billing.as_str(),
        if billing_env {
            " (overridden to allow_api_key by AUTOCRANK_ALLOW_API_BILLING)"
        } else {
            ""
        }
    );
    println!("\nAPI keys (optional):");
    for (env_k, drv) in [
        ("ANTHROPIC_API_KEY", "anthropic-api"),
        ("OPENAI_API_KEY", "openai-api"),
        ("GEMINI_API_KEY", "gemini-api"),
    ] {
        let present = std::env::var(env_k).is_ok_and(|v| !v.trim().is_empty());
        println!(
            "  [{}] {env_k:<18} ({drv})",
            if present { "set    " } else { "unset  " }
        );
    }
    println!("\nMath, PDF, & VCS tools:");
    let mut missing_tools: BTreeSet<&str> = BTreeSet::new();
    for &(bin, _) in ENV_TOOL_SPECS {
        if matches!(bin, "nix" | "direnv") {
            continue;
        }
        match find_executable(bin) {
            Some(p) => println!("  [ok]      {bin:<12} -> {}", p.display()),
            None => {
                println!("  [missing] {bin:<12}");
                missing_tools.insert(bin);
            }
        }
    }
    println!("\nRecommended drivers on this machine: dev=`{rec_dev}`, referee=`{rec_ref}`");

    let mut has_nix_flake = false;
    if let Some(ref root) = resolved_root {
        match Workspace::load(root) {
            Ok(ws) => {
                has_nix_flake = print_workspace_driver_checks(root, &ws, &rec_ref);
            }
            Err(e) => {
                println!(
                    "  [error]   failed to load workspace at {}: {e:#}",
                    root.display()
                );
            }
        }
        for w in crate::drivers::tracked_local_config_warnings(root) {
            println!("  [warn]    {w}");
        }
    }
    if probe {
        println!("\nLive driver probes (zero generation tokens):");
        let catalog = probe_catalog_for_doctor(resolved_root.as_deref()).await?;
        let mut skipped: Vec<String> = Vec::new();
        for entry in &catalog {
            if !entry.runnable {
                skipped.push(entry.name.clone());
                continue;
            }
            let tag = if entry.auth_ok {
                "[ok]     "
            } else {
                "[auth]   "
            };
            let live_count = entry.models.iter().filter(|m| m.source == "live").count();
            let mut extras = Vec::new();
            if let Some(ref dm) = entry.default_model
                && !dm.trim().is_empty()
            {
                extras.push(format!("default: {dm}"));
            }
            if let Some(ctx) = entry.detected_context_length {
                extras.push(format!("ctx: {ctx}"));
            }
            if live_count > 0 && !entry.auth_status.contains("live model") {
                extras.push(format!(
                    "{live_count} live {}",
                    if live_count == 1 { "model" } else { "models" }
                ));
            }
            let extra_str = if extras.is_empty() {
                String::new()
            } else {
                format!(" ({})", extras.join(", "))
            };
            println!(
                "  {tag} {:<16} {}{extra_str}",
                entry.name, entry.auth_status
            );
            if let Some(ref note) = entry.billing_note {
                println!("            note: {note}");
            }
            for warn in &entry.probe_warnings {
                println!("            [warn] {warn}");
            }
        }
        if !skipped.is_empty() {
            println!(
                "  [skipped] not installed or API key unset: {}",
                skipped.join(", ")
            );
        }
    }
    let install_hints =
        format_doctor_install_hints(&missing_tools, cfg!(target_os = "macos"), has_nix_flake);
    if !install_hints.is_empty() {
        println!("\nInstall hints (only install the tools your project needs):");
        for hint in install_hints {
            println!("  {hint}");
        }
    }
    Ok(())
}

async fn probe_catalog_for_doctor(
    resolved_root: Option<&std::path::Path>,
) -> Result<Vec<crate::drivers::DriverCatalogEntry>> {
    let drivers = load_drivers_optional_ws(resolved_root)?;
    let ledger_entries = resolved_root
        .map(|r| crate::ledger::load_run_ledger(r, None))
        .unwrap_or_default();
    let allow_api_billing = resolved_root
        .and_then(|r| Workspace::load(r).ok())
        .map(|ws| crate::settings::load_effective_settings(&ws).effective_allow_api_billing(false))
        .unwrap_or_else(|| {
            crate::settings::load_global_settings().driver_billing
                == Some(crate::settings::DriverBillingMode::AllowApiKey)
                || crate::settings::allow_api_billing_env()
        });
    Ok(probe_driver_catalog_optional_ws(
        resolved_root,
        &drivers,
        &BTreeMap::new(),
        &ledger_entries,
        allow_api_billing,
    )
    .await)
}

async fn run_doctor_json(
    resolved_root: Option<&std::path::Path>,
    probe: bool,
    global_billing: crate::settings::DriverBillingMode,
    billing_env: bool,
    rec_dev: &str,
    rec_ref: &str,
) -> Result<()> {
    let tools: BTreeMap<String, Option<String>> = ENV_TOOL_SPECS
        .iter()
        .filter(|&&(bin, _)| !matches!(bin, "nix" | "direnv"))
        .map(|&(bin, _)| {
            (
                bin.to_string(),
                find_executable(bin).map(|p| p.display().to_string()),
            )
        })
        .collect();
    let clis: BTreeMap<String, Option<String>> = DOCTOR_CLIS
        .iter()
        .map(|&(bin, _)| {
            (
                bin.to_string(),
                find_executable(bin).map(|p| p.display().to_string()),
            )
        })
        .collect();
    let agy_byok = match crate::drivers::detect_agy_byok_provider() {
        Ok(Some((path, provider))) => serde_json::json!({
            "byok": true,
            "path": path.display().to_string(),
            "provider": provider,
        }),
        Ok(None) => serde_json::json!({ "byok": false }),
        Err(e) => serde_json::json!({ "byok": true, "error": e.to_string() }),
    };
    let workspace_warnings = resolved_root
        .map(crate::drivers::tracked_local_config_warnings)
        .unwrap_or_default();
    let drivers = if probe {
        Some(probe_catalog_for_doctor(resolved_root).await?)
    } else {
        None
    };
    let payload = serde_json::json!({
        "schema_version": CLI_JSON_SCHEMA_VERSION,
        "workspace_root": resolved_root.map(|p| p.display().to_string()),
        "billing_mode": global_billing.as_str(),
        "billing_env_override": billing_env,
        "agy_byok": agy_byok,
        "recommended_drivers": {
            "dev": rec_dev,
            "referee": rec_ref,
        },
        "clis": clis,
        "tools": tools,
        "workspace_warnings": workspace_warnings,
        "probed": probe,
        "drivers": drivers,
    });
    println!("{}", serde_json::to_string_pretty(&payload)?);
    Ok(())
}
