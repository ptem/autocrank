<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/brand/autocrank-wordmark-dark.svg" />
    <source media="(prefers-color-scheme: light)" srcset="./assets/brand/autocrank-wordmark-light.svg" />
    <img alt="autocrank" src="./assets/brand/autocrank-wordmark-light.svg" width="320" />
  </picture>
</p>

A local notebook and browser workbench for working through hard math papers and developing new proofs — with Python, Lean 4, and your own coding agent (Claude Code, OpenAI Codex, Antigravity, etc.).

Everything is plain Markdown, TOML, and code inside a normal Git folder. No cloud account, no database, works offline.

<p align="center">
  <img alt="autocrank workbench showing a card, rendered math, Lean 4 and Python checks, statement lock, and upstream blockers" src="./docs/images/workbench-balmer-dark.png" width="960" />
</p>

<p align="center">
  <img alt="autocrank Crank Board showing a multi-thread dependency DAG with cross-thread wires, upstream cone highlight, and blast-radius inspector" src="./docs/images/crank-board-workspace.png" width="960" />
</p>

## Why it exists

Long math projects fall apart in boring, predictable ways: you change a sign in lemma 2 and forget lemma 5 (or another thread) depended on it, you lose track of which paper notation maps to yours, or an agent silently weakens a theorem statement or signs off on its own shaky proof.

`autocrank` keeps the bookkeeping honest:

- **Changes stale downstream proofs across threads automatically.** Organize work into `definition`, `claim`, and `example` cards with workspace-wide dependencies (`other-thread/card`), shared `conventions.toml`, and nLab-style `[[slug]]` wiki-links. Edit a definition, statement, proof, or notation entry, and everything depending on it marks itself stale. Scratch notes (`## Notes` and `notes/scratch.md`) stay unhashed.
- **Lock statements and keep excerpt verification human-only.** Run `autocrank lock-statement` (or click **Lock statement**) to pin a card's statement hash inside CLI-owned `.evidence/`. `autocrank source verify-excerpt` requires an interactive human TTY (or clicking Verify in the browser **Library**) and rejects agent shells, so agents cannot self-verify transcriptions.
- **Checks and locked-down blind reviews come from real runs.** Bind Python, Sage, PARI/GP, or Lean 4 scripts to any card. Built-in CLI referees run single-turn and locked down (for Claude Code: zero repo tools, strict MCP, empty setting sources, short system prompt, `DISABLE_PROMPT_CACHING=1`, configurable `--effort` and `--model`, preserving Pro/Max OAuth), inline every bound check script with line numbers, enforce `PROOF_AUDIT` / `CHECK_AUDIT` / `EXCERPT_COVERAGE` sub-checks, and support conservative **second-opinion** multi-verdict passes (`FAIL > GAP > PASS`). Genuine non-blocking `GAP`s can be explicitly waived via finding-bound human sign-off (`--waive-gap`; `FAIL` can never be waived).
- **See the whole dependency graph and next frontier.** `autocrank next` computes the bottom-up unblocked frontier; the offline **Board** view (`/graph` and `/t/{thread}/graph`) lays out every thread left-to-right with red blocker strings, 1-click card links, live in-place **Run referee** status lights, upstream cone / blast-radius highlighting, an inline KaTeX preview drawer, and frontier highlighting.
- **Read dense PDFs and share token/progress stats.** Pull in arXiv papers or PDF URLs, render dense pages as images, keep a two-tier notation glossary mapped back to the paper, tune themes/effort/preview width in two-tier `/settings`, and open `/stats` (next to **Settings**) or run `autocrank stats` to screenshot or copy Markdown/JSON summaries of workspace progress and gitignored `.ledger/runs/` token counts.
- **Works with the agent you already use.** Each project ships built-in instructions, skills, pre-packed scoped `fix` prompts, and fast hooks for Claude Code, OpenAI Codex, and Antigravity. Open the project folder in your agent, keep the browser open beside it, and watch changes sync live.
- **Easy to share.** Collaborate over Git via `autocrank sync` / `/sync`, export the whole project (including interactive Crank Boards and resolved `[[slug]]` links) as a standalone offline HTML site, or run a `--read-only` web view.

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

Open `http://127.0.0.1:8765`, then open `my-research` in Claude Code, OpenAI Codex, or Antigravity.

## Docs

Full guides live at **[ptem.github.io/autocrank](https://ptem.github.io/autocrank/)** (and in [`docs/`](./docs/index.md)):

- [Overview](./docs/index.md)
- [Getting started](./docs/getting-started.md) — Nix + `direnv`, non-Nix install, and math tools
- [Cards & sources](./docs/cards.md) — Thread cards (`CLAIM`, `DEF`, `EX`), Library cards (`SRC`), states, and automation vs manual controls
- [Workflows](./docs/workflows.md) — reading papers, formalizing steps, and proving new results in one loop
- [Working with agents](./docs/agents.md) — pointing Claude Code, OpenAI Codex, and Antigravity at your math repo
- [The web workbench](./docs/workbench.md) — Crank Board DAG audit view, shortcuts, live sync, Library verifier, and themes
- [Team workflow & sharing](./docs/sharing.md) — shared math repo setup, collaborator onboarding, PR CI, static HTML export, and `--read-only` hosting
- [CLI reference](./docs/cli-reference.md)
