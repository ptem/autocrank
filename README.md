<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/brand/autocrank-wordmark-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="./assets/brand/autocrank-wordmark-light.svg" />
    <img alt="autocrank" src="./assets/brand/autocrank-wordmark-light.svg" width="320" />
  </picture>
</p>

`autocrank` is a local CLI and web UI for iterative math research. It builds as a single Rust binary and Nix flake with no Node or external CDN dependencies.

## What it does

- **Derives claim status from hashes and receipts.** `autocrank` computes each claim's status from SHA-256 Merkle hashes and CLI-owned JSON receipts under `.evidence/`. Editing `## Notes` leaves verdicts intact. Editing `## Statement`, `## Proof`, `proof_file`, referenced conventions, or upstream claims marks downstream claims stale.
- **Propagates taint across dependencies.** If an upstream claim has an open gap, or cites an unverified or unrefereed source, downstream badges stay amber (`tainted`) instead of green.
- **Selects verification mode per thread.** Set `mode` in `thread.toml` to `informal`, `hybrid`, or `formal`. Lean 4 checks run `#check` and `#print axioms`, rejecting `sorryAx` and any axiom outside `{propext, Classical.choice, Quot.sound}`, and support optional `fresh_checker = true` replay via `leanchecker --fresh <module>`.
- **Supports interactive and unattended loops.** `autocrank init` writes an `AGENTS.md` (and `CLAUDE.md` pointer) at the repo root so any agent living in the repo knows the `scout`, `falsify`, `develop`, and `referee` protocol and CLI commands directly, with no prompt copying. For unattended runs, `autocrank cook` works in an isolated git worktree and runs bound checks plus a fresh-context referee after every `develop` step.
- **Tracks routes and dead ends per thread.** `threads/<slug>/routes.toml` logs active, parked, dead-end, and succeeded approaches with concrete obstacles and revisit conditions, auto-injected into `scout`, `falsify`, and `develop` prompts (and kept hidden from the referee).
- **Runs deterministic referee pre-checks, whole-manuscript seam audits, and verdict consistency guards.** Before spending LLM tokens on a referee pass, `autocrank` blocks vacuous stubs, placeholders, and vague handwave phrases, flags unlinked convention macros, audits unused hypotheses and external definitions in the referee prompt, and deterministically demotes `PASS` if `CRITICAL_ERRORS` or `GAPS` is non-empty. For compiled `.tex`/`.typ` drafts, `autocrank manuscript verify` checks the standalone document with zero claim-card context and splits findings into `MUST_FIX` vs `IGNORABLE`.
- **Serves an offline 16:9 web workbench.** The binary embeds vendored HTMX and KaTeX assets. It uses a full-width three-column layout (claims and notes rail, split full-file editor and live KaTeX preview, and right-hand checks/referee/dependencies rail), supports opt-in in-browser PDF viewing, enforces per-launch CSRF and `Origin`/`Host` checks, and provides a `--read-only` flag that disables all mutating routes.

## Quick start

### Nix (NixOS, Linux, macOS)

```bash
# Initialize a workspace directly
nix run github:ptem/autocrank -- init --name my-research --thread main --mode hybrid

# Or start from a workspace template (python, hybrid, formal)
nix flake init -t github:ptem/autocrank#hybrid
nix develop
```

### Adding math tools via Nix

Keep the `autocrank` package small and list your project's computation or proof tools in the research repo's `flake.nix`:

```nix
{
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    autocrank.url = "github:ptem/autocrank";
  };

  outputs = { nixpkgs, autocrank, ... }: {
    devShells.x86_64-linux.default = autocrank.lib.mkResearchShell {
      system = "x86_64-linux";
      # Available keys: "python" "sympy" "numpy" "scipy" "mpmath" "pari" "sage" "lean4" "elan" "typst" "tex"
      tools = [ "python" "sympy" "mpmath" "pari" "lean4" ];
      extraPackages = pkgs: [ ];
    };
  };
}
```

### Without Nix (macOS / Linux)

Build with `cargo install --path .` (or `cargo build --release`) and set runner commands in `project.toml` (`python3`, `sage`, `gp`, `lake`, `pdflatex`, `typst`).

## Workspace layout

