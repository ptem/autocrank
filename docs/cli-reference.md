[Home](./index.md) · [Getting started](./getting-started.md) · [Cards & sources](./cards.md) · [Workflows](./workflows.md) · [Agents](./agents.md) · [Workbench](./workbench.md) · [Sharing](./sharing.md) · [CLI reference](./cli-reference.md)

# CLI reference

Every command accepts a global `--root <path>` flag to target a workspace outside the current directory. When omitted, `autocrank` searches upward from the current directory for `project.toml`.

## Workspace setup and health

| Command | What it does |
| --- | --- |
| `autocrank init [dir] [--name <name>] [--thread <slug>] [--mode informal\|hybrid\|formal] [--theme default\|balmer] [--tools python,lean4,...] [--nix\|--no-nix] [--no-git]` | Initialize a complete workspace in one step (infers `--name` from `dir`, writes `flake.nix` + `.envrc` when `nix` is on `PATH` or `--nix`/`--tools` is set, defaults standalone `lean = ["lean"]` unless a Lakefile exists, scaffolds skills/hooks, and initializes Git + stages `flake.nix`). |
| `autocrank setup-harness [--force]` | Scaffold or refresh `AGENTS.md`, `CLAUDE.md`, `.claude/skills/`, `.agents/skills/`, `.claude/settings.json`, and `.agents/hooks.json`. |
| `autocrank doctor` | Check installed CLI agents, API key env vars (warning when `ANTHROPIC_API_KEY` overrides `claude` subscription OAuth), `pdftotext`/`pdftoppm`, and math runners (`python3`, `sage`, `gp`, `lean`, `lake`, `leanchecker`, `pdflatex`, `typst`). |
| `autocrank stats [--thread <slug>] [--json]` | Summarize local driver invocations, raw token counts (`input`, `cache_write`, `cache_read`, `output`), latency, and outcome counts from gitignored `.ledger/runs/` grouped by `(task, model, effort)`. |
| `autocrank check [--thread <slug>]` | Validate schemas, links, shared/thread conventions, excerpts, statement locks, and workspace-wide DAG acyclicity. Exits non-zero on errors. |
| `autocrank next [--thread <slug>] [--json]` | Print the deterministic bottom-up frontier of unblocked actionable cards (Broken → RefereeGap → Stale → NeedsReferee → Untested, ties broken by transitive `unblocks_count`). |
| `autocrank status [--thread <slug>] [--json]` | Print derived epistemic states, card kind tags (`[DEF]`/`[EX]`), short Merkle hashes, statement lock status, lifecycle, and active taints. |
| `autocrank context <thread> [card]` | Print a compact orientation dump for a thread (including top `next` frontier and shared conventions) or single card (matches slug or unique title substring). |
| `autocrank digest [--thread <slug>]` | Generate a deterministic Markdown summary of validated card states. |

## Threads, cards, links, locks, and conventions

| Command | What it does |
| --- | --- |
| `autocrank new-thread "<title>" [--slug <slug>] [--question "<q>"] [--mode informal\|hybrid\|formal]` | Create a new scoped research thread under `threads/<slug>/`. |
| `autocrank new-card <thread> "<title>" [--kind claim\|definition\|example] [--slug <slug>]` | Create an atomic card under `threads/<thread>/cards/<slug>.md` (`new-claim` is accepted as an alias). |
| `autocrank lock-statement <thread> <card> [--unlock]` | Lock (or `--unlock`) a card's canonical statement hash inside CLI-owned `.evidence/` so silent edits trigger `LOCK BROKEN` and fail `autocrank check`. |
| `autocrank link <thread> <card> [--dep <card-or-thread/card>] [--source <ref>] [--conv <key>] [--unlink]` | Add (or remove with `--unlink`) local or cross-thread dependencies, source/excerpt refs, and conventions in card frontmatter. Flags are repeatable. |
| `autocrank card set-lifecycle <thread> <card> active\|parked\|superseded\|abandoned` | Update card lifecycle disposition (`claim` is accepted as an alias for `card`). |
| `autocrank convention list [thread] [--shared]` | List merged effective conventions for a thread (marking `[shared]` and `[overrides shared]`), or list workspace-root `conventions.toml` with `--shared` (or no thread). |
| `autocrank convention add <thread> <key> --symbol '<tex>' --def '<text>' [--macro '\a=\b'] [--source-notation '<orig>']` | Add or update a thread convention (`--definition` is an alias for `--def`). Pass `--shared <key>` (without `<thread>`) to write workspace-root `conventions.toml`. |

## Checks, verification, and refereeing

| Command | What it does |
| --- | --- |
| `autocrank run-check <thread> <claim> [--check <id>]` | Run bound Python/Sage/PARI/shell/Lean 4 checks and record receipts in `.evidence/`. |
| `autocrank compile-pdf <thread> <rel-path>` | Compile a `.tex` or `.typ` file inside the thread (`-no-shell-escape` for TeX). |
| `autocrank referee precheck <thread> <claim>` | Run zero-token deterministic pre-checks (stubs, handwaves, unverified excerpts, unlinked macros, missing checks). |
| `autocrank referee run <thread> <claim> [--driver <name>] [--model <m>] [--effort low\|medium\|high\|max] [--skip-prechecks]` | Run pre-checks, invoke a locked-down single-turn referee driver (with 1-shot parse retry), enforce `PROOF_AUDIT`/`CHECK_AUDIT`/`EXCERPT_COVERAGE` sub-checks, append conservatively on same hash (`FAIL > GAP > PASS`), and record `.evidence/` + `.ledger/runs/`. |
| `autocrank referee record <thread> <claim> [--verdict PASS\|GAP\|FAIL] [--reviewer <name>] [--notes <text>]` | Record a referee verdict on the current Merkle hash (omit `--verdict` to parse a fenced `autocrank-verdict` block from stdin; appends conservatively on same hash). |
| `autocrank verify <thread> <claim> [--note "<text>"] [--waive-gap]` | Record human sign-off on the claim's current Merkle hash. Pass `--waive-gap` with a non-empty `--note` to waive an open `GAP` bound to its exact `finding_hash` (never waives `FAIL`). |
| `autocrank prompt scout\|falsify\|develop\|fix\|referee <thread> [card]` | Print a self-contained prompt packet. `referee` strips `## Notes` and routes and inlines numbered check script sources + cross-thread conventions; `fix` pre-packs the card, all non-PASS referee reports, linked conventions, upstream statements, excerpts, and check sources for turn-1 repair. |

