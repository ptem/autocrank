# autocrank

`autocrank` is a local CLI and browser application for unpacking existing papers and developing new math, whether you prove things by hand, run scripts, formalize pieces in Lean 4, or work alongside a coding agent.

A workspace is a plain git repository of Markdown, TOML, and code files. There is no hosted backend, database, or Node runtime; one Rust binary bundles KaTeX, fonts, and icons so everything renders offline.

![autocrank Card modal in dark mode showing the Discrete Cheeger inequality, a locked statement, passing Lean 4 and Python check scripts, prerequisites, and conventions](./images/workbench-dark.png)

## How `autocrank` keeps work consistent

Editing a definition or sign convention in a long paper often breaks lemmas downstream without anyone noticing until much later. `autocrank` tracks those dependencies mechanically through a SHA-256 Merkle graph.

Every claim, definition, or example hashes its statement, proof (inline or in an external `.tex` or `.typ` file), linked conventions, cited excerpts, and prerequisite hashes across threads. When anything upstream changes, dependent cards are flagged `STALE` automatically. Exploratory work under `## Notes` or inside the Lab directory (`threads/<thread>/notes/`) stays outside the hash and is omitted from blind referee packets, so you can jot down hunches and run probe scripts without invalidating finished proofs.

Card status comes from CLI-written receipts in `.evidence/` rather than hand-edited badges. Bound script runs, Lean 4 checks, blind referee verdicts, statement locks, and human sign-offs are all tied to the exact card hash they inspected. Human approval stays separate from agent work: an agent can draft proofs, run checks, invoke blind referees, and flag suspicious papers, whereas verifying a transcribed PDF quote against its source page, clearing a suspect flag, unlocking a locked statement, and recording human sign-off require a human terminal or browser action.

![Upstream change propagation diagram showing a definition edit marking a dependent claim stale and flagging downstream cards while Notes and Lab stay outside the hash](./images/diagram-propagation.svg)

## Working from the dependency graph

Both `autocrank next` and the browser Board read the dependency graph bottom-up. Unblocked leaves at the base of the graph surface first, and red blocker edges propagate downstream whenever a check fails, a referee finds a gap, or a cited source is flagged suspect.

Because papers, scratch exploration, proofs, and drafts share one repository, you can move between them without switching tools. Cited PDFs, arXiv sources, and mounted offline reference packs (spools) attach to the graph alongside `conventions.toml` notation, Lab notes, Python/Sage/PARI/Lean checks, blind referees, and compilable LaTeX or Typst manuscripts.

![Multi-thread Board showing character-sums, spectral-gap, and random-walks swimlanes, red blocker edges, pinned prerequisites and dependents, and rendered KaTeX in the preview drawer](./images/crank-board-workspace.png)

## Documentation map

Guides walk through everyday use:

- [Getting started](./getting-started.md) covers installation and a short worked example.
- [Cards and sources](./cards.md) explains card layout, the four everyday states, PDF excerpts, and spools.
- [Workflows](./workflows.md) outlines the daily loop, working with or without AI, bound checks, and blind audits.
- [The web app](./workbench.md) tours the Board, Card modal, Library, Lab, Conventions, Manuscript editor, Sync, and Stats views.
- [Agents](./agents.md) explains how to connect Claude Code, OpenAI Codex, or Antigravity, or paste context into a web chat.
- [Sharing and sync](./sharing.md) covers setting up a shared repository, onboarding collaborators, and resolving conflicts through `/sync`.

Reference pages list full details when you need them: [CLI reference](./cli-reference.md), [States and gates](./ref-states.md), [Config and permissions](./ref-config.md), [Hosting and CI](./ref-hosting.md), and [Spool format](./ref-spools.md).
