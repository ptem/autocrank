pub fn default_claude_md() -> String {
    r#"Read and follow `AGENTS.md` for all `autocrank` rules, CLI commands, and workflows.

Repo skills in `.claude/skills/`:
- `/autocrank-orient`: compact orientation summary, active blockers, dead ends, and next-step recommendation
- `/autocrank-ingest`: literature ingest and triage (default for adopted papers, textbooks, notes, talks, Stacks/Kerodon/Mathlib): register sources, optional tracked transcripts, shared conventions, selective verbatim `SRC` excerpts, optional `EX` sanity checks, zero `claim` cards
- `/autocrank-decompile`: proof audit and reconstruction (dedicated thread for 3+ audited lemmas or a full section/lecture): atomic prose-titled `claim` cards, `DEF`/`EX` cards, and Lean 4/Python falsification checks
- `/autocrank-explore`: structured divergent exploration in `notes/` without premature `claim` cards (optional charter setup, parallel lenses, optional full-cycle explore-and-triage sweep)
- `/autocrank-triage`: standalone adversarial S/A/B/C/D/F triage for exploration reports, existing cards, or external drafts and preprints (fast falsification, blind 5-line deflation, taste checks, invariant DB fingerprints, and single-dialect prior-art search)
- `/autocrank-referee`: blind fresh-context adversarial proof audit and Merkle-bound verdict recording
- `/autocrank-manuscript`: cross-thread manuscript assembly, local wording adaptation, and blind per-slot Statement Fidelity and Proof Audits
"#
    .to_string()
}

