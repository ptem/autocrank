[Home](./index.md) · [Getting started](./getting-started.md) · [Cards & sources](./cards.md) · [Spools](./spools.md) · [Workflows](./workflows.md) · [Agents](./agents.md) · [Web app](./workbench.md) · [Sharing](./sharing.md) · [CLI reference](./cli-reference.md)

# Getting started

Each `autocrank` workspace is a self-contained folder and Git repository, either a single paper decompilation or a broader research space with one shared `library/` and multiple `threads/`. Moving, renaming, or deleting a workspace folder never leaves stale database state behind.

## 1. Install `autocrank` and start a workspace

### Prebuilt binary (macOS, Linux, WSL; fastest)

Download the matching release archive (`aarch64`/`x86_64` macOS or static `musl` Linux), verify its `SHA256SUMS` digest, and install into `~/.local/bin`:

```bash
curl -fsSL https://raw.githubusercontent.com/ptem/autocrank/main/install.sh | sh
autocrank init my-research --theme balmer
cd my-research
```

Override the install folder with `AUTOCRANK_INSTALL_DIR=/usr/local/bin` or pin a release with `AUTOCRANK_VERSION=v0.5.0`. On Windows, run inside WSL2 (the Linux `musl` binary runs without extra system libraries).

When `nix` is not on `PATH` (or you pass `--no-nix`), `init` skips `flake.nix` and `.envrc`. Your workspace uses whatever `python3`, `elan`/`lean`, `sage`, `gp`, or `pdflatex` is already installed on your machine.

### With Nix (isolated per-project toolchain on NixOS, Linux, macOS)

You do not need to install `autocrank` globally. Run `init` once via `nix run`, and each project pins its own isolated `autocrank`, Python, Sage, PARI/GP, and Lean 4 toolchain in its own `flake.nix`:

```bash
nix run github:ptem/autocrank -- init my-research --tools python,lean4 --theme balmer
cd my-research
```

Then activate the project's isolated shell:

- **With `direnv` + `nix-direnv` (recommended):** run `direnv allow` once. Every `cd` into `my-research` loads the exact pinned `autocrank` + math tools in ~50 ms, caches them in `.direnv/`, protects them from `nix-collect-garbage`, and lets Antigravity/Claude Code run fast `direnv exec . autocrank ...` commands and hooks without any global install.
  ```nix
  # NixOS home-manager (enables shell hooks + nix-direnv caching):
  programs.direnv = {
    enable = true;
    nix-direnv.enable = true;
  };
  ```
- **With plain `nix develop`:** run `nix develop` (or `nix develop --command autocrank serve`).

### From source (Cargo)

