# autocrank

Local-first, Merkle-verified iterative mathematics workbench packaged as a single Rust binary and Nix flake.

- **Derived epistemic state, never self-reported:** Claim status is computed purely from deterministic SHA-256 Merkle hashes and CLI-owned receipts in `.evidence/`. Editing `## Notes` preserves verdicts; editing `## Statement`, `## Proof`, `proof_file`, referenced conventions, or upstream lemmas automatically invalidates downstream claims.
- **Taint propagation:** Any upstream gap, unverified source, or unrefereed preprint demotes downstream badges to `tainted` (never green).
- **Per-thread verification modes:** Choose `informal`, `hybrid`, or `formal` (Lean 4) per thread. Lean checks run `#print axioms` + `#check` and reject `sorryAx` or custom axioms beyond `{propext, Classical.choice, Quot.sound}`.
- **HITL-first + bounded `cook`:** Export self-contained prompt packets (`scout`, `falsify`, `develop`, `referee`) and record verdicts from any chat/IDE, or run bounded unattended steps on an isolated git worktree (`autocrank cook`) where every `develop` step forces deterministic checks and a fresh-context referee pass.
- **Zero-bloat local UI:** Server-rendered HTML + vendored HTMX + vendored offline KaTeX embedded in the binary (zero Node/npm, zero CDN), full-file editor with live KaTeX preview, opt-in in-browser PDF preview, per-launch CSRF + Origin/Host checks, and `--read-only` mode for future private sharing.

---

## Quick start

### Nix (NixOS / Linux / macOS)

```bash
# Run directly from GitHub
nix run github:ptem/autocrank -- init --name my-research --thread main --mode hybrid

# Or scaffold a math workspace with composable tools (python, hybrid, formal)
nix flake init -t github:ptem/autocrank#hybrid
nix develop
```

### Adding tools (Python, SymPy, Sage, PARI/GP, Lean 4, TeX, Typst)

Keep `autocrank` itself tiny and declare math tools per project in your repo's `flake.nix`:

```nix
{
  inputs = {
    nixpkgs.url = "github:NixOS/nixpkgs/nixos-unstable";
    autocrank.url = "github:ptem/autocrank";
  };

  outputs = { nixpkgs, autocrank, ... }: {
    devShells.x86_64-linux.default = autocrank.lib.mkResearchShell {
      system = "x86_64-linux";
      # Pick any subset of: "python" "sympy" "numpy" "scipy" "mpmath" "pari" "sage" "lean4" "elan" "typst" "tex"
      tools = [ "python" "sympy" "mpmath" "pari" "lean4" ];
      extraPackages = pkgs: [ ];
    };
  };
}
```

### Non-Nix / macOS

Build with `cargo install --path .` (or `cargo build --release`) and configure runner commands directly in `project.toml` (`python3`, `sage`, `gp`, `lake`, `pdflatex`, `typst`).

---

## Workspace layout

```text
project.toml                     # runners, PDF compiler, default drivers
threads/<slug>/
  thread.toml                    # question, mode (informal | hybrid | formal), tools
  conventions.toml               # thread-scoped symbols + optional KaTeX macros
  sources.toml                   # load-bearing papers/preprints + typed provenance
  claims/<slug>.md               # +++ TOML frontmatter +++ + ## Statement / ## Proof / ## Notes
  checks/<slug>.py               # falsification or sanity scripts
  formal/<slug>.lean             # optional Lean 4 proof targets
  notes/                         # free-form scratch.md or full .tex papers (outside state machine)
.evidence/<thread>/<claim>.json  # CLI-owned receipts (checks, referee verdicts, human sign-offs)
```

- **Markdown + KaTeX vs. full LaTeX:** Put concise statements, short proofs, and scratch notes in `.md` (rendered instantly with offline KaTeX using macros from `conventions.toml`). Put heavy multi-page proofs or publishable papers in real `.tex` files, reference them via `proof_file = "notes/proof.tex"` in claim frontmatter (folded into the Merkle hash), and compile/view their PDF in-browser on demand.

---

## ToS-compliant drivers (`~/.config/autocrank/drivers.toml`)

`autocrank` never scrapes or proxies consumer web sessions. Configure official vendor CLIs (for editing roles `falsify`/`develop` or `referee`) and official APIs or local OpenAI-compatible servers (for read-only `scout`/`referee`):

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
kind = "open_ai_compat"
base_url = "https://generativelanguage.googleapis.com/v1beta/openai"
model = "gemini-2.5-pro"
api_key_env = "GEMINI_API_KEY"

[drivers.openai-api]
kind = "open_ai_compat"
base_url = "https://api.openai.com/v1"
model = "gpt-4.1"
api_key_env = "OPENAI_API_KEY"

[drivers.anthropic-api]
kind = "anthropic"
model = "claude-sonnet-4-20250514"
api_key_env = "ANTHROPIC_API_KEY"

[drivers.ollama-local]
kind = "open_ai_compat"
base_url = "http://127.0.0.1:11434/v1"
model = "qwen2.5:32b"
```

---

## Common commands

```bash
autocrank init --name demo --thread main --mode hybrid
autocrank new-claim main rees-lemma --title "Rees lemma for connective refined TC-"
autocrank check
autocrank status
autocrank run-check main rees-lemma
autocrank prompt referee main rees-lemma | pbcopy   # paste into Antigravity/Claude/ChatGPT
autocrank referee record main rees-lemma --reviewer antigravity < verdict.txt
autocrank verify main rees-lemma --note "Checked every step"
autocrank digest
autocrank serve                    # local workbench on 127.0.0.1:8765
autocrank serve --read-only        # read-only mode (all POST/cook routes disabled)
autocrank cook --thread main --max-steps 4 --dev-driver gemini-cli --referee-driver anthropic-api
```