pub fn default_agents_md(project_name: &str) -> String {
    format!(
        r#"# {project_name}: Agent Instructions (`autocrank`)

This repository is managed by `autocrank`. All card verification states are derived from
SHA-256 Merkle hashes and CLI-owned receipts in `.evidence/`.

## Environment & workspace navigation

- **Running `autocrank` and math tools (Nix + non-Nix safe):**
  1. If `autocrank` and the needed math/PDF tools (`python3`, `lean`, `sage`, `gp`, `pdftoppm`, `pdftotext`, `pdflatex`, `typst`) are already on `PATH`, run `autocrank ...` directly.
  2. Otherwise, if `flake.nix` is present **and `nix` is installed**:
     - If `.direnv/` exists and `direnv` is on `PATH`, prefer `direnv exec . autocrank ...` (fast cached project shell).
     - Otherwise run `nix develop --command autocrank ...` (or `nix develop --command bash -c '...'` for pipelines/heredocs).
     - Always run `run-check`, `source add`, `source render-page`, and `compile-pdf` through the project shell whenever those runners live in `flake.nix`. Do not install packages globally.
  3. On non-Nix machines (`nix` not installed), ignore `flake.nix`/`.envrc` and use native `autocrank` and local runners directly.
- **Directory map:**
  - `project.toml`: project config, runners, optional `theme = "balmer"`
  - `conventions.toml`: optional workspace-wide shared notation, `standing_assumptions`, and `[defaults]` inherited by all threads
  - `spools.toml`: mounted read-only `.spool` reference packs (SQLite blobs live outside Git in `~/.local/share/autocrank/spools/`)
  - `threads/<thread>/thread.toml`: thread metadata (`title`, `question`, `mode`, `status = "active" | "settled" | "parked"`, `exports`, `imports`)
  - `threads/<thread>/cards/*.md`: atomic cards (`kind = "claim" | "definition" | "example" | "dead_end"`; `## Statement`/`## Definition`/`## Example`/`## Approach` + `## Proof`/`## Obstruction` hashed; `## Notes` unhashed)
  - `threads/<thread>/conventions.toml`: thread-local notation additions or overrides, KaTeX macros, `standing_assumptions`, `[defaults]`, and `source_notation` mappings
  - `threads/<thread>/checks/` & `formal/`: Python/Sage/PARI/Lean 4 checks bound in card frontmatter
  - `threads/<thread>/notes/`: `scratch.md`, optional `charter.md`, `explore-*.md` / `triage-*.md` reports (plus `scripts/` and `figures/`), and standalone `.tex`/`.typ` drafts
  - `manuscripts/<slug>/`: workspace-level manuscripts spanning threads (`paper.toml` outline, hash-fenced `paper.tex`/`paper.typ`, generated `references.bib`, `stash.toml`, compiled `paper.pdf`, optional one-way `gerby/` export)
  - `library/index.toml`, `library/excerpts/<source>/*.md`, & `library/transcripts/<source>.md`: registered sources (arXiv, DOIs, BibTeX, books, notes, Stacks/Kerodon/Mathlib, local PDFs), unified `SRC` theorem excerpts (`verbatim` statement + `locator`/`pages`, optional `context`, root `conventions`, unhashed `## Notes`, `suspect`), and optional git-tracked Markdown transcripts
  - `.evidence/`: CLI-owned JSON receipts (card checks/referee/sign-off + `.evidence/_excerpts/` + `.evidence/_spools/` content-bound pins; read-only for agents)
- **Live browser sync:** The user may already have `autocrank serve` open beside you. Your file edits
  and CLI receipt updates sync to the browser automatically; do not start another server unless asked.

## Hard rules

1. **Never edit `.evidence/` directly.** Only `autocrank run-check`, `autocrank referee run/record`,
   `autocrank lock-statement`, `autocrank manuscript verify`, and `autocrank verify` write receipts.
2. **Orient cheaply and steer the critical path:** run `autocrank context` (workspace-wide multi-thread map),
   `autocrank thread list|show|deps`, `autocrank next` (or `autocrank next --for <thread>/<card>` to focus
   strictly on a target theorem and its prerequisites; set unhashed priority via
   `autocrank card set-priority <thread> <card> high|normal|low`), `autocrank context <thread> [card]`
   (or `autocrank context <thread>/<card>`), and `autocrank check` instead of reading every file manually.
   Search library excerpts, `.tex`, tracked transcripts, and PDF caches with `autocrank source search "<query>"`.
3. **Never self-referee in the same chat session:** if you drafted or edited a card in the current
   conversation, do NOT grade your own proof with `autocrank referee record --verdict PASS`. Always
   run `autocrank referee run <thread> <card> --driver <driver>` (fresh process, zero chat history)
   or pass `autocrank prompt referee <thread> <card>` to a fresh zero-history subagent. After revising
   a statement, you can also run an opt-in blind statement-fidelity check via
   `autocrank referee fidelity <thread> <card> --against <git-ref>|--against-excerpt`.
4. **Respect statement locks and human-only lifecycle gates:** if a card is statement-locked (`LOCKED`),
   do NOT alter `## Statement` (or `## Definition`) without explicit user approval and
   `autocrank lock-statement --unlock`. Never alter a card's `lifecycle` (`parked`/`superseded`/`abandoned`),
   downgrade a `claim` via `kind`, edit `status` or `mode` on a `settled` thread's `thread.toml`
   (reopening via `autocrank thread reopen` is human-only), or edit source `provenance` in `library/index.toml` or `sources.toml`.
5. **Scratch-to-card workflow, four card kinds, and unified `SRC` excerpts:** keep rough brainstorming in
   `threads/<thread>/notes/scratch.md` or unhashed `## Notes`. Promote to `cards/` via
   `autocrank new-card <thread> "<title>" [--kind claim|definition|example|dead_end]` once concrete:
   - `claim` (default): theorems, lemmas, propositions **this project proves or audits** (requires checks + blind referee).
   - `definition`: multi-paragraph setups/constructions hashed into dependent `deps` (no proof/referee required).
   - `example`: worked examples, toy models, or computational sanity checks (including numerical surveys of external theorems).
   - `dead_end` (`DEAD`): pruned approaches, obstructions, and counterexamples (`deps` = branched from, `targets` = claims attacked; excluded from Frontier/referee and auto-injected into proving prompts).
   **External literature taken as fact belongs once in `library/excerpts/<source>/<slug>.md` (`SRC`), never duplicated into `claim` cards.**
   Cite `SRC` excerpts directly via `sources = ["<source>#<slug>"]`. Attach `context = [...]` (prerequisite excerpts in `library/`), workspace-root `conventions = [...]` (with `source_notation`), and unhashed `## Notes` on the excerpt. If you later suspect an error in a published result, flag it via `autocrank source suspect <source> <slug> [--reason "..."]` (pauses dependent Frontier and Cook runs; clearing `--clear` is human-only) and escalate it to an audited claim via `autocrank card from-excerpt <thread> <source>#<slug> [--rewire]`.
   **When asked to "import a paper / book / notes":** default to `/autocrank-ingest` (zero `claim` cards) or ask one question first: *"Take these results as adopted facts or skim (`/autocrank-ingest`), or audit/reconstruct their proofs (`/autocrank-decompile`)?"*
   Keep card titles in clean prose (put dense formulas and heavy TeX inside `## Statement`, not the title).
6. **Preserve working intuition before ending a chat:** `## Statement`/`## Definition`/`## Example`,
   `## Proof`, and `proof_file` are Merkle-hashed; `## Notes` is excluded. Before closing a long chat,
   distill key heuristics, source errata, or open `?` questions into `## Notes` or `notes/scratch.md`.
7. **Use CLI helpers for metadata, shared conventions, spools, threads, and cross-thread links:** put shared workspace
   notation in root `conventions.toml` (`autocrank convention add --shared ... [--expanded-tex '<full>']` or `autocrank convention promote <thread> <key>`),
   thread-specific overrides in `threads/<thread>/conventions.toml`, and standing assumptions or discrete `[defaults]` via
   `autocrank convention vocab`, `autocrank convention set-assumptions [--shared|<thread>] ...`, and
   `autocrank convention set-default [--shared|<thread>] <key>=<value>` (standalone Lab `.tex`/`.typ` drafts can opt in to
   a generated `_autocrank_macros.tex` / `_autocrank_macros.typ` sidecar via `\input{{_autocrank_macros}}` or `#import "_autocrank_macros.typ": *`).
   For read-only `.spool` reference packs (`spools.toml`), search across cards, excerpts, and spools with
   `autocrank search "<query>" [--spool <mount>]`, inspect items and 1-2 hop graphs with
   `autocrank show @<mount>/<id> [--proof] [--deps]` and `autocrank neighbors @<mount>/<id> --dir in|out|both --edge dep|link|both`,
   manage packs and the shared local cache with `autocrank spool add [<file>|<url>|sha256:<hex>]`, `list|fetch|pack|remove|bundle`, and `spool store list|prune`, link and pin `@<mount>/<id>` refs with
   `autocrank link <thread> <card> --auto @<mount>/<id>` (or `--sync-body --apply` after editing), flag questionable items with
   `autocrank suspect @<mount>/<id> --reason "..."`, and fork a spool item into a local card with
   `autocrank card adopt <thread> @<mount>/<id> [--rewire]`.
   Factor helper cards via `autocrank card extract <thread> <card> "<title>"`, relocate or extract threads without staling unchanged proofs via
   `autocrank card move` / `autocrank thread extract|merge|settle|export|park`, and wire local or cross-thread dependencies,
   excerpts, conventions, or Lean declarations via
   `autocrank link <thread> <card> --dep <card-or-other-thread/card> --source ... --conv ... [--lean-file ...] [--lean-decl ...]`.
8. **Honest source provenance, non-arXiv ingestion, transcripts & visual reading:** register any source via
   `autocrank source add`: arXiv IDs, DOIs (`10.xxxx/...`), `.bib` files, manual references (`--kind book|paper|notes|formal --citation "..."`), grouped references (`stacks:<TAG>`, `kerodon:<TAG>`, `mathlib:<Decl>`), direct PDF URLs, or local PDFs/folders (`--scanned` for scans or handwriting). Update bibliographic metadata on an existing source safely via `autocrank source edit <id> [--citation ... --force] [--kind ...] [--doi ...] [--url ...] [--identifier ...] [--note ...]` rather than hand-editing `library/index.toml` or re-adding with the same ID. Non-PDF files (slides, `.docx`, images, talks) are rejected with guidance: register the citation first, then convert to PDF (`autocrank source attach <id> <file.pdf> [--scanned]`) or attach a git-tracked Markdown transcript (`autocrank source attach-transcript <id> <transcript.md>`). Never hand-copy into `library/blobs/`. To hydrate missing PDFs after `git clone`, run `autocrank source fetch` (or `autocrank source fetch --from <dir>`). For dense or scanned PDFs without `.tex`, render pages with `autocrank source render-page <source> <pages> --dpi 180` (use `--dpi 250` to `300` for cramped formulas or handwriting) and read the PNGs visually rather than trusting `pdftotext`. Capture load-bearing statements with a single-quoted heredoc so TeX backslashes are never shell-escaped: `autocrank source add-excerpt <source> "<title>" --locator "..." --stdin <<'EOF'` (add `--ocr` for scanned PDFs).
   **Human-only gates:** `autocrank source verify-excerpt`, `autocrank source suspect --clear`, `autocrank source erratum --clear`, `autocrank source edit --clear-flags`, `autocrank source attach --force`, `autocrank spool trust`, `autocrank spool update`, `autocrank spool store prune --apply`, `autocrank suspect --clear`, `autocrank trust approve`, `autocrank trust revoke`, `autocrank verify`, `autocrank lock-statement --unlock`, `autocrank thread reopen`, and downgrading a `claim` via `autocrank card set-kind` are human-only (interactive TTY or `autocrank serve`). Leave newly transcribed excerpts in `draft`/`ocr_unverified` status (unless an exact `OpenedTex` theorem environment match auto-verifies them) and never flip `status = "verified"`, clear `suspect` or `scan_flags`, or alter `provenance` yourself.
9. **Separate check scopes & Lean axiom hygiene:** tag scripts in card frontmatter as `falsification`
   (actively tries to break the claim on small/boundary/non-abelian cases with non-trivial actions),
   `sanity` (auxiliary check or example computation), or `formal_proof` (Lean 4 target; forbid
   `sorry`/`admit`/custom axioms and verify `#print axioms` stays within `propext`, `Quot.sound`,
   `Classical.choice`). Bound check script sources are inlined into blind referee prompts for audit.
10. **Log dead ends and source typos:** whenever an approach stalls or a paper has a
    printed typo, record the concrete obstruction or counterexample as a `dead_end` card via
    `autocrank new-card <thread> "<title>" --kind dead_end --target <claim>` (downgrading an existing
    `claim` card via `autocrank card set-kind` is human-only; ask the user if you want to convert one)
    and note errata in the affected card's `## Notes`.
11. **Manuscript assembly, manuscript audits, Gerby export & team sync:** assemble cross-thread papers under `manuscripts/<slug>/` via `autocrank manuscript new|sync|compile|export-gerby` (or the Manuscript tab in `autocrank serve`), or export a whole workspace to Gerby via `autocrank export --gerby <dir>`. Before sharing or submitting any `.tex`/`.typ` writeup, run `autocrank manuscript precheck <slug>` and `autocrank manuscript verify <slug>` (or `<thread> notes/<paper>.tex` for standalone drafts) to audit with zero card side context. To sync with collaborators over Git without `.evidence/` or TOML registry conflicts, use `autocrank sync` (never force-push or hand-edit `.evidence/` during a merge).

## Workflows & repo skills

Portable skills are installed in both `.claude/skills/` (Claude Code) and `.agents/skills/` (OpenAI Codex & Antigravity):

- **`autocrank-orient`** (`/autocrank-orient`): Run `autocrank check`, `autocrank next`, and `autocrank context <thread>`,
  surface active blockers, dead ends, and open `?` questions, and recommend the next claim or action.
- **`autocrank-ingest`** (`/autocrank-ingest`): **Literature Ingest and Triage (default for background sources)**;
  register arXiv, DOI, BibTeX, books, notes, talks, Stacks/Kerodon/Mathlib, or local PDFs, optionally attach a tracked Markdown
  transcript, map shared `conventions.toml` (`--source-notation`) + `DEF` cards, capture selective verbatim `SRC` excerpts with
  `--locator`, `--context`, `--conv`, and unhashed `## Notes`, plus optional `EX` sanity checks (**zero `claim` cards**).
- **`autocrank-decompile`** (`/autocrank-decompile`): **Proof Audit and Reconstruction**; when auditing or reconstructing proofs
  from a paper, textbook section, or handwritten lecture notes line-by-line, create a **dedicated thread** whenever auditing 3+
  lemmas/theorems from one source, split audited proofs into atomic prose-titled `claim` cards, and bind Lean 4 + Python falsification checks.
- **`autocrank-explore`** (`/autocrank-explore`): **Divergent Research Exploration**; push past known results in `threads/<thread>/notes/`
  without creating premature `claim` cards, with optional charter setup (`notes/charter.md`), parallel computational lenses,
  minimal inline visuals, and an optional full-cycle sweep that auto-triages explorer output into one filtered report.
- **`autocrank-triage`** (`/autocrank-triage`): **Adversarial Novelty, Deflation, and Taste Triage**; audit exploration reports,
  existing cards, or external drafts and preprints into `S / A / B / C / D / F` tiers via fast falsification, blind 5-line deflation,
  taste checks, invariant DB fingerprinting, and single-dialect prior-art fan-out without mutating `cards/`.
- **`autocrank-referee`** (`/autocrank-referee`): **Blind Adversarial Referee**; run prechecks, invoke a fresh
  zero-history reviewer (`autocrank referee run` or `autocrank prompt referee` in a fresh read-only subagent),
  and record the verdict via `autocrank referee record`.
- **`autocrank-manuscript`** (`/autocrank-manuscript`): **Manuscript Assembly and Per-Slot Audits**; create and seed
  cross-thread notes or paper drafts (`manuscript new|seed|inspect|meta|set-prose|set-slot|sync`), attach reference-only
  `backing` helpers, run blind per-slot Statement Fidelity and Proof Audits (`fidelity`, `audit-proof`, or `prompt` + `record-*`),
  and verify the whole draft (`precheck`, `compile`, `verify`).

### Original research loop

- **Explore (`/autocrank-explore`):** Calibrate `notes/charter.md` (optional setup pass), check logged `dead_end` cards, and fan out computationally backed scouts in `threads/<thread>/notes/explore-<topic>.md` (zero `claim` cards yet). Use full-cycle sweep mode when you want automated explorers plus blind triage distilled into one filtered report.
  - **Offline Lab figures (`notes/figures/`):** Embed static `.svg`/`.png` or self-contained single-file `.html` interactive plots in trail Markdown as `![caption](figures/plot.html)`. Keep HTML figures 100% offline with inline CSS/JS/Canvas/SVG only: zero external CDN `<script src="https://...">`, `<link href="https://...">`, `@import`, or `fetch()` calls (sandboxed CSP blocks all network traffic).
- **Triage (`/autocrank-triage`) & Crystallize (`autocrank crystallize stage`):** Before promoting anything to `cards/` (or when auditing existing cards or an external draft), run cheap-to-expensive `S / A / B / C / D / F` triage: smoke-test (`F`), blind 5-line deflation and taste filter (`D`), invariant DB fingerprints and single-dialect prior-art search (`S / A / B / C`). For multi-card promotions from a trail, stage a reviewable plan with `autocrank crystallize stage <plan.json>` (`{{ "thread": "<t>", "trail_file": "explore-x.md", "triage_ref": "notes/triage-x.md", "rows": [{{ "action": "create_new", "slug": "...", "title": "...", "kind": "claim", "statement": "..." }}, {{ "action": "attach_check", "target_slug": "...", "source_script": "probe.py", "dest_name": "probe.py", "check_id": "sanity-probe", "kind": "sanity" }}] }}`) so the human reviews diffs and affected dependents in Lab (`autocrank crystallize preview` / `apply`), and ingest `A [Bridge]` / `C` prior art as `SRC` excerpts.
- **Falsify:** Try to break each promoted claim on small, boundary, or degenerate cases. Bind a runnable script
  under `threads/<thread>/checks/` with `kind = "falsification"` and run `autocrank run-check`.
- **Develop:** Develop the proof in `## Proof` (or `proof_file` `.tex`, or `formal/*.lean`), then run
  `autocrank check` and `autocrank run-check <thread> <claim>`.
- **Referee (fresh context ONLY):** Run `autocrank-referee` for a bug-report-only review without rewriting.
"#
    )
}