Requires Rust 1.88+ (2024 edition) via [rustup.rs](https://rustup.rs):

```bash
cargo install --git https://github.com/ptem/autocrank --locked
autocrank init my-research --theme balmer
cd my-research
```

### What `autocrank init` creates

In one step, `autocrank init`:
- Creates `my-research/` and infers the project name from the folder name (override with `--name`).
- Writes `flake.nix` (`mkResearchShell` with your `--tools`) and a 1-line `.envrc` (`use flake`) when `nix` is on `PATH` (or `--nix`/`--tools` is passed).
- Writes `project.toml` with `lean = ["lean"]` for standalone Lean 4 files (or `["lake", "env", "lean"]` if a `lakefile.lean` / `lakefile.toml` already exists) and auto-detected default drivers preferring installed subscription CLIs (`claude-code`, `codex-cli`, `agy-cli`, `gemini-cli`) over metered API keys.
- Writes `README.md` (collaborator quickstart), `AGENTS.md`, `CLAUDE.md`, `.claude/`, `.agents/`, `.gitignore` (ignoring `.direnv/`, `.autocrank/`, `.autocrank-worktrees/`, `.ledger/`, `library/blobs/`, `library/cache/`, `drivers.toml`, `.lake/`), and the initial thread under `threads/main/`.
- Runs `git init -b main` (if not already inside a Git repo) and stages `flake.nix` (if created) so Nix sees it immediately.

### Upgrading `autocrank` later

You never need to re-run `autocrank init` on an existing workspace after upgrading.

- **Prebuilt binary installs:** run `autocrank upgrade` (or `autocrank upgrade --check` to inspect the latest GitHub release without modifying disk, or `--version vX.Y.Z` to target a specific tag). `autocrank upgrade` verifies `SHA256SUMS` over HTTPS, smoke-checks the downloaded binary, and swaps it atomically.
- **Nix workspaces:** run `nix flake update autocrank` inside the workspace (then `direnv reload` or re-enter `nix develop`). Running `autocrank upgrade` on a Nix or Cargo install detects the package manager and prints the matching command without attempting an in-place overwrite.
- **Cargo installs:** run `cargo install --git https://github.com/ptem/autocrank --locked`.
- **Refreshing workspace skills and hooks:** inside existing workspaces, run `autocrank setup-harness --force` (or `autocrank upgrade --refresh-harness`) to pick up updated `AGENTS.md`, skills, and hooks, and run `autocrank serve restart` if a background server is running.

## 2. Verification modes and workspace layout

Pass `--mode` to `init` or `new-thread` to set what a thread expects before calling a claim clean:

- `informal` (default): computational checks (`python`, `sage`, `gp`, `sh`) plus blind referee review.
- `hybrid`: informal proofs plus optional Lean 4 formal checks where they pay off.
- `formal`: Lean 4 formal proofs required.

Workspace layout:

```text
flake.nix                            # (Nix only) per-project autocrank + math toolchain
.envrc                               # (Nix only) `use flake` for direnv / nix-direnv
AGENTS.md                            # environment rules, directory map, and CLI recipes
CLAUDE.md                            # pointer + slash-skill index for Claude Code
.claude/skills/autocrank-*/SKILL.md  # portable skills for Claude Code
.claude/settings.json                # PreToolUse (.evidence/ + verify-excerpt guards) + PostToolUse (check)
.agents/skills/autocrank-*/SKILL.md  # identical skills for Antigravity and OpenAI Codex
.agents/hooks.json                   # PostToolUse check + .evidence guard for Antigravity
project.toml                         # runners, PDF compiler, default drivers/effort, optional theme
conventions.toml                     # optional workspace-wide standing setup, [defaults], and shared notation (`expanded_tex` / `expanded_typst`)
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
  references.bib                     # auto-generated bibliography from cited Library sources and spools
  stash.toml                         # shelved card placements
  paper.pdf                          # local compiled PDF output
threads/<thread>/
  thread.toml                        # title, research question, mode, status, exports/imports
  conventions.toml                   # thread standing setup, [defaults], symbols/overrides, macros, expanded notation
  sources.toml                       # optional thread-local source overrides
  cards/                             # atomic cards (kind = claim | definition | example | dead_end)
  checks/                            # Python / Sage / Lean 4 scripts bound to cards
  formal/                            # optional Lean 4 files (hybrid and formal modes)
  notes/                             # Lab: scratch.md, explore-*.md trails, figures/, scripts/
.evidence/                           # CLI-owned JSON receipts, statement locks, and `_spools/` pin receipts (never edit by hand)
```

`.gitignore` ignores `.direnv/`, `.autocrank/`, `.autocrank-worktrees/`, `.ledger/`, `drivers.toml`, `library/blobs/`, `library/cache/`, `.lake/`, and build artifacts, **not** `.claude/` or `.agents/`. Collaborators get the exact same skills and hooks on `git clone`. Per-repo machine overrides (`local.toml`, `drivers.toml`, and trusted command approvals) live outside the repository under `~/.config/autocrank/repos/<repo-key>/`.

## 3. Check your environment and optional math tools

You do not need any external math tools or AI CLIs to start editing cards and viewing KaTeX proofs in the browser. When you want PDF page rendering, computational checks, or Lean 4 formal proofs, run:

```bash
autocrank doctor
autocrank doctor --probe   # also checks live CLI auth and model availability (zero generation tokens)
```

`autocrank doctor` checks installed CLI agents, API keys (warning if `ANTHROPIC_API_KEY` is exported alongside `claude`, which overrides Claude Pro/Max subscription OAuth), PDF tools (`pdftotext`, `pdftoppm`), and math runners (`python3`, `sage`, `gp`, `lean`, `lake`, `leanchecker`, `pdflatex`, `typst`), and prints grouped, OS-specific install commands for anything missing (or tells you which keys to add to `flake.nix` inside a Nix workspace). Passing `--probe` checks live CLI login status and reachable model catalogs without spending generation tokens, and works even outside a workspace.

To add or change Nix tools later, edit the `tools = [ ... ]` list in `flake.nix`:

```nix
# Available mkResearchShell tool keys:
# "python" "sympy" "numpy" "scipy" "mpmath" "pari" "sage" "lean4" "elan" "typst" "tex"
tools = [ "python" "sympy" "mpmath" "lean4" ];
```

`mkResearchShell` always bundles `autocrank`, `git`, `poppler-utils`, and `bubblewrap` on Linux (for offline Lab script and check sandboxing).

To override how a file extension runs (for example switching from standalone `["lean"]` to a Lake project `["lake", "env", "lean"]`), edit `[runners]` in `project.toml` or per-thread `thread.toml`:

```toml
[runners]
py = ["python3"]
sage = ["sage"]
gp = ["gp", "-q"]
sh = ["bash"]
lean = ["lean"]
```

Standard math runners and PDF compilers work out of the box. Any custom `[runners]` or `pdf_compiler` command committed in `project.toml` or `thread.toml` requires one-time local machine approval via `autocrank trust show` and `autocrank trust approve` before `autocrank` executes it.

## 4. Start and manage the local web app

```bash
autocrank serve                 # foreground (Ctrl+C to stop)
autocrank serve --background    # headless background mode (prints URL, PID, log path)
```

Open `http://127.0.0.1:8765` in your browser (pass `--port 8766` if running a second workspace alongside it). Tracked server metadata lives under your user state directory (`$XDG_STATE_HOME/autocrank/servers` or `~/.local/state/autocrank/servers`) and verifies process identity before signaling:

```bash
autocrank serve status                  # list running servers and prune stale entries
autocrank serve --replace               # stop an existing tracked server on the port and start here
autocrank serve restart [--port 8765]   # restart a running server in the background with its saved flags
autocrank serve stop [--port 8765 | --all]
```

Most sessions follow a short 4-step loop: **Orient** (`autocrank next` or Board **Frontier (`F`)**) → **Work the math** (cards, conventions, checks, statement locks) → **Audit & sign off** (blind referee + side-by-side PDF excerpt checks + human verify) → **Wrap up** (`## Notes`, `autocrank check`, `autocrank sync`).

You can run that loop with zero AI, hand-draft proofs while using agents only for checks/formalization, paste **Copy card context** / **Copy blind referee prompt** into any web chatbot, keep a coding agent open beside the browser, or drive everything headless from the CLI.

Joining an existing team repository instead of starting a new one? See [Team workflow & sharing](./sharing.md#2-joining-an-existing-math-repository-collaborator-quickstart).

Next: read the full 4-step loop and five ways to work in [Workflows](./workflows.md), or see how coding agents and web chatbots interact with the repo in [Agents](./agents.md).