```text
AGENTS.md                        # repo-native protocol read by Antigravity / Claude Code / Codex / Gemini CLI
CLAUDE.md                        # pointer to AGENTS.md
project.toml                     # runners, PDF compiler, default drivers
library/
  index.toml                     # repo-wide papers/books catalog (citation, arxiv_id, provenance, sha256)
  excerpts/<source>/<thm>.md     # curated theorem excerpts verified side-by-side against PDFs
  blobs/                         # git-ignored PDFs and unpacked arXiv .tex sources
  cache/                         # git-ignored page-indexed text caches for born-digital PDFs
threads/<slug>/
  thread.toml                    # question, mode (informal | hybrid | formal), tools
  conventions.toml               # thread-scoped symbols and optional KaTeX macros
  sources.toml                   # optional thread-local source overrides
  routes.toml                    # active/parked/dead_end routes & obstacles (injected into prompts)
  claims/<slug>.md               # +++ TOML frontmatter +++ plus ## Statement / ## Proof / ## Notes
  checks/<slug>.py               # falsification or sanity scripts
  formal/<slug>.lean             # optional Lean 4 proof targets
  notes/                         # scratch.md or full .tex files (outside the state machine)
.evidence/<thread>/<claim>.json  # CLI-owned check, referee, and sign-off receipts
```

Short statements, short proofs, and scratch notes live in `.md` files and render live with KaTeX using any macros declared in `conventions.toml`. Long proofs and publishable writeups stay in standard `.tex` files; link them with `proof_file = "notes/proof.tex"` so `autocrank` hashes the `.tex` file, compiles it on demand with `-no-shell-escape`, and shows the PDF in the browser.

For external papers, `autocrank source add <arxiv-id>` downloads the PDF and unpacks raw `.tex` source into git-ignored `library/blobs/`. For scanned books or local PDFs (`autocrank source add ./book.pdf`), transcribe only the specific theorems you depend on into `library/excerpts/<source>/<thm>.md`, verify them side-by-side against the PDF page in the Library view, and cite them as `sources = ["<source>#<thm>"]`.

## Drivers (`~/.config/autocrank/drivers.toml`)

Configure official vendor CLIs for file-editing steps (`falsify`, `develop`) or `referee`, and HTTP APIs or local OpenAI-compatible servers for read-only steps (`scout`, `referee`):

```toml
[drivers.claude-code]
kind = "cli"
cmd = ["claude", "-p"]
stdin_prompt = true

[drivers.gemini-cli]
kind = "cli"
cmd = ["gemini"]
stdin_prompt = true

[drivers.codex-cli]
kind = "cli"
cmd = ["codex", "exec", "-"]
stdin_prompt = true

[drivers.gemini-api]
kind = "openai_compat"
base_url = "https://generativelanguage.googleapis.com/v1beta/openai"
model = "gemini-2.5-pro"
api_key_env = "GEMINI_API_KEY"

[drivers.openai-api]
kind = "openai_compat"
base_url = "https://api.openai.com/v1"
model = "gpt-4.1"
api_key_env = "OPENAI_API_KEY"

[drivers.anthropic-api]
kind = "anthropic"
model = "claude-sonnet-4-20250514"
api_key_env = "ANTHROPIC_API_KEY"

[drivers.ollama-local]
kind = "openai_compat"
base_url = "http://127.0.0.1:11434/v1"
model = "qwen2.5:32b"
```

## Example workflow

```bash
autocrank init --name demo --thread main --mode hybrid
autocrank doctor                                   # check installed CLIs, API keys, pdftotext, and runners
autocrank context main                             # compact orientation dump for a fresh agent chat
autocrank convention add main laplacian --symbol '$\mathcal{L}_G$' --def 'Normalized Laplacian' --macro '\cL=\mathcal{L}'
autocrank source find-theorem "Cheeger inequality graph Laplacian" # free live arXiv theorem search (leansearch.net)
autocrank source add 2412.04241                    # fetches arXiv metadata, PDF, and raw .tex
autocrank source add ./reiner-maximal-orders.pdf   # registers local/scanned PDF (git-ignored blob)
autocrank source add-excerpt reiner-maximal-orders "Theorem 18.7" --page 176 --ocr
autocrank source search "hereditary"               # searches excerpts, .tex sources, and PDF caches
autocrank new-claim main "Upper bound on spectral gap"
autocrank link main upper-bound-on-spectral-gap --conv laplacian --source reiner-maximal-orders#theorem-18-7
autocrank check
autocrank status
autocrank run-check main upper-bound-on-spectral-gap
autocrank route add main "Naive Selberg sieve" --status dead_end --obstacle "Parity barrier"
autocrank referee precheck main upper-bound-on-spectral-gap
autocrank referee run main upper-bound-on-spectral-gap --driver anthropic-api
autocrank manuscript verify main notes/paper.tex --driver anthropic-api
autocrank verify main upper-bound-on-spectral-gap --note "Checked every step"
autocrank digest
autocrank serve                    # local 16:9 workbench on 127.0.0.1:8765
autocrank serve --read-only        # read-only mode (mutating and cook routes disabled)
autocrank cook --thread main --max-steps 4 --dev-driver gemini-cli --referee-driver anthropic-api
```
