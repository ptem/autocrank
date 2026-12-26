<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/brand/autocrank-wordmark-dark-animated.svg" />
    <source media="(prefers-color-scheme: light)" srcset="./assets/brand/autocrank-wordmark-light-animated.svg" />
    <img alt="autocrank" src="./assets/brand/autocrank-wordmark-light-animated.svg" width="320" />
  </picture>
</p>

`autocrank` is a local application (CLI and browser) for deconstructing existing papers and working on new math. It keeps you honest whether you write by hand, run scripts, pair with a coding agent, or automate your work more aggressively.

Every claim in `autocrank` is hashed against its dependencies, notation, and references. If any hash-breaking changes upstream of it occur, any dependents will automatically be flagged stale.

<p align="center">
  <img alt="autocrank card view showing a locked theorem statement, proof, unhashed notes, and a bound Lean 4 check" src="./docs/images/workbench-dark.png" width="960" />
</p>

## Why?

Reading dense papers is effort-intensive, particularly with the advent of AI-assisted drafts (or fully slopped together papers). Asking an LLM can drop hypotheses or alter claims slightly, and a formal proof which compiles isn't enough if the statements within were otherwise changed or differ from the prose.

Plenty of mathematics work is routine enough to hand to scripts or an agent. `autocrank` tracks what changed and what was checked so these shortcuts maintain their usefulness without breaking the rest of your paper or leading you astray.

## How it works

An `autocrank` project is a standard git repository which splits claims, definitions, examples, and dead ends into plain Markdown files. Notes and scratch files are not hashed alongside statements and their dependencies or references.

Verbatim excerpts of theorems are tied to their source pages from papers, PDFs, or offline reference packs (which we call spools). Human-only approval gates cover manual PDF excerpt verification and dismissing scan flags (exact arXiv `.tex` theorem matches verify automatically). To rigorously check a paper before using its results, you may unpack its results into cards to audit or reprove yourself (or with the assistance of an LLM).

To prevent agents altering your work and weakening a claim needlessly, statements within cards can be locked. Every thread card (`CLAIM`, `DEF`, `EX`, `DEAD`) can have associated computational or formal checks (Python, Lean, etc.), and you can run blind referees which write to receipts bound to that card's current hash.

Until a scratch is worth being promoted into formal claims or definitions, exploratory work and scripts stay within your Lab notes.

Cards can also be used to assist in writing LaTeX/Typst drafts, either for notes or publication, with intelligent flagging of missing dependencies or epistemic issues.

```markdown
+++
title = "Frobenius multiplicity lower bound"
deps = ["normalized-laplacian"]
sources = ["bourgain-gamburd-2008#prop-3-2-escape"]
+++

## Statement
Let $p \ge 5$ be prime and $G_p$ be a connected symmetric Cayley graph...

## Proof
...

## Notes
Working intuition here stays outside the hash.
```

<p align="center">
  <img alt="autocrank dependency board showing threads, stale cards, and red blocker edges propagating downstream" src="./docs/images/crank-board-workspace.png" width="960" />
</p>

*The Board tracks dependencies across threads and flags downstream cards whenever something upstream changes or needs attention.*

## Quick start

Prebuilt binary (macOS, Linux, WSL; verifies `SHA256SUMS` and installs to `~/.local/bin`):

```bash
curl -fsSL https://raw.githubusercontent.com/ptem/autocrank/main/install.sh | sh
autocrank init my-research
cd my-research
autocrank serve
```

Or with Nix (isolated project shell):

```bash
nix run github:ptem/autocrank -- init my-research
cd my-research
direnv allow          # or: nix develop
autocrank serve
```

Open `http://127.0.0.1:8765` to browse the workspace, or start from the terminal:

```bash
autocrank source add 2401.12345          # arXiv ID, DOI, URL, or local PDF
autocrank new-card main "Base lemma"
autocrank next                           # list unblocked cards ready for work
```

From there you can work by hand, paste card context into a web chat, or point your coding agent at the folder (`autocrank init` writes `AGENTS.md`, skills, and hooks automatically).

See [Getting started](./docs/getting-started.md) for source builds, optional math tools (`autocrank doctor`), background serving, and upgrades.

## Docs

Full guides live at **[ptem.github.io/autocrank](https://ptem.github.io/autocrank/)** (source in [`docs/`](./docs/index.md)):

- [Overview](./docs/index.md) and [Getting started](./docs/getting-started.md)
- [Cards & sources](./docs/cards.md) and [Spools](./docs/spools.md)
- [Workflows](./docs/workflows.md) and [The web app](./docs/workbench.md)
- [Working with agents](./docs/agents.md) and [Team workflow & sharing](./docs/sharing.md)
- [CLI reference](./docs/cli-reference.md)

## License

Licensed under the [Mozilla Public License 2.0](./LICENSE).
