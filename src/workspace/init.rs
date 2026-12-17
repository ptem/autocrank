use super::is_valid_slug;
use crate::model::*;
use anyhow::{Result, bail};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Locate an executable binary on `PATH` without spawning a shell subprocess.
pub fn find_executable(bin: &str) -> Option<PathBuf> {
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let cand = dir.join(bin);
        if cand.is_file() {
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                if let Ok(md) = fs::metadata(&cand)
                    && (md.permissions().mode() & 0o111) != 0
                {
                    return Some(cand);
                }
            }
            #[cfg(not(unix))]
            {
                return Some(cand);
            }
        }
    }
    None
}

/// Pure helper for choosing default `(dev_driver, referee_driver)` from detected CLIs and API keys.
/// Always prefers subscription CLIs over metered API keys (falling back to API keys only if no CLI
/// is installed), and prefers a cross-family CLI for the referee when multiple CLIs exist.
pub fn detect_default_drivers_from(
    installed_clis: &[(&str, &str)],
    configured_apis: &[(&str, &str)],
) -> (String, String) {
    let (dev, dev_family) = installed_clis
        .first()
        .copied()
        .unwrap_or(("claude-code", "anthropic"));

    let referee = installed_clis
        .iter()
        .find(|(_, fam)| *fam != dev_family)
        .or_else(|| installed_clis.first())
        .map(|(drv, _)| (*drv).to_string())
        .or_else(|| {
            configured_apis
                .iter()
                .find(|(_, fam)| *fam != dev_family)
                .or_else(|| configured_apis.first())
                .map(|(drv, _)| (*drv).to_string())
        })
        .unwrap_or_else(|| "claude-code".to_string());

    (dev.to_string(), referee)
}

/// Choose sensible default `(dev_driver, referee_driver)` based on installed subscription CLIs
/// and API keys, preferring subscription CLIs over metered APIs and cross-family CLIs when available.
pub fn detect_default_drivers() -> (String, String) {
    let cli_candidates = [
        ("claude", "claude-code", "anthropic"),
        ("codex", "codex-cli", "openai"),
        ("agy", "agy-cli", "google"),
        ("gemini", "gemini-cli", "google"),
    ];
    let installed_clis: Vec<(&str, &str)> = cli_candidates
        .iter()
        .filter(|(bin, _, _)| find_executable(bin).is_some())
        .map(|(_, drv, fam)| (*drv, *fam))
        .collect();

    let api_candidates = [
        ("ANTHROPIC_API_KEY", "anthropic-api", "anthropic"),
        ("OPENAI_API_KEY", "openai-api", "openai"),
        ("GEMINI_API_KEY", "gemini-api", "google"),
    ];
    let configured_apis: Vec<(&str, &str)> = api_candidates
        .iter()
        .filter(|(env_k, _, _)| std::env::var(env_k).is_ok_and(|v| !v.trim().is_empty()))
        .map(|(_, drv, fam)| (*drv, *fam))
        .collect();

    detect_default_drivers_from(&installed_clis, &configured_apis)
}

pub const VALID_NIX_TOOLS: &[&str] = &[
    "python", "sympy", "numpy", "scipy", "mpmath", "pari", "sage", "lean4", "elan", "typst", "tex",
];

#[derive(Debug, Clone)]
pub struct InitOptions {
    pub name: String,
    pub thread_slug: String,
    pub mode: VerificationMode,
    pub theme: Option<String>,
    pub tools: Vec<String>,
    pub with_nix: bool,
    pub init_git: bool,
}

#[derive(Debug, Clone, Default)]
pub struct InitReport {
    pub nix_scaffolded: bool,
    pub git_initialized: bool,
    pub tools: Vec<String>,
}

fn default_nix_tools(mode: VerificationMode) -> Vec<String> {
    match mode {
        VerificationMode::Informal => vec!["python".into()],
        VerificationMode::Hybrid => vec!["python".into(), "lean4".into()],
        VerificationMode::Formal => vec!["lean4".into()],
    }
}

fn has_git_ancestor(dir: &Path) -> bool {
    let mut cur = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
    loop {
        if cur.join(".git").exists() {
            return true;
        }
        if !cur.pop() {
            return false;
        }
    }
}

