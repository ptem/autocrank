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

Full guides and screenshots live in [`docs/`](./docs/index.md):

- [Overview & mental model](./docs/index.md) — Merkle hashes, `.evidence/` receipts, taint propagation, and unhashed `## Notes`.
- [Getting started](./docs/getting-started.md) — Nix flake or Cargo install, `autocrank init`, `mkResearchShell`, and `autocrank serve`.
- [Workflows](./docs/workflows.md) — step-by-step guides for **Paper decompilation** and **Original research**.
- [Working with agents](./docs/agents.md) — Claude Code and Antigravity repo skills, deterministic `.evidence/` and `check` hooks, blind refereeing, and optional `cook`.
- [The web workbench](./docs/workbench.md) — 16:9 layout, keyboard shortcuts (`[`, `]`, `Ctrl+S`), live disk sync, Library excerpt verifier, and `Default` / `Balmer` themes.
- [Sharing & collaboration](./docs/sharing.md) — static offline HTML export (`autocrank export`), `--read-only` hosting, and Git sync.
- [CLI reference](./docs/cli-reference.md) — exact syntax for every subcommand and flag.

## What it does

- **Derives claim state from Merkle hashes and receipts.** Every card hashes its `## Statement`, `## Proof`, external `proof_file`, referenced conventions, referenced excerpts, and upstream claims. Check runs, blind referee verdicts, and human sign-offs live in `.evidence/` bound to that exact hash. Editing `## Notes` leaves verdicts intact; editing a premise marks downstream cards `Stale`.
- **Propagates taint.** If an upstream claim has an open gap or cites an unverified excerpt or scanned PDF, downstream badges stay amber (`Tainted`) instead of turning green.
- **Supports Python, Sage, PARI/GP, and Lean 4.** Per-thread verification modes (`informal`, `hybrid`, `formal`) separate `falsification`, `sanity`, and `formal_proof` checks. Lean 4 checks run `#check` and `#print axioms`, rejecting `sorryAx` and any axiom outside `{propext, Classical.choice, Quot.sound}`.
- **Integrates with your own agent harness.** `autocrank init` and `autocrank setup-harness` write `AGENTS.md`, `CLAUDE.md`, three portable skills (`autocrank-orient`, `autocrank-decompile`, `autocrank-referee`) into both `.claude/skills/` and `.agents/skills/`, and fast Rust hooks that block direct `.evidence/` edits and run `autocrank check` on thread/library edits.
- **Decompiles dense PDFs honestly.** `autocrank source add` fetches arXiv `.tex`/PDFs, direct PDF URLs, or local scans; `autocrank source render-page` renders dense pages to PNG for visual reading; `conventions.toml` maps refactored symbols back to `source_notation`; and the Library verifies verbatim excerpts side by side with the PDF.
- **Serves offline and exports static bundles.** `autocrank serve` runs a local 16:9 HTMX + KaTeX workbench with live disk sync, `Default` and Hydrogen `Balmer` themes, and `--read-only` mode. `autocrank export --out ./site` writes a self-contained offline HTML bundle for zipping or GitHub Pages.

## Quick start

```bash
# Nix: start from a workspace template (python, hybrid, or formal)
nix flake init -t github:ptem/autocrank#hybrid
nix develop
autocrank init --name my-research --thread main --mode hybrid .
autocrank doctor
autocrank serve
```

Without Nix, install Rust (2024 edition) and run `cargo install --path .` (install `poppler-utils` for `pdftoppm` and `pdftotext`). See [Getting started](./docs/getting-started.md) for `mkResearchShell` and `project.toml` runner setup.
