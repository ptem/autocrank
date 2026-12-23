[Home](./index.md) · [Getting started](./getting-started.md) · [Cards & sources](./cards.md) · [Spools](./spools.md) · [Workflows](./workflows.md) · [Agents](./agents.md) · [Web app](./workbench.md) · [Sharing](./sharing.md) · [CLI reference](./cli-reference.md)

# autocrank

`autocrank` is a local CLI and browser app for doing math with a mix of hand proofs, scripts, Lean 4, and coding agents without losing track of what is actually verified.

Everything lives in plain Markdown, TOML, and code files inside a normal Git repo. There is no hosted backend, no database, and no Node runtime. The tool builds as one Rust binary and bundles KaTeX, fonts, and icons offline.

![autocrank Card modal in dark mode over the Board showing a spectral-gap card, Lean 4 and Python checks, statement lock, and Audit controls](./images/workbench-dark.png)

## The mental model in 60 seconds

Most math projects break down in the same way: you edit a definition in lemma 2, forget that lemma 5 (or a second thread) depended on the old sign convention, and three days later an agent builds a proof on top of a broken assumption.

`autocrank` fixes that with five rules:

1. **Every card gets a workspace-wide Merkle hash.** Cards live under `threads/<thread>/cards/*.md` with `kind = "claim"` (default), `"definition"`, `"example"`, or `"dead_end"`. `autocrank` hashes `## Statement` (or `## Definition` / `## Example`), `## Proof`, optional external `proof_file` (whole `.tex`/`.typ` file or scoped `path#label` fragment with transitively referenced macros), referenced shared or thread conventions, cited excerpts, and prerequisite card hashes, including cross-thread dependencies (`other-thread/card`). Cross-reference cards and excerpts anywhere in prose using nLab-style `[[slug]]` wiki-links (leaving math spans like `$\mathbb{Z}_p[[T]]$` untouched).
2. **Working notes and Lab trails stay unhashed.** Anything under `## Notes` or inside `threads/<thread>/notes/` (scratchpads, `explore-*.md` trails, offline figures, and probe scripts in **Lab**) stays outside the hash. You can jot down intuition, run exploratory scripts, or log open `?` questions without invalidating verdicts, then promote surviving ideas atomically via `autocrank crystallize`.
3. **Status comes from CLI receipts, never hand-edited badges.** Check runs, blind referee verdicts (including independent **second-opinion** passes aggregated conservatively under `FAIL > GAP > ABSTAIN > PASS`), statement locks, and human sign-offs (with optional finding-bound `--waive-gap` waivers; `FAIL` is never waivable) live as JSON receipts under `.evidence/`, bound to the exact card hash they tested. Edit a prerequisite, and dependent cards automatically turn `Stale`.
4. **Prerequisite issues propagate to dependents and excerpt verification stays human-only.** If a prerequisite claim has an open referee gap, a broken statement lock, a failed check, or an unverified excerpt or scanned PDF, dependent cards stay flagged (`DEPS` or `SRC?`) instead of turning green. Agents leave newly transcribed excerpts `draft`/`ocr_unverified` and cannot invoke `source verify-excerpt` (which requires a real human TTY or browser click). Definitions hash into dependent cards cleanly without requiring a proof of their own.
5. **Audit the whole graph bottom-up and measure token usage locally.** `autocrank next` lists the unblocked leaves ready for work, and `autocrank stats` summarizes raw per-run token counts captured locally in gitignored `.ledger/runs/`. The **Board** and **Project Map** views (`/graph`, `/graph/map`, and `/t/{thread}/graph`) plot the workspace DAG left-to-right with red blocker edges, click-to-pin dependency chains (prerequisites and dependents), live referee runs, and the full **Card** modal for reading, editing, diffing, and auditing cards in place.

![Multi-thread Board showing character-sums, spectral-gap, and random-walks swimlanes, dashed cross-thread edges, pinned prerequisites and dependents, and the preview drawer with in-place Run referee controls](./images/crank-board-workspace.png)

## One continuous research loop

Most real math work mixes reading dense papers with pushing past them into new claims and writing them up. `autocrank` keeps that whole loop in one workspace.

Pull in arXiv papers, DOIs, `.bib` files, Stacks/Kerodon/Mathlib references, local PDFs, or Markdown transcripts (with offline hygiene scanning on import), and map paper symbols into shared or thread-local `conventions.toml`. Explore open hunches with plots and probe scripts in **Lab**, extract setups into `definition` cards, and test edge cases with `example` cards and falsification scripts. Prove new `claim` cards across threads, lock fixed statements against drift, audit every proof and check script with a fresh blind referee, and assemble finished cards into compilable LaTeX or Typst papers in the **Manuscript** editor (or export a one-way Gerby / Stacks Project chapter tree).

## Where to go next

- [Getting started](./getting-started.md): install `autocrank`, initialize a workspace, and wire up Python, Sage, or Lean 4.
- [Cards & sources](./cards.md): direct guide to Thread cards (`CLAIM`, `DEF`, `EX`, `DEAD`), Library cards (`SRC`), states, visual cues, and automation vs human-only actions.
- [Spools](./spools.md): build, import, and convert read-only reference packs (`autocrank spool pack`, `autocrank spool import`, and the Stacks Project reference converter).
- [Workflows](./workflows.md): the 4-step daily loop, five ways to work (from zero AI to coding agents), reading papers, checks, and blind audits.
- [Agents](./agents.md): point Claude Code, OpenAI Codex, or Antigravity at your math repo using the seven built-in skills and deterministic hooks.
- [Web app](./workbench.md): tour of the Board and Project Map, Card modal, Lab, Conventions, Manuscript editor, Library verifier, and themes.
- [Team workflow & sharing](./sharing.md): set up a shared math repo, onboard collaborators, sync via `autocrank sync` / `/sync` (with conflict resolution screenshots), add PR CI, export static HTML, or host `--read-only`.
- [CLI reference](./cli-reference.md): exact syntax for every subcommand and flag.
