# CLI reference

Every command accepts a global `--root <path>` flag to target a workspace outside the current directory. When omitted, `autocrank` searches upward from the current directory for `project.toml`.

## Workspace setup and health

| Command | What it does |
| --- | --- |
| `autocrank init [dir] [--name <name>] [--thread <slug>] [--mode informal\|hybrid\|formal] [--theme default\|balmer] [--tools python,lean4,...] [--nix\|--no-nix] [--no-git]` | Initialize a complete workspace in one step (defaults `--mode informal`, infers `--name` from `dir`, writes `flake.nix` + `.envrc` when `nix` is on `PATH` or `--nix`/`--tools` is set, defaults standalone `lean = ["lean"]` unless a Lakefile exists, installs skills and hooks, and initializes Git + stages `flake.nix`). |
| `autocrank setup-harness [--force]` | Install or refresh `AGENTS.md`, `CLAUDE.md`, `.claude/skills/`, `.agents/skills/`, `.claude/settings.json`, and `.agents/hooks.json`. |
| `autocrank trust show [--json]` / `autocrank trust approve` / `autocrank trust revoke` | Inspect, approve, or revoke machine-local trust in `~/.config/autocrank/repos/<key>/trust.toml` for custom `[runners]` or `pdf_compiler` commands in `project.toml`/`thread.toml`, Lean `lakefile.lean` files, and executable or build-flag `lakefile.toml` directives. |
| `autocrank doctor [--probe] [--json]` | Check installed CLI agents, API key env vars (including `agy-cli` BYOK settings and the active runner billing policy), `pdftotext`/`pdftoppm`, and math runners (`python3`, `sage`, `gp`, `lean`, `lake`, `leanchecker`, `pdflatex`, `typst`), and print grouped OS-specific install hints (or `flake.nix` keys). Pass `--probe` to check live CLI login status, reachable model catalogs, and local server context windows without spending generation tokens (safe outside a workspace); pass `--json` for machine-readable output. |
| `autocrank stats [--thread <slug>] [--json]` | Summarize local driver invocations, raw token counts (`input`, `cache_write`, `cache_read`, `output`), latency, and outcome counts from gitignored `.ledger/runs/` grouped by `(task, model, effort)`. |
| `autocrank check [--thread <slug>] [--strict-math]` | Validate schemas, links, shared/thread conventions, `proof_file` (and `#label` fragments), excerpts, statement locks, and workspace-wide DAG acyclicity. Also emits non-blocking `[WARN]` diagnostics for KaTeX syntax issues (in `.md` cards/notes and `conventions.toml`), bare registered source citations lacking `#<excerpt>` (`[bare_source_ref]`), and stale/modified-check receipts; pass `--strict-math` to exit non-zero on KaTeX warnings. |
| `autocrank next [--thread <slug>] [--for <thread>/<card>] [--json]` | Print the deterministic bottom-up frontier of unblocked actionable cards (Broken → RefereeGap → Stale → NeedsReferee → Untested, ties broken by effective priority and transitive `unblocks_count`) plus the human sign-off queue (`--json` emits `{ "frontier": [...], "signoff": [...] }`). Without `--thread`/`--for`, skips `parked` threads and non-broken `settled` threads. |
| `autocrank status [--thread <slug>] [--json]` | Print derived verification states, card kind tags (`[DEF]`/`[EX]`/`[DEAD]`), short Merkle hashes, statement lock status, lifecycle, and active flags. |
| `autocrank context [thread] [card]` | Print a compact workspace-wide multi-thread orientation map (when `<thread>` is omitted), a single thread overview (including prerequisite thread interfaces, cross-thread dependents, top `next` frontier, dead ends, and shared conventions), or one expanded card (`context <thread> <card>` or `context <thread>/<card>`, matching slug or unique title substring) with its transitive prerequisites and bound check tails. |
| `autocrank digest [--thread <slug>]` | Generate a deterministic Markdown summary of validated card states. |
| `autocrank audit [thread] [--thread <slug>] [--json] [--strict] [--all-affected]` | Generate a Merkle-bound audit report (claim verification breakdown, integrity errors and open blockers, statement revision timeline, transitive excerpt dependent counts capped at 50 `affected_cards` per row unless `--all-affected` is passed, referee scrutiny, check summary, and per-card `interface_hash` / `merkle_hash` / `statement_hash` in `--json`). Pass `--strict` to exit non-zero on any integrity error or open blocker. |

## Threads, cards, links, locks, and conventions

