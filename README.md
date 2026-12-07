<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/brand/autocrank-wordmark-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="./assets/brand/autocrank-wordmark-light.svg" />
    <img alt="autocrank" src="./assets/brand/autocrank-wordmark-light.svg" width="320" />
  </picture>
</p>

A local notebook and browser workbench for working through hard math papers and developing new proofs — with Python, Lean 4, and your own coding agent (Claude Code, Antigravity, etc.).

Everything is plain Markdown, TOML, and code inside a normal Git folder. No cloud account, no database, works offline.

<p align="center">
  <img alt="autocrank workbench showing a claim card, rendered math, passing Lean 4 and Python checks, and upstream dependencies" src="./docs/images/workbench-balmer-dark.png" width="960" />
</p>

## Why it exists

Long math projects fall apart in boring, predictable ways: you change a sign in lemma 2 and forget lemma 5 depended on it, you lose track of which paper notation maps to yours, or an LLM signs off on its own shaky proof.

`autocrank` keeps the bookkeeping honest:

- **Changes mark downstream proofs stale automatically.** Edit a statement, proof, or notation entry, and everything depending on it flags itself for re-checking. Scratch notes stay separate so you can jot down intuition freely.
- **Checks and reviews come from real runs.** Bind Python, Sage, PARI/GP, or Lean 4 scripts to any claim card, and run blind adversarial reviews in a fresh context so an agent never grades its own work.
- **Read dense PDFs without guessing.** Pull in arXiv papers or PDF URLs, render dense pages as images, keep a clean notation glossary mapped back to the paper, and check excerpts side by side with the PDF.
- **Works with the agent you already use.** Each project includes built-in skills and fast checks for Claude Code and Antigravity. Open the project folder in your agent, keep the browser open beside it, and watch changes sync live.
- **Easy to share.** Collaborate over Git, export the whole project as a standalone offline HTML site, or run a read-only web view.

## Quick start

### With Nix (isolated per project)

```bash
nix run github:ptem/autocrank -- init my-research --tools python,lean4 --theme balmer
cd my-research
direnv allow          # or: nix develop
autocrank serve
```

### Without Nix (macOS / Linux)

```bash
cargo install --git https://github.com/ptem/autocrank
autocrank init my-research --theme balmer
cd my-research
autocrank serve
```

Open `http://127.0.0.1:8765`, then open `my-research` in Antigravity or Claude Code.

## Docs

Full guides live at **[ptem.github.io/autocrank](https://ptem.github.io/autocrank/)** (and in [`docs/`](./docs/index.md)):

- [Overview](./docs/index.md)
- [Getting started](./docs/getting-started.md) — Nix + `direnv`, non-Nix install, and math tools
- [Workflows](./docs/workflows.md) — decompiling papers vs. original research
- [Working with agents](./docs/agents.md) — Claude Code & Antigravity skills, hooks, and blind reviews
- [The web workbench](./docs/workbench.md) — shortcuts, live sync, Library PDF verifier, and themes
- [Sharing](./docs/sharing.md) — offline HTML export, read-only hosting, and Git
- [CLI reference](./docs/cli-reference.md)
