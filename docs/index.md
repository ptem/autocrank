[Home](./index.md) · [Getting started](./getting-started.md) · [Workflows](./workflows.md) · [Agents](./agents.md) · [Workbench](./workbench.md) · [Sharing](./sharing.md) · [CLI reference](./cli-reference.md)

# autocrank

`autocrank` is a local CLI and browser workbench for doing math with a mix of hand proofs, scripts, Lean 4, and coding agents without losing track of what is actually verified.

Everything lives in plain Markdown, TOML, and code files inside a normal Git repo. There is no hosted backend, no database, and no Node runtime. The tool builds as one Rust binary and bundles HTMX and KaTeX offline.

![autocrank workbench in Balmer dark mode showing a Kottwitz cohomology claim card, Lean 4 and Python PASS receipts, and upstream blockers](./images/workbench-balmer-dark.png)

## The mental model in 60 seconds

Most math projects break down in the same way: you edit a definition in lemma 2, forget that lemma 5 depended on the old sign convention, and three days later an LLM enthusiastically writes a proof on top of a broken assumption.

`autocrank` fixes that with four simple rules:

1. **Every claim card gets a Merkle hash.** `autocrank` hashes each card's `## Statement`, `## Proof`, optional external `proof_file`, referenced conventions, referenced excerpts, and upstream claim hashes. If any of those change, the claim hash changes.
2. **Working notes stay unhashed.** Anything under `## Notes` (or inside `notes/scratch.md`) is outside the hash. You can jot down intuition, open `?` questions, or paper typos without invalidating verdicts.
3. **Status comes from CLI receipts, never hand-edited badges.** Check runs, blind referee verdicts, and human sign-offs live as JSON receipts under `.evidence/`, bound to the exact claim hash they tested. Edit a premise, and downstream claims automatically turn `Stale`.
4. **Taint propagates downstream.** If an upstream claim has an open referee gap, or cites an unverified excerpt or scanned PDF, downstream claims stay amber (`Tainted`) instead of turning green.

## Two ways people use it

- **Paper decompilation:** Pull in a dense PDF or arXiv paper, render hard pages as PNGs so your agent can read subscripts directly, build a clean notation map in `conventions.toml`, split a long proof into atomic cards, and check the index-heavy parts in Python or Lean 4.
- **Original research:** Keep rough ideas in `notes/scratch.md`, log dead ends in `routes.toml` so future chats do not repeat them, promote concrete statements into claim cards, run falsification scripts first, and audit proofs with a fresh blind referee.

## Where to go next

- [Getting started](./getting-started.md) — install `autocrank`, initialize a workspace, and wire up Python, Sage, or Lean 4.
- [Workflows](./workflows.md) — step-by-step guides for paper decompilation and original research.
- [Agents](./agents.md) — point Claude Code, Antigravity, or another CLI harness at your repo using built-in skills and hooks.
- [Workbench](./workbench.md) — visual tour of the 16:9 browser UI, keyboard shortcuts, Library verifier, and themes.
- [Sharing](./sharing.md) — collaborate over Git, export a static offline HTML bundle, or host `--read-only`.
- [CLI reference](./cli-reference.md) — exact syntax for every subcommand and flag.
