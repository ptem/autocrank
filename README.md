<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/brand/autocrank-wordmark-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="./assets/brand/autocrank-wordmark-light.svg" />
    <img alt="autocrank" src="./assets/brand/autocrank-wordmark-light.svg" width="320" />
  </picture>
</p>

`autocrank` is a local CLI and offline web workbench for iterative mathematics research and paper decompilation. It builds as a single Rust binary and Nix flake with no Node runtime, no database, and no external CDN calls.

<p align="center">
  <img alt="autocrank workbench showing a claim card, rendered KaTeX proof, Lean 4 and Python PASS receipts, and upstream blockers" src="./docs/images/workbench-balmer-dark.png" width="960" />
</p>

## Documentation

Full guides and screenshots live at [ptem.github.io/autocrank](https://ptem.github.io/autocrank/) and in [`docs/`](./docs/index.md):

- [Overview & mental model](./docs/index.md) — Merkle hashes, `.evidence/` receipts, taint propagation, and unhashed `## Notes`.
- [Getting started](./docs/getting-started.md) — one-shot `autocrank init`, per-project Nix + `direnv` setup, non-Nix Cargo install, and `autocrank serve`.
- [Workflows](./docs/workflows.md) — step-by-step guides for **Paper decompilation** and **Original research**.
- [Working with agents](./docs/agents.md) — Claude Code and Antigravity repo skills, `direnv`-aware `.evidence/` and `check` hooks, blind refereeing, and optional `cook`.
- [The web workbench](./docs/workbench.md) — 16:9 layout, keyboard shortcuts (`[`, `]`, `Ctrl+S`), browser conventions editor, claim lifecycle controls, live disk sync, Library excerpt verifier, and `Default` / `Balmer` themes.
- [Sharing & collaboration](./docs/sharing.md) — static offline HTML export (`autocrank export`), hardened `--read-only` hosting (`--allow-host`, CSP), and Git sync.
- [CLI reference](./docs/cli-reference.md) — exact syntax for every subcommand and flag.

## What it does

- **Derives claim state from Merkle hashes and receipts.** Every card hashes its `## Statement`, `## Proof`, external `proof_file`, referenced conventions, referenced excerpts, and upstream claims. Check runs, blind referee verdicts, and human sign-offs live in `.evidence/` bound to that exact hash. Editing `## Notes` leaves verdicts intact; editing a premise marks downstream cards `Stale`.
- **Propagates taint.** If an upstream claim has an open gap or cites an unverified excerpt or scanned PDF, downstream badges stay amber (`Tainted`) instead of turning green.
- **Supports Python, Sage, PARI/GP, and Lean 4.** Per-thread verification modes (`informal`, `hybrid`, `formal`) separate `falsification`, `sanity`, and `formal_proof` checks. Lean 4 checks run `#check` and `#print axioms`, rejecting `sorryAx` and any axiom outside `{propext, Classical.choice, Quot.sound}`.
- **Integrates with your own agent harness.** `autocrank init` and `autocrank setup-harness` write `AGENTS.md`, `CLAUDE.md`, three portable skills (`autocrank-orient`, `autocrank-decompile`, `autocrank-referee`) into both `.claude/skills/` and `.agents/skills/`, and fast Rust hooks that block direct `.evidence/` edits and run `autocrank check` on thread/library edits.
- **Decompiles dense PDFs honestly.** `autocrank source add` fetches arXiv `.tex`/PDFs, direct PDF URLs, or local scans; `autocrank source render-page` renders dense pages to PNG for visual reading; `conventions.toml` maps refactored symbols back to `source_notation`; and the Library verifies verbatim excerpts side by side with the PDF.
- **Serves offline and exports static bundles.** `autocrank serve` runs a local 16:9 HTMX + KaTeX workbench with live disk sync, `Default` and Hydrogen `Balmer` themes, and hardened `--read-only` hosting (`--allow-host`, CSP, no outbound lookup proxies). `autocrank export --out ./site` writes a self-contained offline HTML bundle for zipping or GitHub Pages.

## Quick start

### With Nix (strict per-project isolation, zero global install)

```bash
# One command creates the folder, flake.nix, .envrc, project.toml, agent skills/hooks, and git repo
nix run github:ptem/autocrank -- init my-research --tools python,lean4 --theme balmer
cd my-research

# With direnv + nix-direnv (recommended):
direnv allow
autocrank serve

# Or with plain nix develop:
nix develop --command autocrank serve
```

### Without Nix (macOS / Linux)

```bash
cargo install --git https://github.com/ptem/autocrank
autocrank init my-research --theme balmer
cd my-research
autocrank doctor
autocrank serve
```

Install `poppler-utils` (`pdftoppm`, `pdftotext`) for PDF rendering and text indexing. See [Getting started](./docs/getting-started.md) for `mkResearchShell` tool keys, `direnv`, and `project.toml` runner setup.