pub(super) fn render_project_flake(name: &str, tools: &[String]) -> String {
    let tools_nix = tools
        .iter()
        .map(|t| format!("\"{t}\""))
        .collect::<Vec<_>>()
        .join(" ");
    let safe_desc = name
        .replace(['\r', '\n'], " ")
        .replace('\\', "\\\\")
        .replace('"', "\\\"")
        .replace("${", "\\${");
    format!(
        r#"{{
  description = "autocrank math research workspace ({safe_desc})";

  inputs = {{
    autocrank.url = "github:ptem/autocrank";
    nixpkgs.follows = "autocrank/nixpkgs";
  }};

  outputs = {{ self, nixpkgs, autocrank }}:
    let
      systems = [ "x86_64-linux" "aarch64-linux" "aarch64-darwin" ];
      forAllSystems = f: nixpkgs.lib.genAttrs systems f;
    in
    {{
      devShells = forAllSystems (system: {{
        default = autocrank.lib.mkResearchShell {{
          inherit system;
          pkgs = nixpkgs.legacyPackages.${{system}};
          # Available keys: "python" "sympy" "numpy" "scipy" "mpmath" "pari" "sage" "lean4" "elan" "typst" "tex"
          tools = [ {tools_nix} ];
          extraPackages = pkgs: [ ];
        }};
      }});
    }};
}}
"#
    )
}