| Command | What it does |
| --- | --- |
| `autocrank new-thread "<title>" [--slug <slug>] [--question "<q>"] [--mode informal\|hybrid\|formal] [--import <thread>]` | Create a new scoped research thread under `threads/<slug>/` (defaults `--mode informal`; repeatable `--import`, alias `--uses`, declares prerequisite foundation thread imports in `thread.toml`). |
| `autocrank thread list [--status active\|settled\|parked] [--json]` | List workspace threads in topological order with lifecycle status, verification mode, separated claims-ready and definition/example progress, blockers, and public interface counts. |
| `autocrank thread show <thread> [--json]` | Inspect one thread's metadata, research question, explicit `exports`, cross-thread boundary cards, and prerequisite/dependent thread edges. |
| `autocrank thread edit <thread> [--title "<t>"] [--question "<q>"] [--mode informal\|hybrid\|formal] [--import <t>] [--unimport <t>]` | Update thread metadata or declared prerequisite foundation `imports` in `threads/<thread>/thread.toml` (refuses `--mode` changes on `settled` threads until reopened). |
| `autocrank thread deps [--json]` | Print the derived inter-thread dependency graph (topological order, left-to-right layers, active card-dep and declared-import edges, boundary cards, and mutual-coupling advisories). |
| `autocrank thread export <thread> <card...> [--remove]` | Add (or `--remove`) explicit public interface card slugs in `threads/<thread>/thread.toml` (`exports`; allowed on `settled` threads). |
| `autocrank thread settle <thread> [--allow-unrefereed] [--json]` | Mark a thread `settled` as a foundation module and bulk-lock all active card statements in `.evidence/` (refuses open blockers, and refuses unrefereed claims unless `--allow-unrefereed` is passed). |
| `autocrank thread reopen <thread> [--unlock-statements] [--json]` | Human-only interactive command to reopen a `settled` thread back to `active` (preserves individual statement locks unless `--unlock-statements` is passed). |
| `autocrank thread park <thread>` / `autocrank thread unpark <thread>` | Pause a thread (`status = "parked"`, excluding it from default workspace frontier while keeping incoming links valid) or return it to `active`. |
| `autocrank thread extract <thread> <card...> --into <new-slug> [--title "<t>"] [--question "<q>"] [--mode <m>] [--with-upstream] [--settle] [--allow-unrefereed] [--dry-run] [--json]` | Create a new foundation thread and relocate the selected card(s) (and optionally their in-thread prerequisites) into it, marking them as initial `exports` and optionally settling it. |
| `autocrank thread merge <src> <dst> [--delete-src] [--dry-run] [--json]` | Move all cards, exports, imports, and notes from `<src>` into `<dst>`, rewriting workspace references and thread imports (`--delete-src` refuses if unreferenced check, formal, or other leftover files remain). |
| `autocrank card move <thread> <card...> --to <dst> [--with-upstream] [--dry-run] [--json]` | Safely relocate card(s) to another thread without staling unchanged proofs: rewrites `deps`, `targets`, unhashed `## Notes`/`notes/*.md` wiki-links, and workspace manuscripts, promotes non-conflicting thread conventions to root `conventions.toml`, moves dedicated check/proof files and `.evidence/` receipts, and refuses settled threads or shared files. |
| `autocrank new-card <thread> "<title>" [--kind claim\|definition\|example\|dead_end] [--slug <slug>] [--dep <c>] [--source <ref>] [--conv <key>] [--target <c>] [--approach "<text>"] [--obstruction "<text>"] [--revisit-when "<text>"]` | Create an atomic card under `threads/<thread>/cards/<slug>.md` (`new-claim` is accepted as an alias), optionally wiring initial `--dep`, `--source`, and `--conv` links. `--target`, `--approach`, `--obstruction`, and `--revisit-when` populate `DEAD` (`dead_end`) cards. |
| `autocrank lock-statement <thread> <card> [--unlock]` | Lock (or human-only `--unlock`) a card's canonical statement hash inside CLI-owned `.evidence/` so silent edits trigger `LOCK!` and fail `autocrank check`. |
| `autocrank link <thread> <card> [--dep <card-or-thread/card-or-@spool/id>] [--target <card>] [--source <ref>] [--auto <@spool/id>] [--sync-body [--apply]] [--conv <key>] [--lean-file <path>] [--lean-decl <ident>] [--unlink]` | Add (or remove with `--unlink`) local, cross-thread, or `@spool/id` dependencies, `dead_end` targets, source/excerpt refs, conventions, and Lean file/declaration bindings in card frontmatter (`--auto` pins and classifies `@spool/id` into `deps` or `sources`; `--sync-body` checks `## Statement`/`## Proof` for unlinked `[[@spool/id]]` links). |
| `autocrank card set-lifecycle <thread> <card> active\|parked\|superseded\|abandoned` | Update card lifecycle disposition (`claim` is accepted as an alias for `card`). |
| `autocrank card set-priority <thread> <card> high\|normal\|low` | Set unhashed frontier scheduling priority on a card (inherited transitively across its prerequisites without changing Merkle hashes). |
| `autocrank card set-kind <thread> <card> claim\|definition\|example\|dead_end [--force]` | Convert a card's `kind` and rewrite its first non-fenced primary heading (preserving heading suffixes and `## Notes`). Refuses statement-locked cards, requires `--force` when converting a `claim` with inline `## Proof` or `proof_file` (keeping proof text intact), enforces human-only gating on `claim` downgrades, and rejects execution inside `AUTOCRANK_COOK_WORKER`. |
| `autocrank card from-excerpt <thread> <source>#<excerpt> [--slug <slug>] [--title "<t>"] [--lock] [--rewire] [--force]` | Create a `claim` card auditing an ingested Library `SRC` excerpt. Records `audited_excerpt` (separate from `sources` to prevent circularity and `suspect` deadlocks), seeds `## Statement` from the excerpt body (demoting non-fenced `##` headings), copies root and transitive context conventions (warning on thread shadows), and links direct prerequisite `context` excerpts in `sources`. Pass `--rewire` to switch direct active citers from `sources` to `deps` (`--force` overrides an existing card auditing that excerpt). |
| `autocrank card rewire-excerpt <thread>/<card> [--dry-run]` | After auditing an excerpt in `<thread>/<card>`, rewire all active cards citing its `audited_excerpt` from `sources` to `deps` pointing at `<thread>/<card>` (pass `--dry-run` to preview). |
| `autocrank card adopt <thread> <@spool/id> [--slug <slug>] [--rewire]` | Copy a mounted `@<spool>/<id>` item into an editable local card in `<thread>` (defaulting to the item's clean slug when available, or a title-derived slug) with provenance under `## Notes`, optionally rewiring active unlocked citers from `@<spool>/<id>` to the new card. |
| `autocrank card extract <thread> <source-card> "<title>" [--slug <slug>] [--kind claim\|definition] [--statement "<text>" \| --statement-file <path> \| --stdin] [--proof "<text>" \| --proof-file <path>] [--no-copy-conventions] [--conv <key>] [--copy-sources] [--source <ref>] [--dep <ref>] [--json]` | Factor a helper `claim` or `definition` card out of an existing card without rewriting source prose. Copies conventions by default (`--copy-sources` is opt-in), wires `<new-slug>` into unlocked source `deps`, refuses settled threads, dead ends, corrupt `.evidence/`, and locked definitions/examples (or `--kind definition` on a locked claim), and leaves locked `claim` cards completely untouched with follow-up `link`/`unlock` guidance. |
| `autocrank crystallize stage <plan.json \| -> [--json]` | Compute SHA-256 preconditions for a draft crystallize plan JSON and stage it under gitignored `.autocrank/lab/crystallize/` for Lab review (refused under `AUTOCRANK_COOK_WORKER`). |
| `autocrank crystallize preview (<plan.json> \| <thread> --trail <file>) [--json]` | Validate a staged or explicit crystallize plan in memory and print row diffs, blockers (`LOCKED`, settled threads, cycles, dead ends in `deps`, `notes/` imports), and exact transitive dependents marked stale. |
| `autocrank crystallize apply (<plan.json> \| <thread> --trail <file>) [--json]` | Atomically apply a validated crystallize plan into `cards/` and `checks/` (copying graduated scripts as independent `sanity` snapshots) and stamp `↳ On Board: [[slug]]` backlinks into the trail (refused under `AUTOCRANK_COOK_WORKER`). |
| `autocrank convention list [thread] [--shared]` | List merged effective conventions (standing assumptions, `[defaults]`, and symbols) for a thread (marking `[shared]` and `[overrides shared]`), or list workspace-root `conventions.toml` with `--shared` (or no thread). |
| `autocrank convention add <thread> <key> [--symbol '<tex>'] [--def '<text>'] [--tex '<exp>'] [--expanded-tex '<full>'] [--typst '<exp>'] [--expanded-typst '<full>'] [--origin '<ref>'] [--macro '\a=\b'] [--source-notation '<orig>']` | Add or update a thread convention (`--definition` is an alias for `--def`; `--tex '<exp>'` sets the expansion for `\<key>`, e.g. `--tex '\mathcal{O}'` for key `cO`; `--symbol`/`--def` are optional for cosmetic macro-only entries with `--tex`; `--expanded-tex` sets a Merkle-hashed full expansion shown on hover, in expanded mode, and to blind referees). Pass `--shared <key>` (without `<thread>`) to write workspace-root `conventions.toml`. |
| `autocrank convention promote <thread> <key>` | Promote a thread-local convention from `threads/<thread>/conventions.toml` into workspace-root `conventions.toml`. |
| `autocrank convention vocab` | Print the curated core `[defaults]` vocabulary keys and example tokens (opt-in; custom `<domain>.<key>` entries are always allowed). |
| `autocrank convention set-assumptions [<thread> \| --shared \| --source <id>] [--text '<text>' \| --clear] [--replace-root \| --append-root] [--dry-run] [--force]` | Set or clear ambient `standing_assumptions` on workspace root, a thread, or a library source. Reports affected, stale, and locked cards and refuses non-TTY edits that change locked card interfaces. |
| `autocrank convention set-default [<thread>] <key>=<val> \| --shared <key>=<val> \| --source <id> <key>=<val> [--unset] [--custom] [--dry-run] [--force]` | Set or remove a `[defaults]` convention pair on workspace root, a thread, or a library source. Reports affected, stale, and locked cards and refuses non-TTY edits that change locked card interfaces. |

## Checks, verification, and refereeing

| Command | What it does |
| --- | --- |
| `autocrank run-check <thread> <claim> [--check <id>] [--sandbox strict\|network\|off]` | Run bound Python/Sage/PARI/shell/Lean 4 checks (sandboxed offline by default) and record receipts in `.evidence/`. On `dead_end` cards, non-zero `falsification` exits record a `CX WITNESS` without failing the command. |
| `autocrank compile-pdf <thread> <rel-path> [--sandbox strict\|network\|off]` | Compile a `.tex` or `.typ` file inside the thread (sandboxed offline by default, `-no-shell-escape` for TeX; strips any `#label` fragment automatically). |
| `autocrank referee precheck <thread> <claim>` | Run offline deterministic prechecks (stubs, handwaves, unverified excerpts, unlinked macros, missing checks). |
| `autocrank referee run <thread> <claim> [--driver <name>] [--model <m>] [--effort low\|medium\|high\|max] [--skip-prechecks] [--no-eval] [--allow-api-billing] [--json]` | Run prechecks, invoke a locked-down blind referee driver (isolated tempdir, optional offline sandboxed Python/Sage scratchpad via `autocrank-eval` when `bwrap`/Seatbelt is available unless `--no-eval` is set, section-anchored quotes `[S:N]`..`[DIFF:N]`, anti-circularity `CHECK_AUDIT` with bounded check `stdout_tail` and `ContextBudgetReport`, unified `CHECK_MODIFIED` script diffs, and 1-shot parse or quote repair retry), enforce `PROOF_AUDIT`/`CHECK_AUDIT`/`EXCERPT_COVERAGE` sub-checks, append conservatively on the same hash (`FAIL > GAP > ABSTAIN > PASS`), and record `.evidence/` (`referee_history`, `eval_runs`) + `.ledger/runs/`. Pass `--allow-api-billing` to permit metered API or BYOK billing, or `--json` for structured machine-readable stdout. |
| `autocrank referee record <thread> <claim> [--verdict PASS\|GAP\|FAIL\|ABSTAIN] [--stdin] [--reviewer <name>] [--notes <text>]` | Record a referee verdict on the current Merkle hash (omit `--verdict` to parse a fenced `autocrank-verdict` block from piped stdin or `--stdin`; `--driver` is accepted as an alias for `--reviewer`; appends conservatively on the same hash). Recording `PASS` (including piped `--stdin`) requires an interactive human terminal outside agent shells; use `autocrank referee run` for automated `PASS`. |
| `autocrank referee fidelity <thread> <card> [--against <git-ref> \| --against-excerpt] [--driver <name>] [--model <m>] [--effort low\|medium\|high\|max] [--allow-api-billing] [--json]` | Run an opt-in blind statement-fidelity check comparing `BEFORE` vs `AFTER` statements (plus linked conventions and `Definition` dependencies, with proofs and notes stripped). Classifies `EQUIVALENT`, `STRONGER`, `WEAKENED`, `DIFFERENT`, or `ABSTAIN`, logs to `.ledger/runs/`, and records a fidelity check in `.evidence/` without changing verification state. Pass `--allow-api-billing` to permit metered API or BYOK billing, or `--json` for full structured stdout including unclipped `notes`. |
| `autocrank triage falsify <thread> <claim> [--driver <name>] [--model <m>] [--effort low\|medium\|high\|max] [--precheck] [--skip-prechecks] [--no-eval] [--allow-api-billing] [--json]` | Run strictly read-only Stage 1 proof-free adversarial falsification on a card statement (plus ambient scope, linked conventions, dependencies, cited excerpts/spools, and bound check scripts/outputs, omitting `## Proof`, `proof_file`, and `## Notes`). Uses optional sandboxed Python/Sage `autocrank-eval` turns unless `--no-eval` is set, emits `F \| SURVIVE \| ABSTAIN` (`autocrank-triage` block) decoupled from `CHECK_AUDIT`, logs to `.ledger/runs/`, and never mutates `.evidence/` or cards. Pass `--precheck` for statement-only offline validation, `--allow-api-billing` to permit metered API or BYOK billing, or `--json` for structured stdout. |
| `autocrank verify <thread> <claim> [--note "<text>"] [--waive-gap]` | Record human sign-off on the claim's current Merkle hash. Pass `--waive-gap` with a non-empty `--note` to waive an open `GAP` bound to its exact `finding_hash` (never waives `FAIL`). Signing off over `ABSTAIN` requires a non-empty `--note` (without `--waive-gap`). |
| `autocrank prompt [--role] scout\|falsify\|develop\|fix\|context\|referee\|triage-s1\|fidelity\|manuscript-fidelity\|manuscript-proof <thread-or-slug> [card-or-slot] [--against <git-ref> \| --against-excerpt]` | Print a self-contained prompt packet (accepts `--role <role>` as an optional flag alias for the positional role, and `<thread>/<card>` shorthand for card roles). `context` bundles one card (conventions, full card + `## Notes`, `proof_file` or scoped `proof_file#label`, prerequisites, compact `Used by`, cited excerpts, bound check results + sources, prior referee reports, linked dead ends) for pasting into a web chatbot or fresh session; `referee` strips `## Notes` and dead ends and inlines anchored check script sources, check diffs, and cross-thread conventions; `triage-s1` exports the proof-free Stage 1 falsification packet; `fix` packs the card, non-PASS referee reports, linked conventions, prerequisite statements, excerpts, and check sources; `fidelity` exports an isolated `BEFORE` vs `AFTER` statement comparison packet; `manuscript-fidelity` and `manuscript-proof` export blind per-slot manuscript audit packets for `<slug> <slot>` (zero card notes or dead ends). |

## Dead ends and legacy route migration

| Command | What it does |
| --- | --- |
| `autocrank new-card <thread> "<title>" --kind dead_end [--dep <c>] [--target <c>] [--approach "..."] [--obstruction "..."] [--revisit-when "..."]` | Create a pruned `DEAD` card linked to the premise it branched from (`--dep`) and the claim(s) it attacked (`--target`). |
| `autocrank migrate-routes` | Convert legacy `threads/<slug>/routes.toml` entries into `DEAD` cards (for `dead_end`/`parked` entries) and `notes/scratch.md` strategy notes (for `active`/`succeeded` entries), then remove the migrated `routes.toml` files. |
| `autocrank route list\|add\|set ...` | Legacy CLI helpers for workspaces still reading `threads/<thread>/routes.toml` prior to `migrate-routes`. |

## Reference library and excerpts

| Command | What it does |
| --- | --- |
| `autocrank source add [target...] [--id <slug>] [--kind book\|paper\|notes\|formal\|reference\|pdf\|arxiv] [--citation "<text>"] [--title "<t>"] [--doi <doi>] [--url <url>] [--identifier <id>] [--note "<text>"] [--transcript <file>] [--symlink] [--scanned] [--unrefereed] [--dry-run] [--json]` | Register one or more arXiv IDs/URLs, DOIs, `.bib` files, grouped references (`stacks:<TAG>`, `kerodon:<TAG>`, `mathlib:<Decl>`), manual references, direct PDF URLs, local PDFs, or folders of PDFs (deduplicates local PDFs by SHA-256 and arXiv papers by version-stripped base ID). Pass `--scanned` to skip noisy OCR extraction, `--unrefereed` for unrefereed preprints, `--transcript` to attach a tracked Markdown transcript, or `--dry-run` to preview without writing. |
| `autocrank source show <id \| id#slug> [--json] [--with-context] [--diff] [--tex-envs] [--digest]` | Inspect a registered library source or a single excerpt (`<id>#<slug>`): shows metadata, local blob size, transcript page coverage, scan flags, citing cards, unpacked `.tex` theorem environments (`--tex-envs`), closest `.tex` diff (`--diff`), self-contained context prompt (`--with-context`), or a page-1 triage digest (`--digest`). |
| `autocrank source render-page <source> <pages...> [--out <dir>] [--dpi 180]` | Render 1-indexed PDF page(s) (single page, range, or comma-/space-separated list such as `1,4,12-16` or `8-14 17-22`; max 40 pages per call) to PNG via `pdftoppm` (non-default DPIs cache under a `dpi-<dpi>/` subdirectory). |
| `autocrank source add-excerpt <source> "<title>" [--slug <slug>] [--pages "<range>"] [--page <n>] [--locator "<loc>"] [--ocr] [--context <ref>...] [--conv <key>...] [--standing-assumptions "<text>"] [--default <k=v>...] [--note "<text>"] [--body "<text>" \| --stdin \| --from-tex <label\|idx>]` | Create a curated excerpt under `library/excerpts/<source>/` with optional `--slug`, `--locator`, `--context`, `--conv`, inline hashed `--standing-assumptions` / `--default <k=v>` (keeps excerpt `draft` until human sign-off), and initial unhashed `--note`. Pass `--from-tex <label\|idx>` to copy a theorem environment directly from an unpacked arXiv `.tex` source (auto-verified as `OpenedTexExact` when inline scope is empty), or `--stdin <<'EOF'` for manual TeX. |
| `autocrank source edit-excerpt <source> <excerpt> [--title "<t>"] [--pages "<range>"] [--page <n>] [--locator "<loc>"] [--body "<text>" \| --stdin] [--add-context <ref>...] [--rm-context <ref>...] [--add-conv <key>...] [--rm-conv <key>...] [--standing-assumptions "<text>" \| --clear-standing-assumptions] [--default <k=v>...] [--unset-default <k>...] [--append-note "<text>"]` | Edit metadata, context/convention links, inline hashed standing assumptions or `[defaults]`, unhashed `## Notes`, or the verbatim statement of an existing excerpt without hand-editing TOML frontmatter. Preserves `.evidence/_excerpts/` verification receipts whenever the verbatim body and inline scope are unchanged. |
| `autocrank source remove <id \| id#slug> [--dry-run] [--force]` | Remove a library source (including blobs, cache, transcript, excerpts, and receipts) or a single excerpt, refusing live citations unless `--force` is passed. |
| `autocrank source merge <src> <dst> [--dry-run] [--json]` | Merge duplicate source `<src>` into `<dst>`, moving excerpts and receipts and rewiring card `sources`, `audited_excerpt`, and excerpt `context` references. |
| `autocrank source verify-excerpt [source] [<excerpt> \| --all] [--include-flagged] [--print-urls]` | Human-only interactive TTY command to mark one excerpt or `--all` clean pending excerpts verified against the source PDF (always blocks `suspect` excerpts until cleared; skips `erratum` excerpts unless `--include-flagged` is passed). Pass `--print-urls` to emit clickable `autocrank serve` Verify deep links without prompting. |
| `autocrank source suspect <source> <excerpt> [--reason "<text>"] [--clear]` | Flag a cited Library `SRC` excerpt as suspect (pauses dependent Frontier and Cook; `--reason` appends to unhashed `## Notes`), or human-only `--clear` to remove the suspect flag. |
| `autocrank source erratum <source> <excerpt> --note "<text>" [--superseded-by <thread/card>] \| --clear` | Record a confirmed published erratum (and optional superseding audited card) on a Library `SRC` excerpt without disturbing verbatim PDF verification, or human-only `--clear` to remove it (clearing or overwriting a `suspect` flag is human-only). |
| `autocrank source search "<query>" [--source <slug>...] [--tier meta\|excerpt\|tex\|transcript\|pdf-cache\|body] [--per-source <n>] [--offset <n>] [--limit 25] [--json]` | Search source metadata, excerpts, unpacked arXiv `.tex`, tracked transcripts, and PDF page text caches offline (`--tier body` restricts to `tex` + `transcript` + `pdf-cache`) with multi-term AND matching, repeatable `--source`, `--tier`, pagination (`--offset`, `--per-source`), and `--json` output. |
| `autocrank source fetch [slug...] [--from <dir>...] [--symlink] [--only arxiv\|url\|missing] [--rescan] [--offline] [--json]` | Re-download missing arXiv/URL sources (optionally filtered by source slugs or `--only`; pass `--offline` to skip remote downloads), match missing local PDFs by SHA-256 from `--from` folders, re-run artifact scans and build missing local PDF text caches with `--rescan`, and report any local PDFs still missing. |
| `autocrank source attach <id> <file.pdf> [--symlink] [--force] [--scanned]` | Attach a local PDF to an existing source ID in `library/index.toml` (verifies SHA-256 unless human-only `--force` is passed; `--scanned` forces `scanned_pdf` provenance and clears noisy `pdftotext` cache). |
| `autocrank source attach-transcript <id> <file> [--append] [--pages "<label>"]` | Attach (or `--append` with an optional `=== PAGE <label> ===` header) a UTF-8 Markdown or plain text transcript (`<= 5 MB`) to an existing registered source under tracked `library/transcripts/<id>.md`. |
| `autocrank source edit <id> [--citation "<text>"] [--kind <kind>] [--doi <doi>] [--url <url>] [--identifier <id>] [--note "<text>"] [--rename <new-id>] [--dry-run] [--clear-flags] [--force]` | Edit bibliographic metadata or `--rename` an existing library source (rewiring all cards, excerpts, and receipts; changing `--citation` requires `--force` when citing cards hold receipts; `--clear-flags` is human-only). |
| `autocrank source list [--format text\|json\|bibtex] [--status <status>] [--kind <kind>] [--thread <slug>] [--only flagged\|missing-blob\|unused\|pending] [--excerpts] [--limit <n>] [--offset <n>]` | List registered library sources and excerpts with filtering, pagination, and `text`, `json`, or macro-expanded `bibtex` output. |

## Spools and unified daily lookup

| Command | What it does |
| --- | --- |
| `autocrank spool add <file.spool\|url\|sha256:<hex>> [--as <name>] [--note "<text>"]` | Cache (or mount an already-cached `sha256:<hex>`) read-only SQLite `.spool` pack in `~/.local/share/autocrank/spools`, verify its logical `content_hash`, scan text fields, and register it in `spools.toml`. |
| `autocrank spool list [--json]` | List mounted spools in `spools.toml` with kind, version, trust level, cited pin count, and local hydration state. |
| `autocrank spool fetch [name] [--from <dir>...] [--offline]` | Hydrate missing `.spool` blobs from `--from` directories (matching exact `file_sha256` regardless of filename) or declared HTTPS `sources` URLs. |
| `autocrank spool update <name> [--from <file.spool>] [--dry-run]` | Update a mounted spool (human-only without `--dry-run`) and print a statement, convention, and retired-item diff alongside affected `STALE` and `LOCKED` cards. |
| `autocrank spool remove <name> [--force]` | Detach a spool from `spools.toml` and remove `.evidence/_spools/<name>.json` (refuses live citations without `--force` and human TTY). |
| `autocrank spool pack [threads...] -o <file.spool> [--name <slug>] [--version <v>] [--cite-key <key>] [--citation "<text>"] [--timestamp <ts>] [--include-notes]` | Pack settled (or named) threads free of blocking structural or suspect taints into a deterministic `.spool` file (rewriting internal `[[slug]]` links to `[[@self/<id>]]` and stripping unhashed `## Notes` unless `--include-notes` is passed) and print the handoff `autocrank spool add` command. |
| `autocrank spool import <input.jsonl\|-> -o <file.spool> [--name <slug>] [--kind corpus\|cards] [--version <v>] [--timestamp <ts>] [--strict-edges] [--allow-overrides] [--dry-run]` | Build a deterministic, indexed, verified `.spool` file from a JSONL interchange stream emitted by an external corpus converter (works outside a workspace; `--allow-overrides` accepts overlay patches and `--dry-run` validates without writing). |
| `autocrank spool lint <file.spool> [--strict] [--max-examples 5] [--json]` | Check a `.spool` file for broken accented math scripts, raw TeX prose leaks, code fences nested inside math, unbalanced delimiters, dangling `@self/<id>` links, self-recursive/cyclic/primitive scope macros (`self_recursive_scope_macro`, `cyclic_scope_macro`, `unsafe_scope_macro_primitive`), and scan flags (works outside a workspace). |
| `autocrank spool inspect <file.spool> [--sample 5] [--offset 0] [--strategy top\|random\|stratified] [--seed 1] [--kind <k>] [--chapter <ch>] [--has-diagram] [--full] [--id <id>] [--json]` | Inspect an unmounted `.spool` file's item counts, kind/chapter facets, duplicate titles, diagram stats, and sampled or targeted items (`--full` includes full statements, proofs, notes, and aliases for spot-checking; works outside a workspace). |
| `autocrank spool trust <name> [--revoke]` | Human-only interactive command to promote a mounted `cards` spool to `trusted` (displaying its SHA-256) or revert to `adopted` (`--revoke`). |
| `autocrank spool bundle --out <dir>` | Copy all hydrated mounted `.spool` blobs referenced by `spools.toml` into `<dir>` for offline sharing or archival. |
| `autocrank spool store list [--json]` | List all `.spool` blobs cached in the shared machine-local store (`~/.local/share/autocrank/spools`) with pack metadata, size, and workspace mount status (works outside a workspace). |
| `autocrank spool store prune [<sha256>...] [--unused-in-workspace] [--apply] [--json]` | Preview (dry-run by default) or delete cached `.spool` blobs from the shared machine-local store by SHA-256 prefix or relative to the current workspace (`--apply` is human-only and fails closed if `spools.toml` is invalid). |
| `autocrank search "<query>" [--spool <name>] [--limit 10] [--json]` | Search local cards, library excerpts, and mounted `.spool` packs in one compact output (10 rows by default). |
| `autocrank show <ref...> [--proof] [--deps] [--max-chars 2500]` | Show the statement/interface (and optional `--proof` / `--deps`) of one or more `<thread>/<card>`, `<source>#<excerpt>`, or `@<spool>/<id>` items. |
| `autocrank neighbors <@spool/id> [--dir in\|out\|both] [--edge dep\|link\|both] [--depth 1\|2]` | Traverse 1-2 hop dependency or wiki-link neighbors of a mounted spool item. |
| `autocrank suspect <ref> [--reason "<text>"] [--clear]` | Flag a `@<spool>/<id>` item or `<source>#<excerpt>` as suspect, or human-only `--clear` to remove the flag. |

## Manuscripts and whole-manuscript verification

| Command | What it does |
| --- | --- |
| `autocrank manuscript new <slug> [--title "<title>"] [--author "<name>"] [--engine tex\|typst] [--preset paper\|notes] [--thread <t> \| --for <t>/<card>] [--abstract "<text>"]` | Create a workspace-level manuscript under `manuscripts/<slug>/` (`paper.toml`, `paper.tex` or `paper.typ`, `references.bib`). Presets only configure initial files (`paper` uses `amsart` with an abstract; `notes` uses `article` without an abstract). |
| `autocrank manuscript seed <slug> (--thread <t> \| --for <t>/<card>) [--json]` | Seed active non-dead-end cards from a thread or a target card's prerequisites into an existing manuscript in topological dependency order. |
| `autocrank manuscript inspect <slug> [--json]` | Inspect sections, prose blocks, card slots (sync state, hashes, `env`, `display_title`, `backing`), dependency diagnostics, and offline precheck findings. |
| `autocrank manuscript meta <slug> [--title "<t>"] [--author "<name>" \| --clear-authors] [--abstract "<text>" \| --abstract-stdin \| --no-abstract]` | Update paper title, author list, and fenced abstract block in `paper.toml` and `paper.tex` / `paper.typ`. |
| `autocrank manuscript add-section <slug> "<title>" [--level 1\|2\|3] [--before <sec-id> \| --after <sec-id>] [--id <sec-id>] [--appendix]` | Add a section, subsection, subsubsection, or `\appendix` heading to `paper.toml` and sync `paper.tex` / `paper.typ`. |
| `autocrank manuscript edit-section <slug> <sec-id> [--title "<t>"] [--promote \| --demote] [--move-before <sec-id> \| --move-after <sec-id>] [--appendix true\|false]` | Rename, promote/demote, move, or toggle the appendix flag on an existing manuscript section. |
| `autocrank manuscript remove-section <slug> <sec-id> [--stash-prose]` | Remove a section subtree from the manuscript (returning placed cards safely to the unplaced pool and optionally stashing prose into `stash.toml`). |
| `autocrank manuscript place <slug> <thread>/<card> [--section <sec-id>] [--before <id> \| --after <id>] [--mode full\|statement\|proof\|sketch\|appendix] [--env <e>] [--with-prereqs] [--allow-duplicate]` | Place a card (or its missing transitive prerequisites via `--with-prereqs`, alias `--with-cone`) into a manuscript section at an exact position. |
| `autocrank manuscript move <slug> <slot-or-prose-id> [--section <sec-id>] [--before <id> \| --after <id>]` | Move a placed card slot or prose block between or within sections without losing prose or local overrides. |
| `autocrank manuscript remove <slug> <slot-or-prose-id> [--stash]` | Remove a placed card slot (and any paired deferred proof slot) or remove/stash a prose block. |
| `autocrank manuscript set-prose <slug> <prose-id> [--text "<t>" \| --file <p> \| --stdin] [--setup true\|false] [--section <sec-id>] [--before <id> \| --after <id>] [--label "<lbl>"]` | Create, reposition, or update a fenced prose block and optionally toggle its standing `setup` flag (hashed into dependent slot audits). |
| `autocrank manuscript set-slot <slug> <slot> [--mode <m> \| --defer-proof [--appendix-section <sec-id>] \| --undefer-proof] [--env <e>] [--display-title "<t>" \| --hide-title \| --clear-display-title] [--backing <t/c> \| --add-backing <t/c> \| --remove-backing <t/c> \| --clear-backing] [--statement "<t>" \| --statement-file <p>] [--proof "<t>" \| --proof-file <p>] [--splice-backing]` | Update a card slot's presentation mode (with full carryover and appendix proof deferral), environment, reference-only `backing` helpers, or inner LaTeX/Typst wording (with optional `--splice-backing`). |
| `autocrank manuscript list` | List all workspace-level manuscripts under `manuscripts/`. |
| `autocrank manuscript sync <slug> [--accept-clean \| --accept <slot> \| --keep-local <slot>] [--check]` | Synchronize fenced card blocks, macros, and `references.bib` from `paper.toml` (`--accept-clean` applies non-conflicting upstream updates; `--accept <slot>` / `--keep-local <slot>` resolve one slot; `--check` exits non-zero when stale or conflicting). |
| `autocrank manuscript export-bib <slug>` | Regenerate `manuscripts/<slug>/references.bib` from `library/index.toml`. |
| `autocrank manuscript export-gerby <slug> --out <dir> [--verified-only] [--include-backing]` | Export a workspace manuscript as a one-way Gerby / Stacks Project LaTeX chapter tree plus append-only 4-character base-36 `tags/tags` CSV (pass `--include-backing` to also emit attached `backing` helper cards). |
| `autocrank manuscript compile <slug> [--sandbox strict\|network\|off]` | Compile `manuscripts/<slug>/paper.tex` (with automatic `bibtex` and cross-reference passes when cited) or `paper.typ` to `paper.pdf` (sandboxed offline by default). |
| `autocrank manuscript precheck <slug \| thread rel-path>` | Run zero-token checks on a workspace manuscript or standalone thread draft (stubs, unresolved refs and wikilinks, leaked notes, leftover LLM artifacts, offline citation and imported-source hygiene, blocking slot fidelity/proof failures, and non-blocking warnings for unchecked overrides or `ABSTAIN`). |
| `autocrank manuscript fidelity <slug> [<slot> \| --all-modified] [--driver <name>] [--model <m>] [--effort low\|medium\|high\|max] [--allow-api-billing] [--json]` | Run a blind per-slot Statement Fidelity audit comparing the canonical card statement (plus transitive `DEF`s and conventions) against local slot wording under preceding preamble macros, `DEF` slots, and `setup = true` prose blocks, storing receipts in `.evidence/_manuscripts/_slots/<slug>.json`. Pass `--allow-api-billing` to permit metered API or BYOK billing, or `--json` for structured machine-readable stdout. |
| `autocrank manuscript audit-proof <slug> [<slot> \| --all-modified] [--driver <name>] [--model <m>] [--effort low\|medium\|high\|max] [--allow-api-billing] [--json]` | Run a blind per-slot Proof Audit checking local slot proof text against its manuscript statement (using the paired statement slot when mode is `proof`) given preceding placed statements, the canonical proof, and attached `backing` helper cards. Pass `--allow-api-billing` to permit metered API or BYOK billing, or `--json` for structured machine-readable stdout. |
| `autocrank manuscript record-fidelity <slug> <slot> [--verdict EQUIVALENT\|STRONGER\|WEAKENED\|DIFFERENT\|ABSTAIN] [--stdin] [--summary "<text>"] [--notes "<text>"] [--reviewer <name>] [--model <m>] [--effort <e>]` | Record a per-slot Statement Fidelity verdict produced by a fresh blind subagent (`autocrank prompt manuscript-fidelity`; piped stdin is auto-read when `--verdict` is omitted; `--driver` is accepted as an alias for `--reviewer`). |
| `autocrank manuscript record-proof <slug> <slot> [--verdict PASS\|GAP\|FAIL\|ABSTAIN] [--stdin] [--summary "<text>"] [--notes "<text>"] [--reviewer <name>] [--model <m>] [--effort <e>]` | Record a per-slot Proof Audit verdict produced by a fresh blind subagent (`autocrank prompt manuscript-proof`; piped stdin is auto-read when `--verdict` is omitted; `--driver` is accepted as an alias for `--reviewer`). |
| `autocrank manuscript verify <slug \| thread rel-path> [--driver <name>] [--model <m>] [--effort low\|medium\|high\|max] [--skip-prechecks] [--allow-api-billing] [--json]` | Audit a standalone manuscript with zero claim-card side context (`MUST_FIX` vs `IGNORABLE`) and log usage to `.ledger/runs/`. Enforces the configurable whole-manuscript audit character cap (`manuscript_char_cap` in Settings or `project.toml`, `0` = unlimited, default `700,000`, overridden by `AUTOCRANK_MANUSCRIPT_CHAR_CAP`) unless `--skip-prechecks` is passed. Pass `--allow-api-billing` to permit metered API or BYOK billing, or `--json` for structured machine-readable stdout. |
| `autocrank manuscript status <slug \| thread rel-path>` | Show the content-hashed verification status for a manuscript. |

## Web app, export, cook, upgrade, and hooks

| Command | What it does |
| --- | --- |
| `autocrank serve [--host 127.0.0.1] [--port 8765] [--read-only] [--allow-host <host>] [--replace] [--background \| -d]` | Run the local offline KaTeX web app in the foreground (`Ctrl+C` to stop) or detached in the background (`--background` / `-d`, printing URL, PID, and log path). Local edit mode assumes a single-user loopback host (use `--read-only` on shared multi-user machines). Pass `--replace` to stop a tracked server on that port before starting; repeat `--allow-host` for reverse-proxy domains. |
| `autocrank serve status [--json]` | List running `autocrank serve` instances (URL, PID, workspace, start time, log path) and prune stale entries. Works from any directory. |
| `autocrank serve stop [--port <port> \| --all]` | Verify process identity and gracefully stop a tracked `autocrank serve` instance (or all instances with `--all`). |
| `autocrank serve restart [--port <port>]` | Stop a running `autocrank serve` instance and relaunch it in the background with its saved flags and workspace. |
| `autocrank upgrade [--check] [--version vX.Y.Z] [--refresh-harness]` | Opt-in self-updater for prebuilt installs: resolves the target GitHub release, verifies `SHA256SUMS` over HTTPS, smoke-tests the binary, and swaps it atomically. Detects Nix store and Cargo/dev builds and prints their update command instead of overwriting. Pass `--refresh-harness` inside a workspace to refresh `AGENTS.md`, skills, and hooks with the new binary. |
| `autocrank sync [--status] [--pull-only] [--no-pull-main] [--allow-broken-lock] [--resolve <path> --keep mine\|theirs] [--abort]` | Sync local workspace edits with `origin`, auto-merging `.evidence/` and TOML registries, hydrating remote papers read-only, and printing a math changelog. Also supports resuming local-only merges (without `origin`) and preserving `--pull-only` mode across conflict resolution. |
| `autocrank export --out <dir> [--include-pdfs] [--include-notes] [--allow-unsafe-html-figures]` | Export a self-contained static offline HTML bundle (`--include-notes` adds raw Markdown trails and `notes/figures/*`, wrapping `.html` figures in a sandboxed `srcdoc` viewer unless `--allow-unsafe-html-figures` is passed; compiled `.tex`/`.typ` PDFs always export). |
| `autocrank export --gerby <dir> [--manuscript <slug>] [--verified-only]` | Export the whole workspace (topologically ordered threads and cards) or one manuscript to a one-way Gerby / Stacks Project LaTeX tree with append-only 4-character `tags/tags`. |
| `autocrank cook [--thread <slug>] [--claim <c> \| --for <card-or-thread/card>] [--max-steps 4] [--step-timeout-secs 1200] [--dev-driver <d>] [--referee-driver <d>] [--dev-model <m>] [--referee-model <m>] [--dev-effort <e>] [--referee-effort <e>] [--second-opinion-driver <d>] [--second-opinion-model <m>] [--second-opinion-effort <e>] [--allow-unattended] [--allow-api-billing] [--max-tokens <n>] [--max-cost <usd>] [--json]` | Run a bounded unattended loop in an isolated Git worktree (requires `--thread` or `--for`; `--for` runs the target card and its prerequisites bottom up across threads) with scoped `fix` prompts on gaps, built-in sandboxed native worker turns for local and HTTP drivers, automatic check + locked-down blind referee gates, optional cross-family second-opinion guard on cards with prior `GAP`/`FAIL` passes, immediate halt on `ABSTAIN`, oscillation detection, `.evidence/` + excerpt + `sources.toml` tamper guards, out-of-scope file reversion, and `.ledger/runs/` telemetry. Pass `--max-tokens <n>` or `--max-cost <usd>` (with machine-local `[pricing.<model>]` entries) to enforce exact token or spend ceilings and exit cleanly with code `3` when exhausted. First run on CLI workers requires local worker-permission opt-in (`--allow-unattended`, interactive `[y/N]`, or `/settings`; see [CLI permissions](./ref-config.md#unattended-cook-permissions)). Pass `--allow-api-billing` (or switch `/settings` -> Drivers & Sync -> API billing guard to Allow API keys) to permit metered HTTP API or BYOK CLI billing, and `--json` for structured JSON output (routing progress logs to stderr). |
| `autocrank cook diff <branch> [--stat] [--json]` | Inspect a cook branch without mutating the workspace: touched cards, referee/check status, unauthorized `.evidence/` tampering checks, integrity drift findings, diffstat, and unified patch (excluding `.evidence/`). Pass `--json` for structured JSON output. |
| `autocrank cook merge <branch> [--accept-drift] [--keep-branch]` | Safely merge a cook branch into the current workspace (auto-merging `.evidence/` and TOML registries). Refuses `AUTOCRANK_COOK_WORKER=1`, dirty linked worktrees, unauthorized `.evidence/` tampering, and unaccepted integrity drift (pass `--accept-drift` after reviewing `cook diff`; records accepted statement revision history when statements change; pass `--keep-branch` to preserve the branch ref). |
| `autocrank hook claude-pre-edit\|claude-pre-bash\|claude-post-edit\|agy-post-edit` | Deterministic JSON hook handler invoked by `.claude/settings.json` and `.agents/hooks.json` (hard structural blocks, manuscript `paper.toml` and fence validation, plus non-blocking scoped KaTeX/stale warnings). |
| `autocrank migrate-hashes` | Backfill content-bound `.evidence/_excerpts/` receipts and re-stamp legacy receipts when upgrading an older workspace. |
| `autocrank migrate-routes` | Migrate legacy `threads/<slug>/routes.toml` registries into `DEAD` cards and `notes/scratch.md`. |

## Common recipes

### Register sources, render pages, and add verbatim excerpts

```bash
autocrank source add 2412.04241
autocrank source add https://virtualmath1.stanford.edu/~rltaylor/kott5.pdf \
  --id kott5 \
  --citation "Jack Sempliner & Richard Taylor, Cocycles for Kottwitz Cohomology (kott5.pdf)"
autocrank source add ./local-scan.pdf --id reiner

# Render dense pages to PNG for visual reading:
autocrank source render-page kott5 76-85 --dpi 180

# Capture a verbatim excerpt with a single-quoted heredoc so TeX backslashes stay intact:
autocrank source add-excerpt kott5 "Lemma 8.2: Galois rigidifications" --pages "77-79, 83" --stdin <<'EOF'
State the verbatim definition or lemma here using the paper's notation.
EOF

# Human-only verification against the rendered PDF (or use the Library tab):
autocrank source verify-excerpt kott5 lemma-8-2-galois-rigidifications
```

### Add shared workspace and thread conventions

```bash
# Shared workspace convention (root conventions.toml):
autocrank convention add --shared split_field \
  --symbol '$L$' \
  --def 'Finite Galois splitting extension $L \supset K \supset F$.' \
  --source-notation 'D in kott5 §6-§8 (renamed from B ⊃ C ⊃ D ⊃ E ⊃ F)'

# Thread-local convention (threads/<thread>/conventions.toml):
autocrank convention add kottwitz-rigidification transfer_cocycle \
  --symbol '$\gamma_{K,u,\boldsymbol{\alpha}}$' \
  --def 'Transfer correction 1-cocycle $W_{L/F,\boldsymbol{\alpha}} \to \mathbb{A}_L^\times / L^\times$.' \
  --source-notation '$\gamma_{E,u,\boldsymbol{\alpha}}$ in kott5 §8.1 p. 76'
```

### Create typed cards, wire cross-thread links, and lock statements

```bash
autocrank new-card kottwitz-rigidification "Kottwitz cocycle triples and place-wise Galois action" \
  --kind definition --slug kottwitz-rigidification-setup
autocrank new-card kottwitz-rigidification "Lemma 8.2(13) [p. 83]: Norm transfer commutes with Galois twist" \
  --slug transfer-twist-commutation
autocrank new-card kottwitz-rigidification "Worked example: faithful D4 torus action and non-coboundary 2-cocycle" \
  --kind example --slug nonabelian-d4-faithful-action-example

autocrank link shim2-formalism rigidified-weil-group-functoriality \
  --dep shimura-datum-conventions \
  --dep kottwitz-rigidification/transfer-twist-commutation \
  --conv base_field --conv gal_total \
  --source shim2

autocrank lock-statement kottwitz-rigidification transfer-twist-commutation
```

### Log a dead end and bind checks in card frontmatter

```bash
autocrank new-card kottwitz-rigidification \
  "Strict commutation on raw representatives" \
  --kind dead_end \
  --target transfer-twist-commutation \
  --approach "Verify norm-transfer commutation directly on raw cocycle representatives." \
  --obstruction "False on raw representatives; the two sides differ by conjugation by A(sigma, u)."
```

In the card's `+++ ... +++` frontmatter:

```toml
[[checks]]
id = "lean-lemma-8-2-13"
kind = "formal_proof"
path = "checks/Lemma8_2_13.lean"
target = "Kott5.Lemma8213Context.lemma_8_2_13_full"

[[checks]]
id = "py-nonabelian-s3-d4"
kind = "falsification"
path = "checks/verify_lemma_8_2_13.py"
```

```bash
autocrank run-check kottwitz-rigidification transfer-twist-commutation
autocrank check
```

### Run second-opinion referee, waive a GAP, and audit a standalone manuscript

```bash
# Independent second opinion on the same Merkle hash:
autocrank referee run kottwitz-rigidification transfer-twist-commutation \
  --driver codex-cli --effort high

# Explicit finding-bound GAP waiver (human-only; FAIL is never waivable):
autocrank verify kottwitz-rigidification transfer-twist-commutation \
  --waive-gap --note "Boundary case p=2 excluded by ambient assumption"

# Standalone manuscript audit:
autocrank manuscript precheck kottwitz-rigidification notes/paper.tex
autocrank manuscript verify kottwitz-rigidification notes/paper.tex \
  --driver claude-code --effort high

# Bridge an ingested Library excerpt into an audited claim card and check statement fidelity:
autocrank card from-excerpt kottwitz-rigidification kott5#lemma-8-2-galois-rigidifications --lock
autocrank referee fidelity kottwitz-rigidification lemma-8-2-galois-rigidifications --against-excerpt
autocrank card set-kind kottwitz-rigidification kottwitz-rigidification-setup definition

# Generate a Merkle-bound audit report (fail CI on open blockers with --strict):
autocrank audit --thread kottwitz-rigidification
autocrank audit --json --strict
```
