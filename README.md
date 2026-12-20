<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="./assets/brand/autocrank-wordmark-dark-animated.svg" />
    <source media="(prefers-color-scheme: light)" srcset="./assets/brand/autocrank-wordmark-light-animated.svg" />
    <img alt="autocrank" src="./assets/brand/autocrank-wordmark-light-animated.svg" width="320" />
  </picture>
</p>

`autocrank` is a local CLI and browser workbench for (a) understanding complex math papers and (b) developing your own proofs. Functional with any combination of working by hand, scripting tools, or coding agents.

Inside your project's git repo, `autocrank` hashes every claim with its dependencies, conventions, and sources. You can lock statements to prevent claims from weakening. Proofs can utilize blind refereeing, check scripts, and formalization for verification, and will be marked stale by upstream changes to prevent gaps in logic.

<p align="center">
  <img alt="autocrank Board" src="./docs/images/crank-board-workspace.png" width="960" />
</p>

## Why it exists

Reading inscrutable research papers can be exhausting and verifying that a hard argument is sound has only gotten harder, especially with the advent of slop papers. On its own, an LLM summary hides dropped hypotheses. A successful Lean compilation means little if someone or something quietly slipped in an unstated assumption three files upstream or weakened your conjecture.

At the same time, a good chunk of research work is mechanical enough to automate: index chasing, counterexample scripts, special case checks, and formalizing routine lemmas. The problem is keeping that automation from rotting the rest of your (and your collaborators') hard work.

## How it works

- You split a project into small cards (`CLAIM`, `DEF`, `EX`, `DEAD`), and `autocrank` hashes each card with its dependencies, linked notation (`conventions.toml`), and cited excerpts. When you edit a definition or sign convention, `autocrank` marks downstream cards `STALE` or `DEPS`. You log refuted approaches as `DEAD` cards (with optional runnable counterexample scripts) and keep rough scratch work in `## Notes` and `scratch.md` outside the hash.
- You store external literature (arXiv papers, DOIs, `.bib` entries, Stacks/Kerodon/Mathlib references, local PDFs, or Markdown transcripts) in the Library as `SRC` excerpts tied to exact pages or locators. Cite a theorem as accepted truth, record confirmed errata without breaking verbatim PDF verification, or unpack a proof into `CLAIM` cards to audit it yourself. Imported PDFs and TeX sources are scanned offline for leftover LLM artifacts or suspicious metadata (shown as non-blocking soft flags), and only you can mark excerpts verified or dismiss scan flags.
- You lock fixed theorem statements (`autocrank lock-statement`) so an agent cannot weaken what it is trying to prove. `autocrank` blocks agent shells from running human signoff or excerpt verification.
- You bind computation or verification scripts to any card, and `autocrank` writes JSON receipts under `.evidence/` tied to the exact card hash. When you run a blind referee, it starts in a fresh process with no prior chat history and reads both your proof and the check script source.
- You explore open questions in the **Research Lab** (`threads/<thread>/notes/`) with Read-first Markdown/KaTeX trails, offline interactive figures (`notes/figures/`), and browser-runnable probe scripts (`notes/scripts/`, isolated with Linux `bwrap` by default and failing closed when unavailable unless opted in via Settings), then graduate surviving ideas into `cards/` and `checks/` atomically via `autocrank crystallize` with diff and blast-radius review.
- You assemble verified cards across threads into compilable LaTeX or Typst papers in the **Manuscript** Proof Loom workbench (`manuscripts/<slug>/`) with inline prose, hash-tracked card sync, blind per-slot fidelity and proof audits, offline prechecks, blind whole-paper seam audits, and one-way Gerby / Stacks Project chapter + tag exports.
- You can export a static offline Crank Board (or run `autocrank serve --read-only`) so collaborators see which frontier cards are open before they clone. When working with a group, `autocrank sync` merges Git history, TOML registries, and `.evidence/` receipts conservatively.

## Quick start

Prebuilt binary (macOS, Linux, WSL; verifies `SHA256SUMS` and installs to `~/.local/bin`):

```bash
curl -fsSL https://raw.githubusercontent.com/ptem/autocrank/main/install.sh | sh
autocrank init my-research
cd my-research
autocrank serve
```

With Nix (isolated project shell):

```bash
nix run github:ptem/autocrank -- init my-research --tools python,lean4
cd my-research
direnv allow          # or: nix develop
autocrank serve
```

To build from source instead (requires Rust 1.88+), run `cargo install --git https://github.com/ptem/autocrank --locked`. Run `autocrank doctor` (or `autocrank doctor --probe` to check live CLI auth and models) anytime to see OS-specific install commands for optional PDF, Python, Sage, PARI/GP, or Lean 4 tools.

Each workspace is a self-contained folder (safe to move or delete without touching global state). `autocrank serve` runs in the foreground (`Ctrl+C` to stop); for headless sessions or multiple repos, use `autocrank serve --background`, `autocrank serve status`, `autocrank serve --replace`, `autocrank serve restart`, and `autocrank serve stop`.

**Upgrading later** (you do not need to re-run `init`): run `autocrank upgrade` (or `autocrank upgrade --check`) for prebuilt installs, `nix flake update autocrank` in a Nix workspace, or re-run `cargo install --git https://github.com/ptem/autocrank --locked`. Inside existing workspaces, run `autocrank setup-harness --force` (or pass `autocrank upgrade --refresh-harness`) to refresh `AGENTS.md`, skills, and hooks.

Open `http://127.0.0.1:8765`, pull in a paper or create a card, and work by hand, with a web chatbot, or with a coding agent:

```bash
autocrank source add 2401.12345          # arXiv ID, URL, or local PDF
autocrank new-card main "Base lemma"
autocrank next                           # list unblocked frontier cards
```

## Views

Card Studio modal (structured Markdown/KaTeX reading and editing with syntax highlighting and caret autocomplete, bound Lean 4 and Python checks, statement locks, and blind referee verdicts):

<p align="center">
  <img alt="autocrank Card Studio" src="./docs/images/workbench-dark.png" width="960" />
</p>

Research Lab (Read-first exploration trails, offline interactive figures, browser-runnable probe scripts, and atomic Crystallize promotion into cards):

<p align="center">
  <img alt="autocrank Research Lab" src="./docs/images/research-lab.png" width="960" />
</p>

Library source verifier (side-by-side comparison of transcribed `SRC` excerpts against the source page):

<p align="center">
  <img alt="autocrank Library" src="./docs/images/library-verifier.png" width="960" />
</p>

Manuscript workbench (Proof Loom canvas with Fisheye section ribs, orthogonal dependency brackets, inline LaTeX editing synced bidirectionally to `paper.tex`, per-slot fidelity and proof audits, Split PDF preview, offline prechecks, and one-way Gerby export):

<p align="center">
  <img alt="autocrank Manuscript" src="./docs/images/manuscript-editor.png" width="960" />
</p>

You can work entirely by hand, paste **Copy card context** or **Copy blind referee prompt** from any card into a plain web chatbot, or open the repo in a coding agent (Claude Code, OpenAI Codex, Antigravity, Gemini CLI, or pi). `autocrank init` adds `AGENTS.md`, skills, and edit hooks automatically. Optional Board **Cook** and **Cook card** actions let you run isolated-worktree passes directly from the dependency graph.

## Docs

Full guides live at **[ptem.github.io/autocrank](https://ptem.github.io/autocrank/)** (source in [`docs/`](./docs/index.md)):

- [Overview](./docs/index.md)
- [Getting started](./docs/getting-started.md): prebuilt binaries, Nix and `direnv`, `cargo` install, and optional math tools
- [Cards & sources](./docs/cards.md): Thread cards (`CLAIM`, `DEF`, `EX`, `DEAD`), Library cards (`SRC`), states, and manual vs automated actions
- [Workflows](./docs/workflows.md): the 4-step daily loop, five ways to work, reading papers, checks, and blind audits
- [Working with agents](./docs/agents.md): Claude Code, OpenAI Codex, Antigravity, Gemini CLI, web chatbots, and worker permissions
- [The web workbench](./docs/workbench.md): Board, Card Studio modal, Research Lab, Library verifier, Stats, and themes
- [Team workflow & sharing](./docs/sharing.md): collaborator setup, `autocrank sync`, CI, and static HTML export
- [CLI reference](./docs/cli-reference.md)

## License

Licensed under the [Mozilla Public License 2.0](./LICENSE).