fn render_workspace_readme(name: &str, with_nix: bool) -> String {
    let nix_block = if with_nix {
        r#"### With Nix (Linux / NixOS / macOS)

```bash
direnv allow          # or: nix develop
autocrank source fetch
autocrank check
autocrank serve
```

### Without Nix (macOS / Linux / WSL)
"#
    } else {
        "### Local setup\n"
    };
    format!(
        r#"# {name}

Mathematics research workspace managed by [autocrank](https://ptem.github.io/autocrank/).

## Quick start (collaborators)

{nix_block}
```bash
# Install prebuilt binary (or from source: cargo install --git https://github.com/ptem/autocrank --locked)
curl -fsSL https://raw.githubusercontent.com/ptem/autocrank/main/install.sh | sh
autocrank doctor         # optional OS-specific install hints for PDF/math tools
autocrank source fetch
autocrank check
autocrank serve
```

Open `http://127.0.0.1:8765` (click **Board** for the full dependency DAG at `/graph`), and run `autocrank next` to see which unblocked cards are ready for work.

## Using with coding agents

Open this repository directly in your agent (keep `autocrank serve` open beside it for live sync):

- **Claude Code:** run `claude` in this folder (`/autocrank-orient`, `/autocrank-ingest`, `/autocrank-decompile`, `/autocrank-explore`, `/autocrank-triage`, `/autocrank-referee`; hooks in `.claude/settings.json` run automatically).
- **OpenAI Codex:** run `codex` (or open this folder in the Codex app); reads `AGENTS.md` and `.agents/skills/` automatically.
- **Antigravity:** open this folder directly; reads `AGENTS.md`, `.agents/skills/`, and `.agents/hooks.json`.

## Rules

- Do not edit `.evidence/` by hand — receipts and statement locks are written by `autocrank`.
- Sync progress with `autocrank sync` (or the **Sync** tab at `/sync` in the workbench) instead of raw `git push`/`pull`.
- Put personal scratch notes in your own file under `threads/<thread>/notes/<name>.md` to avoid scratchpad conflicts.
- Full workflow and team docs: [ptem.github.io/autocrank](https://ptem.github.io/autocrank/sharing.html)
"#
    )
}

/// Initialize a clean `autocrank` math research repository with default library options
/// (no implicit `flake.nix` or `git init` — deterministic for tests and programmatic callers).
#[cfg(test)]
pub fn init_workspace(
    root: &Path,
    name: &str,
    thread_slug: &str,
    mode: VerificationMode,
) -> Result<()> {
    init_workspace_with_options(
        root,
        &InitOptions {
            name: name.to_string(),
            thread_slug: thread_slug.to_string(),
            mode,
            theme: None,
            tools: Vec::new(),
            with_nix: false,
            init_git: false,
        },
    )?;
    Ok(())
}

pub fn is_reserved_thread_slug(slug: &str) -> bool {
    matches!(slug, "_excerpts" | "_manuscripts" | "_workspace" | "_slots")
}

/// Initialize an `autocrank` math research repository with full CLI ergonomics
/// (optional `flake.nix` + `.envrc`, theme, smart Lean runner, and `git init`).
pub fn init_workspace_with_options(root: &Path, opts: &InitOptions) -> Result<InitReport> {
    if !is_valid_slug(&opts.thread_slug) || is_reserved_thread_slug(&opts.thread_slug) {
        bail!(
            "invalid thread slug `{}` (use lowercase letters, digits, `-`, `_`; cannot use reserved namespaces)",
            opts.thread_slug
        );
    }
    let clean_theme = match opts.theme.as_deref().map(|s| s.trim().to_ascii_lowercase()) {
        None => None,
        Some(ref t) if t.is_empty() || t == "default" => None,
        Some(ref t) if t == "balmer" => Some("balmer".to_string()),
        Some(other) => bail!("unknown theme `{other}` (expected `default` or `balmer`)"),
    };

    let resolved_tools: Vec<String> = if opts.tools.is_empty() {
        default_nix_tools(opts.mode)
    } else {
        let mut out = Vec::new();
        for raw in &opts.tools {
            let t = raw.trim().to_ascii_lowercase();
            if t.is_empty() {
                continue;
            }
            if !VALID_NIX_TOOLS.contains(&t.as_str()) {
                bail!(
                    "unknown tool `{t}` (valid keys: {})",
                    VALID_NIX_TOOLS.join(", ")
                );
            }
            if !out.contains(&t) {
                out.push(t);
            }
        }
        if out.is_empty() {
            default_nix_tools(opts.mode)
        } else {
            out
        }
    };

    fs::create_dir_all(root)?;
    let proj_path = root.join("project.toml");
    if proj_path.exists() {
        let dir_hint = if root == Path::new(".") {
            String::new()
        } else {
            format!("cd {} && ", root.display())
        };
        bail!(
            "workspace already initialized at {}\n\
             To open it: {dir_hint}autocrank serve\n\
             To refresh AGENTS.md, skills, and hooks after upgrading autocrank: {dir_hint}autocrank setup-harness --force",
            proj_path.display()
        );
    }

    let (dev_drv, ref_drv) = detect_default_drivers();
    let mut runners = default_runners();
    if !(root.join("lakefile.lean").exists() || root.join("lakefile.toml").exists()) {
        runners.insert("lean".into(), vec!["lean".into()]);
    }
    let proj = ProjectConfig {
        name: opts.name.clone(),
        description: format!("autocrank mathematics research workspace for {}", opts.name),
        runners,
        default_dev_driver: Some(dev_drv),
        default_referee_driver: Some(ref_drv),
        theme: clean_theme,
        ..ProjectConfig::default()
    };
    fs::write(&proj_path, toml::to_string_pretty(&proj)?)?;
    fs::create_dir_all(root.join(".evidence"))?;

    let gitignore = root.join(".gitignore");
    if !gitignore.exists() {
        fs::write(
            &gitignore,
            ".direnv/\n.autocrank/\n.autocrank-worktrees/\n.ledger/\nlibrary/blobs/\nlibrary/cache/\n.env\n.env.*\ndrivers.toml\nresult\nresult-*\nsite/\n.DS_Store\nThumbs.db\n.venv/\n*.pyc\n__pycache__/\n.lake/\n*.aux\n*.log\n*.out\n*.fls\n*.fdb_latexmk\n*.synctex.gz\n*.toc\n*.bbl\n*.blg\n*.tmp\n",
        )?;
    }
    fs::create_dir_all(root.join("library").join("excerpts"))?;

    let mut report = InitReport {
        tools: resolved_tools.clone(),
        ..InitReport::default()
    };

    if opts.with_nix {
        let flake_path = root.join("flake.nix");
        if !flake_path.exists() {
            fs::write(
                &flake_path,
                render_project_flake(&opts.name, &resolved_tools),
            )?;
            report.nix_scaffolded = true;
        }
        let envrc_path = root.join(".envrc");
        if !envrc_path.exists() {
            fs::write(&envrc_path, "use flake\n")?;
        }
    }

    let readme_path = root.join("README.md");
    if !readme_path.exists() {
        fs::write(
            &readme_path,
            render_workspace_readme(&opts.name, opts.with_nix),
        )?;
    }

    // Scaffold repo-native instructions, Claude Code + Codex + Antigravity skills, and fast hooks.
    crate::harness::write_harness_files(root, &opts.name, false)?;

    create_thread(
        root,
        &opts.thread_slug,
        &format!("{} research thread", opts.thread_slug),
        "State the main research question for this thread here.",
        opts.mode,
    )?;

    if opts.init_git && !has_git_ancestor(root) && find_executable("git").is_some() {
        let ok = std::process::Command::new("git")
            .args(["init", "-b", "main"])
            .current_dir(root)
            .output()
            .is_ok_and(|o| o.status.success());
        if ok {
            report.git_initialized = true;
            if root.join("flake.nix").is_file() {
                let _ = std::process::Command::new("git")
                    .args(["add", "flake.nix"])
                    .current_dir(root)
                    .output();
            }
        }
    }

    Ok(report)
}

pub fn create_thread(
    root: &Path,
    slug: &str,
    title: &str,
    question: &str,
    mode: VerificationMode,
) -> Result<()> {
    create_thread_with_imports(root, slug, title, question, mode, Vec::new())
}

pub fn create_thread_with_imports(
    root: &Path,
    slug: &str,
    title: &str,
    question: &str,
    mode: VerificationMode,
    mut imports: Vec<String>,
) -> Result<()> {
    if !is_valid_slug(slug) || is_reserved_thread_slug(slug) {
        bail!("invalid thread slug `{slug}`");
    }
    let tdir = root.join("threads").join(slug);
    if tdir.exists() {
        bail!("thread `{slug}` already exists");
    }
    imports.sort();
    imports.dedup();
    for imp in &imports {
        if !is_valid_slug(imp) || is_reserved_thread_slug(imp) {
            bail!("invalid imported thread slug `{imp}`");
        }
        if imp == slug {
            bail!("thread `{slug}` cannot import itself");
        }
        if !root.join("threads").join(imp).join("thread.toml").is_file() {
            bail!("unknown imported thread `{imp}`");
        }
    }
    fs::create_dir_all(tdir.join("cards"))?;
    fs::create_dir_all(tdir.join("checks"))?;
    fs::create_dir_all(tdir.join("notes"))?;
    if matches!(mode, VerificationMode::Hybrid | VerificationMode::Formal) {
        fs::create_dir_all(tdir.join("formal"))?;
    }

    let tools = match mode {
        VerificationMode::Informal => vec!["python".into()],
        VerificationMode::Hybrid => vec!["python".into(), "lean4".into()],
        VerificationMode::Formal => vec!["lean4".into()],
    };
    let tc = ThreadConfig {
        title: title.to_string(),
        question: question.to_string(),
        mode,
        status: ThreadStatus::Active,
        exports: Vec::new(),
        imports,
        tools,
        runners: BTreeMap::new(),
        pdf_compiler: None,
        extra: BTreeMap::new(),
    };
    fs::write(tdir.join("thread.toml"), toml::to_string_pretty(&tc)?)?;

    fs::write(
        tdir.join("conventions.toml"),
        "# Thread-scoped notation and conventions. Duplicate symbol keys fail parsing.\n\
         # Use single-quoted TOML literal strings ('...') for raw LaTeX backslashes.\n\
         # Example:\n\
         # [symbols.q_param]\n\
         # symbol = '$q$'\n\
         # definition = 'Fix your exact normalization here.'\n\
         # katex_macro = ['\\cO', '\\mathcal{O}']\n\n\
         [symbols]\n",
    )?;

    fs::write(
        tdir.join("sources.toml"),
        "# Load-bearing external papers/preprints with explicit provenance.\n\
         # provenance: local_pdf | opened_tex | abstract_only | unrefereed_preprint | recalled_unverified\n\n\
         [sources]\n",
    )?;

    fs::write(
        tdir.join("notes").join("scratch.md"),
        format!(
            "# Scratch & ideas ({slug})\n\n\
             Free-form mathematical notes, hunches, and literature summaries.\n\
             This file sits outside the epistemic state machine; promote solid ideas to `cards/`.\n"
        ),
    )?;
    Ok(())
}
