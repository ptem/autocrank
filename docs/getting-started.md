[Home](./index.md) · [Getting started](./getting-started.md) · [Workflows](./workflows.md) · [Agents](./agents.md) · [Workbench](./workbench.md) · [Sharing](./sharing.md) · [CLI reference](./cli-reference.md)

# Getting started

You can run `autocrank` with Nix (easiest way to keep Python, PARI/GP, Sage, and Lean 4 pinned per project) or build it directly with Cargo.

## 1. Install `autocrank`

### With Nix (Linux / macOS / NixOS)

Start from a ready-made flake template (`python`, `hybrid`, or `formal`):

```bash
mkdir my-math-project && cd my-math-project
nix flake init -t github:ptem/autocrank#hybrid
nix develop
```

Or run `autocrank` once without creating a flake first:

```bash
nix run github:ptem/autocrank -- init --name my-math --thread main --mode hybrid
```

### Without Nix (Cargo)

Install Rust (2024 edition), then build from a local checkout:

```bash
git clone https://github.com/ptem/autocrank.git
cd autocrank
cargo install --path .
```

If you want `autocrank source render-page` and automatic PDF text indexing, also install `poppler-utils` (`pdftoppm` and `pdftotext`).

## 2. Initialize a workspace

Run `autocrank init` inside your math repo (or pass a target directory):

```bash
autocrank init --name shimura-notes --thread main --mode hybrid .
```

Verification modes set what a thread expects before calling a claim clean:

- `informal` — computational checks (`python`, `sage`, `gp`, `sh`) plus blind referee review.
- `hybrid` — informal proofs plus optional Lean 4 formal checks where they pay off.
- `formal` — Lean 4 formal proofs required.

`autocrank init` creates:

```text
AGENTS.md                            # rules and CLI recipes for any coding agent
CLAUDE.md                            # short pointer + slash-skill index for Claude Code
.claude/skills/autocrank-*/SKILL.md  # portable skills for Claude Code
.claude/settings.json                # PreToolUse (.evidence guard) + PostToolUse (check)
.agents/skills/autocrank-*/SKILL.md  # identical skills for Antigravity
.agents/hooks.json                   # PostToolUse check + .evidence guard for Antigravity
project.toml                         # runners, PDF compiler, default drivers, optional theme
library/
  index.toml                         # papers and books catalog
  excerpts/                          # curated theorem/lemma excerpts
  blobs/                             # git-ignored PDFs and unpacked arXiv .tex
  cache/                             # git-ignored page text caches and rendered PNGs
threads/<thread>/
  thread.toml                        # title, research question, mode, tools
  conventions.toml                   # thread symbols, source_notation, KaTeX macros
  sources.toml                       # optional thread-local source overrides
  routes.toml                        # active, parked, dead_end, and succeeded routes
  claims/                            # atomic claim cards (+++ TOML frontmatter +++)
  checks/                            # Python / Sage / Lean 4 scripts bound to claims
  formal/                            # optional Lean 4 files (hybrid and formal modes)
  notes/scratch.md                   # free-form scratchpad outside the Merkle hash
.evidence/                           # CLI-owned JSON receipts (never edit by hand)
```

Notice that `.gitignore` ignores `library/blobs/`, `library/cache/`, `.lake/`, and build artifacts, **not** `.claude/` or `.agents/`. Your collaborators inherit the exact same agent skills and hooks on `git clone`.

## 3. Check your local environment

Run `autocrank doctor` to see which runners, PDF utilities, CLI agents, and API keys are available in your shell:

```bash
autocrank doctor
```

## 4. Add math tools to your project

### Using `mkResearchShell` in `flake.nix`

Keep the `autocrank` binary small and declare each project's math stack in that project's own `flake.nix`:

```nix
{
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    autocrank.url = "github:ptem/autocrank";
  };

  outputs = { nixpkgs, autocrank, ... }: {
    devShells.x86_64-linux.default = autocrank.lib.mkResearchShell {
      system = "x86_64-linux";
      # Available keys:
      # "python" "sympy" "numpy" "scipy" "mpmath" "pari" "sage" "lean4" "elan" "typst" "tex"
      tools = [ "python" "sympy" "lean4" ];
      extraPackages = pkgs: [ ];
    };
  };
}
```

`mkResearchShell` always includes `autocrank`, `git`, and `poppler-utils` (`pdftoppm` and `pdftotext`).

### Runner commands in `project.toml`

`project.toml` maps file extensions to shell commands. The defaults are:

```toml
[runners]
py = ["python3"]
sage = ["sage"]
gp = ["gp", "-q"]
sh = ["bash"]
lean = ["lake", "env", "lean"]
```

If you write standalone Lean 4 files without a Lake project (which check in ~200–400 ms with no Mathlib overhead), override `lean` in `project.toml` (or per thread in `thread.toml`):

```toml
[runners]
lean = ["lean"]
```

## 5. Start the local web workbench

```bash
autocrank serve
```

Open `http://127.0.0.1:8765` in your browser. Pass `--port 8766` if you want to run two projects side by side.

Next: pick your workflow in [Workflows](./workflows.md), or wire up Claude Code and Antigravity in [Agents](./agents.md).
