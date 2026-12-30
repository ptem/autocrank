# Install, config, and permissions reference

Reference for Nix and Cargo installs, workspace layout, `[runners]`, `drivers.toml`, unattended `cook` permissions, and environment variables. For a short walkthrough, see [Getting started](./getting-started.md).

## Alternative installs and upgrades

### With Nix (isolated per-project toolchain)

Run `init` once via `nix run` so each project pins its own `autocrank`, Python, Sage, PARI/GP, and Lean 4 toolchain in `flake.nix`:

```bash
nix run github:ptem/autocrank -- init my-research --tools python,lean4 --theme balmer
cd my-research
direnv allow    # recommended with nix-direnv (~50 ms cached shell), or: nix develop
```

Available `mkResearchShell` keys in `flake.nix`:

```nix
# "python" "sympy" "numpy" "scipy" "mpmath" "pari" "sage" "lean4" "elan" "typst" "tex"
tools = [ "python" "sympy" "mpmath" "lean4" ];
```

`mkResearchShell` always includes `autocrank`, `git`, `poppler-utils`, and `bubblewrap` on Linux (for offline script and check sandboxing). On NixOS home-manager, enable cached shells with `programs.direnv = { enable = true; nix-direnv.enable = true; };`.

### From source (Cargo)

Requires Rust 1.88+ (2024 edition) via [rustup.rs](https://rustup.rs):

```bash
cargo install --git https://github.com/ptem/autocrank --locked
```

### Upgrading `autocrank`

You never need to re-run `autocrank init` on an existing workspace. On prebuilt binary installs, run `autocrank upgrade` (or `--check`, or `--version vX.Y.Z`), which verifies `SHA256SUMS` over HTTPS, smoke-checks the binary, and swaps it atomically. On Nix workspaces, run `nix flake update autocrank` inside the workspace and reload `direnv` or re-enter `nix develop`. On Cargo installs, re-run `cargo install --git https://github.com/ptem/autocrank --locked`.

After upgrading, refresh workspace skills and hooks with `autocrank setup-harness --force` (or `autocrank upgrade --refresh-harness`), then run `autocrank serve restart` if a background server is running.

## Workspace layout

```text
flake.nix                            # (Nix only) per-project autocrank + math toolchain
.envrc                               # (Nix only) `use flake` for direnv / nix-direnv
AGENTS.md                            # environment rules, directory map, and CLI recipes
CLAUDE.md                            # pointer + slash-skill index for Claude Code
.claude/skills/autocrank-*/SKILL.md  # portable skills for Claude Code
.claude/settings.json                # PreToolUse + PostToolUse hooks for Claude Code
.agents/skills/autocrank-*/SKILL.md  # identical skills for Antigravity and OpenAI Codex
.agents/hooks.json                   # PostToolUse check + .evidence guard for Antigravity
project.toml                         # runners, PDF compiler, default drivers/effort, optional theme
conventions.toml                     # optional workspace-wide standing setup, [defaults], shared notation
spools.toml                          # optional mounted read-only SQLite `.spool` reference packs
.ledger/runs/                        # gitignored local token & run stats (`autocrank stats`)
library/
  index.toml                         # papers, books, DOIs, and formal references catalog
  excerpts/                          # curated verbatim theorem/lemma SRC excerpts
  transcripts/                       # optional git-tracked Markdown/text transcripts
  blobs/                             # gitignored PDFs and unpacked arXiv .tex
  cache/                             # gitignored page text caches and rendered PNGs
manuscripts/<slug>/
  paper.toml                         # cross-thread manuscript outline, sections, slots, formatting
  paper.tex | paper.typ              # hash-fenced manuscript source
  references.bib                     # auto-generated bibliography from cited sources and spools
  stash.toml                         # shelved card placements
  paper.pdf                          # local compiled PDF output
threads/<thread>/
  thread.toml                        # title, research question, mode, status, exports/imports
  conventions.toml                   # thread standing setup, [defaults], symbols/overrides, macros
  sources.toml                       # optional thread-local source overrides
  cards/                             # atomic cards (claim | definition | example | dead_end)
  checks/                            # Python / Sage / Lean 4 scripts bound to cards
  formal/                            # optional Lean 4 files (hybrid and formal modes)
  notes/                             # Lab: scratch.md, explore-*.md trails, figures/, scripts/
.evidence/                           # CLI-owned JSON receipts, statement locks, and `_spools/` pins
```

Gitignored by default: `.direnv/`, `.autocrank/`, `.autocrank-worktrees/`, `.ledger/`, `drivers.toml`, `library/blobs/`, `library/cache/`, `.lake/`. Per-repo machine overrides (`local.toml`, `drivers.toml`, and trusted command approvals) are stored outside git under `~/.config/autocrank/repos/<repo-key>/`.

## Verification modes and `[runners]`

Pass `--mode` to `init` or `new-thread`: `informal` (default, computational checks plus blind referee review), `hybrid` (informal proofs plus optional Lean 4 formal checks where useful), or `formal` (Lean 4 formal proofs required).

Override how check extensions run in `project.toml` or `threads/<thread>/thread.toml`:

```toml
[runners]
py = ["python3"]
sage = ["sage"]
gp = ["gp", "-q"]
sh = ["bash"]
lean = ["lean"]
```

Standard math runners and PDF compilers work out of the box. Any custom `[runners]` or `pdf_compiler` command committed in `project.toml` or `thread.toml`, as well as Lean `lakefile.lean` files and executable or build-flag directives in `lakefile.toml` (`precompileModules`, `precompileImports`, `moreLeancArgs`, `weakLeancArgs`, `moreLinkArgs`, `weakLinkArgs`, `dynlibs`, `plugins`, or custom `buildDir`), requires one-time local machine approval via `autocrank trust show` and `autocrank trust approve` before execution.

## Managing `autocrank serve`

```bash
autocrank serve                         # foreground (Ctrl+C to stop)
autocrank serve --background            # headless background mode (prints URL, PID, log path)
autocrank serve status                  # list running servers and prune stale entries
autocrank serve --replace               # stop an existing tracked server on the port and start here
autocrank serve restart [--port 8765]   # restart a running server with its saved flags
autocrank serve stop [--port 8765 | --all]
```

Tracked server metadata is stored under `$XDG_STATE_HOME/autocrank/servers` (falling back through `~/.local/state/autocrank/servers`, `$XDG_RUNTIME_DIR/autocrank/servers`, and the system temp directory if `$HOME` is read-only).

## Driver configuration (`drivers.toml`) and billing guard

On `autocrank init`, installed subscription CLIs (`claude-code`, `codex-cli`, `agy-cli`, `gemini-cli`) are preferred over metered API keys. Customize drivers in `~/.config/autocrank/drivers.toml`, per-repo `~/.config/autocrank/repos/<repo-key>/drivers.toml`, or **Settings -> Drivers & Sync**.

### Quota-only billing guard (`driver_billing`)

Machine-local runner billing defaults to `quota_only` (`driver_billing = "quota_only"` in `~/.config/autocrank/settings.toml` or per-repo `local.toml`; never read from committed `project.toml`). Under `quota_only`, `autocrank`:

- Strips ambient provider API-key environment variables when launching subscription CLIs so runs stay on subscription quotas rather than falling back to pay-per-token billing.
- Blocks metered HTTP API drivers (`openai-api`, `gemini-api`, `anthropic-api`, and custom authenticated or non-loopback endpoints) while keeping local unauthenticated loopback endpoints (`ollama-local`) allowed. For self-hosted LAN or Tailscale GPU servers that use a bearer key or non-loopback URL, set `billing_exempt = true` on that driver entry in machine-local `drivers.toml` (cleared automatically if `base_url` changes in Settings).
- Blocks `agy-cli` when its local settings or CLI `--settings` flag declare a BYOK `modelProvider`.

To allow metered API keys or BYOK runs intentionally, switch **API billing guard** under **Settings -> Drivers & Sync** to **Allow API keys** (`driver_billing = "allow_api_key"`), pass `--allow-api-billing` on a single CLI invocation, or set `AUTOCRANK_ALLOW_API_BILLING=1` in an interactive human shell. Overriding `quota_only` is human-only and blocked inside agent hooks.

Optional `openai_compat` driver knobs in machine-local `drivers.toml`: `billing_exempt` (bool), `stream` (bool, defaults to `true` for SSE streaming), `read_timeout_secs` (u64, defaults to `600`), `temperature` (f64), `seed` (u64), `reasoning_effort_mode` (`auto | openai | openrouter | none`), `max_tokens_param` (`auto | max_tokens | max_completion_tokens`), and `[drivers.<name>.extra_body]` for server-specific JSON fields.

### Cook token and cost budgets (`local.toml`)

Machine-local `settings.toml` or per-repo `local.toml` supports default `cook` spend caps (`max_cook_tokens`, `max_cook_cost_usd`) and per-model pricing tables (`[pricing."<model>"]` with required `input_per_mtok_usd` and `output_per_mtok_usd`, plus optional `cache_write_per_mtok_usd` and `cache_read_per_mtok_usd` in USD). `autocrank cook --max-tokens <n>` and `--max-cost <usd>` override those caps per run, fail closed when a participating driver cannot report structured token usage or lacks pricing, and exit with status code `3` when exhausted.

Built-in driver defaults:

```toml
[drivers.claude-code]
kind = "cli"
cmd = ["claude", "-p"]
stdin_prompt = true

[drivers.codex-cli]
kind = "cli"
cmd = ["codex", "exec", "-"]
stdin_prompt = true

[drivers.agy-cli]
kind = "cli"
cmd = ["agy", "--input-format", "stream-json", "--output-format", "stream-json"]
stdin_prompt = true

[drivers.gemini-cli]
kind = "cli"
cmd = ["gemini", "-p", ""]
stdin_prompt = true

[drivers.openai-api]
kind = "openai_compat"
base_url = "https://api.openai.com/v1"
model = "gpt-4.1"
api_key_env = "OPENAI_API_KEY"
max_tokens = 4096

[drivers.gemini-api]
kind = "openai_compat"
base_url = "https://generativelanguage.googleapis.com/v1beta/openai"
model = "gemini-2.5-pro"
api_key_env = "GEMINI_API_KEY"
max_tokens = 4096

[drivers.anthropic-api]
kind = "anthropic"
model = "claude-sonnet-4-20250514"
api_key_env = "ANTHROPIC_API_KEY"
max_tokens = 4096

[drivers.ollama-local]
kind = "openai_compat"
base_url = "http://127.0.0.1:11434/v1"
model = "qwen2.5:32b"
max_tokens = 4096
```

## Unattended `cook` permissions

| Operation | Needs file writes or shell? | Opt-in required? | Isolation |
| --- | --- | --- | --- |
| Interactive chat (`next`, `context`, `run-check`, `link`) | Handled by your own CLI session | No | Your normal interactive CLI permissions apply. |
| Blind referee (`referee run`, Board **Run referee**, `cook` referee step) | No (read-only audit) | No | Spawns in an isolated empty temp directory with tool use disabled or read-only. |
| Unattended Dev worker (`autocrank cook`, Board **Cook** dev/fix step) | Yes (edits cards/checks and runs checks headless) | Yes (local opt-in; off by default) | Isolated git worktree protects `main` and `.evidence/`. See per-driver flags below. |

When you opt in for a workspace, `autocrank` injects the default non-interactive flag for the chosen built-in CLI:

| Driver | Default Dev flag | Isolation boundary |
| --- | --- | --- |
| `claude-code` | `--dangerously-skip-permissions` | Isolated git worktree only; shell commands run as your local OS user. |
| `agy-cli` | `--dangerously-skip-permissions` | Isolated git worktree only; shell commands run as your local OS user. |
| `codex-cli` | `--sandbox workspace-write` | OS-enforced workspace-write sandbox (Landlock/Seatbelt) plus isolated git worktree. |
| `gemini-cli` | `--approval-mode yolo` | Isolated git worktree only (add `--sandbox` in `drivers.toml` if desired). |
| `openai_compat` / `anthropic` | Native HTTP tool worker (scoped card/check tools, zero shell) | Isolated git worktree plus fail-closed `WorkerCheck` OS sandbox for bound checks. |

### Controlling unattended permissions

`allow_unattended_workers` defaults to `false` and is never read from committed `project.toml`. You can opt in per workspace through the Board Cook modal checkbox or `autocrank cook --allow-unattended` (stored out of repo in `~/.config/autocrank/repos/<repo-key>/local.toml`), or configure **Unattended Cook worker permissions** globally or per repository under **Settings -> Drivers & Sync**.

If a `drivers.toml` entry already includes an explicit permission flag (`--permission-mode`, `--allowedTools`, `--allowed-tools`, `--mode`, `--sandbox`, `-s`, `--approval-mode`, `--yolo`, `-y`), `autocrank` leaves your flags untouched and does not inject defaults:

```toml
[drivers.claude-code]
kind = "cli"
cmd = [
  "claude", "-p",
  "--allowedTools", "Read,Edit,Write,Glob,Grep,Bash(python3 *),Bash(lean *),Bash(autocrank *)"
]
stdin_prompt = true
```

## Environment variables

| Variable | Effect |
| --- | --- |
| `AUTOCRANK_CONFIG_DIR` | Override `~/.config/autocrank` for global settings, `drivers.toml`, `manuscript.toml`, and per-repo machine overrides. |
| `AUTOCRANK_STATE_DIR` | Override server registry directory (`servers/`). |
| `AUTOCRANK_SPOOL_DIR` | Override `~/.local/share/autocrank/spools/` local spool blob store. |
| `AUTOCRANK_OFFLINE` | When set (`1`), disables automatic remote `git fetch` checks when opening `/sync` in the web app. |
| `AUTOCRANK_USE_ENV_PROXY` | When set (`1`, `true`, or `yes`) outside Cook workers, honors ambient `HTTPS_PROXY` / `HTTP_PROXY` / `ALL_PROXY` env vars and system DNS for arXiv, DOI, PDF, spool, and upgrade fetches (disabled by default for SSRF protection). |
| `AUTOCRANK_ALLOW_API_BILLING` | When set (`1`, `true`, or `yes`) in an interactive human shell, overrides the default `quota_only` runner billing guard for that invocation (same effect as `--allow-api-billing`). |
| `AUTOCRANK_MANUSCRIPT_CHAR_CAP` | Override whole-manuscript blind audit character cap (`0` = unlimited, default `700000`). |
| `AUTOCRANK_INSTALL_DIR` / `AUTOCRANK_VERSION` | Target directory and pinned release tag for `install.sh`. |