## Routes and dead ends

| Command | What it does |
| --- | --- |
| `autocrank route list <thread>` | List routes in `threads/<thread>/routes.toml`. |
| `autocrank route add <thread> "<title>" [--slug <s>] [--status active\|parked\|dead_end\|succeeded] [--summary ...] [--obstacle ...] [--revisit-when ...] [--claim <c>]` | Add a strategy or dead end (`--claim` is repeatable). |
| `autocrank route set <thread> <route-id> --status <status> [--summary ...] [--obstacle ...] [--revisit-when ...]` | Update an existing route entry. |

## Reference library and excerpts

| Command | What it does |
| --- | --- |
| `autocrank source add <target...> [--id <slug>] [--citation "<text>"] [--symlink]` | Register one or more arXiv IDs/URLs, direct PDF URLs, local PDFs, or folders of PDFs (folder scan deduplicates by SHA-256). |
| `autocrank source render-page <source> <pages> [--out <dir>] [--dpi 180]` | Render 1-indexed PDF page(s) (e.g. `83` or `76-85`) to PNG via `pdftoppm`. |
| `autocrank source add-excerpt <source> "<title>" [--pages "<range>"] [--page <n>] [--ocr] [--body "<text>" \| --stdin]` | Create a curated excerpt under `library/excerpts/<source>/`. Prefer `--stdin <<'EOF'` for TeX. |
| `autocrank source verify-excerpt <source> <excerpt>` | Human-only interactive TTY command (shows excerpt preview and prompts for confirmation; rejects non-TTY and agent shells) to mark an excerpt verified against the source PDF. |
| `autocrank source search "<query>" [--source <slug>] [--limit 25]` | Search excerpts, unpacked arXiv `.tex`, and PDF page text caches offline. |
| `autocrank source find-theorem "<statement>" [--limit 5] [--json]` | Search verbatim arXiv theorem statements via `leansearch.net` (free, no API key). |
| `autocrank source fetch [--from <dir>...] [--symlink]` | Re-download missing arXiv/URL sources, match missing local PDFs by SHA-256 from `--from` folders, and list any local PDFs still missing. |
| `autocrank source attach <id> <file.pdf> [--symlink] [--force]` | Attach a local PDF to an existing source ID in `library/index.toml` (verifies SHA-256 unless `--force` is passed). |
| `autocrank source list` | List all registered sources and excerpts. |

## Whole-manuscript verification

| Command | What it does |
| --- | --- |
| `autocrank manuscript precheck <thread> <rel-path>` | Run zero-token checks on a standalone `.tex` or `.typ` draft (stubs, unresolved refs, leaked notes). |
| `autocrank manuscript verify <thread> <rel-path> [--driver <name>] [--model <m>] [--effort low\|medium\|high\|max] [--skip-prechecks]` | Audit a standalone manuscript with zero claim-card side context (`MUST_FIX` vs `IGNORABLE`) and log usage to `.ledger/runs/`. |
| `autocrank manuscript status <thread> <rel-path>` | Show the content-hashed verification status for a manuscript. |

## Web workbench, export, cook, and hooks

| Command | What it does |
| --- | --- |
| `autocrank serve [--host 127.0.0.1] [--port 8765] [--read-only] [--allow-host <host>]` | Run the local offline HTMX + KaTeX web workbench (repeat `--allow-host` for reverse-proxy domains). |
| `autocrank sync [--status] [--pull-only] [--no-pull-main] [--allow-broken-lock] [--resolve <path> --keep mine\|theirs] [--abort]` | Sync local workspace edits with `origin`, auto-merging `.evidence/` and TOML registries, hydrating remote papers read-only, and printing a math changelog. |
| `autocrank export --out <dir> [--include-pdfs]` | Export a self-contained static offline HTML bundle. |
| `autocrank cook --thread <slug> [--claim <c>] [--max-steps 4] [--step-timeout-secs 1200] [--dev-driver <d>] [--referee-driver <d>] [--dev-model <m>] [--referee-model <m>] [--dev-effort <e>] [--referee-effort <e>] [--allow-unattended]` | Run a bounded unattended loop in an isolated git worktree with pre-packed `fix` prompts on gaps, automatic check + locked-down blind referee gates, `.evidence/` + excerpt guards, out-of-scope file warnings, and `.ledger/runs/` telemetry. First run requires local worker-permission opt-in (`--allow-unattended`, interactive `[y/N]`, or `/settings`; see [CLI permissions](./agents.md#cli-permissions-what-each-mode-needs-and-how-to-manage-them)). |
| `autocrank hook claude-pre-edit\|claude-pre-bash\|claude-post-edit\|agy-post-edit` | Deterministic JSON hook handler invoked by `.claude/settings.json` and `.agents/hooks.json`. |
