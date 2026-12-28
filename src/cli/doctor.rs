use crate::cli::resolve_root;
use crate::drivers::{
    CliFamily, DriverConfig, detect_cli_family, load_drivers, load_drivers_optional_ws,
    probe_driver_catalog_optional_ws,
};
use crate::settings::ENV_TOOL_SPECS;
use crate::workspace::{Workspace, detect_default_drivers, find_executable};
use anyhow::Result;
use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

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
                    Some(DriverConfig::OpenAiCompat {
                        api_key_env,
                        base_url,
                        ..
                    }) => match api_key_env.as_deref().filter(|k| !k.trim().is_empty()) {
                        Some(env_k) => {
                            let set = std::env::var(env_k).is_ok_and(|v| !v.trim().is_empty());
                            if set && !allow_api_billing {
                                println!(
                                    "  [warn]    {role} = `{name}` ({env_k} set, but blocked by Subscriptions-only API billing guard; pass --allow-api-billing or switch Settings -> Drivers & Sync -> API billing guard)"
                                );
                            } else if set {
                                println!("  [ok]      {role} = `{name}` ({env_k} set)");
                            } else {
                                println!(
                                    "  [warn]    {role} = `{name}` needs `{env_k}` (unset; consider `{rec_ref}`)"
                                );
                            }
                        }
                        None => {
                            println!("  [ok]      {role} = `{name}` (local endpoint {base_url})")
                        }
                    },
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

pub(crate) async fn run_doctor_command(cli_root: Option<PathBuf>, probe: bool) -> Result<()> {
    println!("== autocrank doctor ==");
    println!("\nSubscription CLIs & local models:");
    for (bin, drv) in [
        ("claude", "claude-code"),
        ("codex", "codex-cli"),
        ("agy", "agy-cli"),
        ("gemini", "gemini-cli"),
        ("ollama", "ollama-local"),
    ] {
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
    let global_billing = crate::settings::load_global_settings()
        .driver_billing
        .unwrap_or_default();
    let billing_env = crate::settings::allow_api_billing_env();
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
    let (rec_dev, rec_ref) = detect_default_drivers();
    println!("\nRecommended drivers on this machine: dev=`{rec_dev}`, referee=`{rec_ref}`");

    let mut has_nix_flake = false;
    let resolved_root = resolve_root(cli_root).ok();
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
        let drivers = load_drivers_optional_ws(resolved_root.as_deref())?;
        let ledger_entries = resolved_root
            .as_deref()
            .map(|r| crate::ledger::load_run_ledger(r, None))
            .unwrap_or_default();
        let allow_api_billing = resolved_root
            .as_deref()
            .and_then(|r| Workspace::load(r).ok())
            .map(|ws| {
                crate::settings::load_effective_settings(&ws).effective_allow_api_billing(false)
            })
            .unwrap_or_else(|| {
                crate::settings::load_global_settings().driver_billing
                    == Some(crate::settings::DriverBillingMode::AllowApiKey)
                    || crate::settings::allow_api_billing_env()
            });
        let catalog = probe_driver_catalog_optional_ws(
            resolved_root.as_deref(),
            &drivers,
            &BTreeMap::new(),
            &ledger_entries,
            allow_api_billing,
        )
        .await;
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
