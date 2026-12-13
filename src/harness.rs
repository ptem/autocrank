use crate::merkle::evaluate_workspace;
use crate::model::{CardKind, EpistemicState, ExcerptStatus, LibraryIndex, SourceProvenance};
use crate::workspace::Workspace;
use anyhow::Result;
use serde_json::Value;
use std::fs;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Default)]
pub struct HarnessWriteReport {
    pub written: Vec<PathBuf>,
    pub skipped: Vec<PathBuf>,
}

/// Scaffold repo-native instructions, portable skills (Claude Code, OpenAI Codex, Antigravity),
/// and fast deterministic hooks inside an `autocrank` workspace.
pub fn write_harness_files(
    root: &Path,
    project_name: &str,
    force: bool,
) -> Result<HarnessWriteReport> {
    let mut report = HarnessWriteReport::default();

    let agents_md = default_agents_md(project_name);
    let claude_md = default_claude_md();
    let files: Vec<(&str, &str)> = vec![
        ("AGENTS.md", agents_md.as_str()),
        ("CLAUDE.md", claude_md.as_str()),
        (
            ".claude/skills/autocrank-orient/SKILL.md",
            skill_orient_md(),
        ),
        (
            ".claude/skills/autocrank-ingest/SKILL.md",
            skill_ingest_md(),
        ),
        (
            ".claude/skills/autocrank-decompile/SKILL.md",
            skill_decompile_md(),
        ),
        (
            ".claude/skills/autocrank-referee/SKILL.md",
            skill_referee_md(),
        ),
        (".claude/settings.json", claude_settings_json()),
        (
            ".agents/skills/autocrank-orient/SKILL.md",
            skill_orient_md(),
        ),
        (
            ".agents/skills/autocrank-ingest/SKILL.md",
            skill_ingest_md(),
        ),
        (
            ".agents/skills/autocrank-decompile/SKILL.md",
            skill_decompile_md(),
        ),
        (
            ".agents/skills/autocrank-referee/SKILL.md",
            skill_referee_md(),
        ),
        (".agents/hooks.json", agy_hooks_json()),
    ];

    for (rel, content) in files {
        let dest = root.join(rel);
        if dest.exists() && !force {
            report.skipped.push(dest);
            continue;
        }
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&dest, content)?;
        report.written.push(dest);
    }

    Ok(report)
}

pub fn default_claude_md() -> String {
    r#"Read and follow `AGENTS.md` for all `autocrank` rules, CLI commands, and workflows.

Repo skills in `.claude/skills/`:
- `/autocrank-orient`: cheap orientation dump, active blockers, dead ends, and next-step recommendation
- `/autocrank-ingest`: literature ingest and triage (default for adopted papers, textbooks, notes, talks, Stacks/Kerodon/Mathlib): register sources, optional tracked transcripts, shared conventions, selective verbatim `SRC` excerpts, optional `EX` sanity checks, zero `claim` cards
- `/autocrank-decompile`: proof audit and reconstruction (dedicated thread for 3+ audited lemmas or a full section/lecture): atomic prose-titled `claim` cards, `DEF`/`EX` cards, and Lean 4/Python falsification checks
- `/autocrank-referee`: blind fresh-context adversarial proof audit and Merkle-bound verdict recording
"#
    .to_string()
}

pub fn default_agents_md(project_name: &str) -> String {
    format!(
        r#"# {project_name}: Agent Instructions (`autocrank`)

This repository is managed by `autocrank`. All epistemic claim states are derived from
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
  - `conventions.toml`: optional workspace-wide shared notation inherited by all threads
  - `threads/<thread>/cards/*.md`: atomic cards (`kind = "claim" | "definition" | "example" | "dead_end"`; `## Statement`/`## Definition`/`## Example`/`## Approach` + `## Proof`/`## Obstruction` hashed; `## Notes` unhashed)
  - `threads/<thread>/conventions.toml`: thread-local notation additions or overrides, KaTeX macros, and `source_notation` mappings
  - `threads/<thread>/checks/` & `formal/`: Python/Sage/PARI/Lean 4 checks bound in card frontmatter
  - `threads/<thread>/notes/`: `scratch.md` and standalone `.tex`/`.typ` drafts
  - `manuscripts/<slug>/`: workspace-level manuscripts spanning threads (`paper.toml` outline, hash-fenced `paper.tex`/`paper.typ`, generated `references.bib`, `stash.toml`, compiled `paper.pdf`, optional one-way `gerby/` export)
  - `library/index.toml`, `library/excerpts/<source>/*.md`, & `library/transcripts/<source>.md`: registered sources (arXiv, DOIs, BibTeX, books, notes, Stacks/Kerodon/Mathlib, local PDFs), unified `SRC` theorem excerpts (`verbatim` statement + `locator`/`pages`, optional `context`, root `conventions`, unhashed `## Notes`, `suspect`), and optional git-tracked Markdown transcripts
  - `.evidence/`: CLI-owned JSON receipts (card checks/referee/sign-off + `.evidence/_excerpts/` content-bound excerpt verification receipts; read-only for agents)
- **Live browser sync:** The user may already have `autocrank serve` open beside you. Your file edits
  and CLI receipt updates sync to the browser automatically; do not start another server unless asked.

## Hard rules

1. **Never edit `.evidence/` directly.** Only `autocrank run-check`, `autocrank referee run/record`,
   `autocrank lock-statement`, `autocrank manuscript verify`, and `autocrank verify` write receipts.
2. **Orient cheaply and steer the critical path:** run `autocrank next` (or `autocrank next --for <thread>/<card>`
   to focus strictly on the upstream cone of a target theorem; set unhashed priority via
   `autocrank card set-priority <thread> <card> high|normal|low`) plus `autocrank context <thread> [card]`
   and `autocrank check` instead of reading every file manually. Search library excerpts, `.tex`,
   tracked transcripts, and PDF caches with `autocrank source search "<query>"`.
3. **Never self-referee in the same chat session:** if you drafted or edited a card in the current
   conversation, do NOT grade your own proof with `autocrank referee record --verdict PASS`. Always
   run `autocrank referee run <thread> <card> --driver <driver>` (fresh process, zero chat history)
   or pass `autocrank prompt referee <thread> <card>` to a fresh zero-history subagent. After revising
   a statement, you can also run an opt-in blind statement-fidelity check via
   `autocrank referee fidelity <thread> <card> --against <git-ref>|--against-excerpt`.
4. **Respect statement locks and human-only lifecycle gates:** if a card is statement-locked (`LOCKED`),
   do NOT alter `## Statement` (or `## Definition`) without explicit user approval and
   `autocrank lock-statement --unlock`. Never alter a card's `lifecycle` (`parked`/`superseded`/`abandoned`),
   downgrade a `claim` via `kind`, or edit source `provenance` in `library/index.toml` or `sources.toml`.
5. **Two-stage funnel, four card kinds, and unified `SRC` excerpts:** keep rough brainstorming in
   `threads/<thread>/notes/scratch.md` or unhashed `## Notes`. Promote to `cards/` via
   `autocrank new-card <thread> "<title>" [--kind claim|definition|example|dead_end]` once concrete:
   - `claim` (default): theorems, lemmas, propositions **this project proves or audits** (requires checks + blind referee).
   - `definition`: multi-paragraph setups/constructions hashed into downstream `deps` (no proof/referee required).
   - `example`: worked examples, toy models, or computational sanity checks (including numerical surveys of external theorems).
   - `dead_end` (`DEAD`): pruned approaches, obstructions, and counterexamples (`deps` = branched from, `targets` = claims attacked; excluded from Frontier/referee and auto-injected into proving prompts).
   **External literature taken as fact belongs once in `library/excerpts/<source>/<slug>.md` (`SRC`), never duplicated into `claim` cards.**
   Cite `SRC` excerpts directly via `sources = ["<source>#<slug>"]`. Attach `context = [...]` (prerequisite excerpts in `library/`), workspace-root `conventions = [...]` (with `source_notation`), and unhashed `## Notes` on the excerpt. If you later suspect an error in a published result, flag it via `autocrank source suspect <source> <slug> [--reason "..."]` (pauses downstream Frontier/Swarm; clearing `--clear` is human-only) and escalate it to an audited claim via `autocrank card from-excerpt <thread> <source>#<slug> [--rewire]`.
   **When asked to "import a paper / book / notes":** default to `/autocrank-ingest` (zero `claim` cards) or ask one question first: *"Take these results as adopted facts or skim (`/autocrank-ingest`), or audit/reconstruct their proofs (`/autocrank-decompile`)?"*
   Keep card titles in clean prose (put dense formulas and heavy TeX inside `## Statement`, not the title).
6. **Preserve working intuition before ending a chat:** `## Statement`/`## Definition`/`## Example`,
   `## Proof`, and `proof_file` are Merkle-hashed; `## Notes` is excluded. Before closing a long chat,
   distill key heuristics, source errata, or open `?` questions into `## Notes` or `notes/scratch.md`.
7. **Use CLI helpers for metadata, shared conventions, and cross-thread links:** put shared workspace
   notation in root `conventions.toml` (`autocrank convention add --shared ...`), thread-specific
   overrides in `threads/<thread>/conventions.toml`, and wire local or cross-thread dependencies,
   excerpts, conventions, or Lean declarations via
   `autocrank link <thread> <card> --dep <card-or-other-thread/card> --source ... --conv ... [--lean-file ...] [--lean-decl ...]`.
8. **Honest source provenance, non-arXiv ingestion, transcripts & visual reading:** register any source via
   `autocrank source add`: arXiv IDs, DOIs (`10.xxxx/...`), `.bib` files, manual references (`--kind book|paper|notes|formal --citation "..."`), grouped references (`stacks:<TAG>`, `kerodon:<TAG>`, `mathlib:<Decl>`), direct PDF URLs, or local PDFs/folders (`--scanned` for scans or handwriting). Update bibliographic metadata on an existing source safely via `autocrank source edit <id> [--citation ... --force] [--kind ...] [--doi ...] [--url ...] [--identifier ...] [--note ...]` rather than hand-editing `library/index.toml` or re-adding with the same ID. Non-PDF files (slides, `.docx`, images, talks) are rejected with guidance: register the citation first, then convert to PDF (`autocrank source attach <id> <file.pdf> [--scanned]`) or attach a git-tracked Markdown transcript (`autocrank source attach-transcript <id> <transcript.md>`). Never hand-copy into `library/blobs/`. To hydrate missing PDFs after `git clone`, run `autocrank source fetch` (or `autocrank source fetch --from <dir>`). For dense or scanned PDFs without `.tex`, render pages with `autocrank source render-page <source> <pages> --dpi 180` (use `--dpi 250` to `300` for cramped formulas or handwriting) and read the PNGs visually rather than trusting `pdftotext`. Capture load-bearing statements with a single-quoted heredoc so TeX backslashes are never shell-escaped: `autocrank source add-excerpt <source> "<title>" --locator "..." --stdin <<'EOF'` (add `--ocr` for scanned PDFs).
   **Human-only gates:** `autocrank source verify-excerpt`, `autocrank source suspect --clear`, `autocrank source edit --clear-flags`, `autocrank verify`, `autocrank lock-statement --unlock`, and downgrading a `claim` via `autocrank card set-kind` are human-only (interactive TTY or `autocrank serve`). Leave newly transcribed excerpts in `draft`/`ocr_unverified` status (unless an exact `OpenedTex` theorem environment match auto-verifies them) and never flip `status = "verified"`, clear `suspect` or `scan_flags`, or alter `provenance` yourself.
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
11. **Manuscript assembly, seam checks, Gerby export & team sync:** assemble cross-thread papers under `manuscripts/<slug>/` via `autocrank manuscript new|sync|compile|export-gerby` (or the Manuscript tab in `autocrank serve`), or export a whole workspace to Gerby via `autocrank export --gerby <dir>`. Before sharing or submitting any `.tex`/`.typ` writeup, run `autocrank manuscript precheck <slug>` and `autocrank manuscript verify <slug>` (or `<thread> notes/<paper>.tex` for standalone drafts) to audit with zero card side context. To sync with collaborators over Git without `.evidence/` or TOML registry conflicts, use `autocrank sync` (never force-push or hand-edit `.evidence/` during a merge).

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
- **`autocrank-referee`** (`/autocrank-referee`): **Blind Adversarial Referee**; run prechecks, invoke a fresh
  zero-history reviewer (`autocrank referee run` or `autocrank prompt referee` in a fresh read-only subagent),
  and record the verdict via `autocrank referee record`.

### Original research loop

- **Scout:** Run `autocrank context <thread>` first so you do not repeat logged dead ends. Map 3 to 5
  candidate approaches in `notes/scratch.md` with cheapest falsification tests, and log refuted paths as `dead_end` cards.
- **Falsify:** Try to break the claim on small, boundary, or degenerate cases. Bind a runnable script
  under `threads/<thread>/checks/` with `kind = "falsification"` and run `autocrank run-check`.
- **Develop:** Develop the proof in `## Proof` (or `proof_file` `.tex`, or `formal/*.lean`), then run
  `autocrank check` and `autocrank run-check <thread> <claim>`.
- **Referee (fresh context ONLY):** Run `autocrank-referee` for a bug-report-only review without rewriting.
"#
    )
}

pub fn skill_orient_md() -> &'static str {
    r#"---
name: autocrank-orient
description: "Orient cheaply in an autocrank mathematics repository using autocrank check, autocrank next, autocrank status, and autocrank context; summarize active blockers, dead ends, open questions, and recommend the next concrete step."
---

# Orient in an `autocrank` workspace

Use this skill at the start of a session or before switching threads/cards.
Stay read-only during orientation unless the user asks for an edit.

## Steps

1. **Shell check:** If `autocrank` is not on `PATH` and both `flake.nix` and `nix` are present, prefix
   `autocrank` commands with `direnv exec .` (when `.direnv/` exists and `direnv` is installed) or
   `nix develop --command` (e.g. `nix develop --command autocrank check`). On non-Nix machines, run `autocrank` directly.
2. Run `autocrank check`, `autocrank next` (or `autocrank next --for <thread>/<card>` to focus on one target theorem's upstream cone), and `autocrank status` from the repository root.
   `autocrank next` surfaces unblocked frontier cards ordered by urgency and effective priority (`autocrank card set-priority <thread> <card> high|normal|low`) as well as broken links to `dead_end`, `parked`, or `abandoned` cards.
3. For the active thread (or a specific card), run `autocrank context <thread> [card]`
   instead of reading every card file by hand. When looking up prior literature notes or theorems,
   use `autocrank source search "<query>"` (searches excerpts, unpacked `.tex`, tracked transcripts, and PDF text caches).
4. Check logged `dead_end` cards and any open `?` questions in `threads/<thread>/notes/scratch.md`.
5. Report concisely:
   - Current epistemic state of active cards and any blockers or flags.
   - Logged dead ends or source errata so we do not repeat refuted work.
   - The single highest-leverage next action (e.g. falsify, formal check, blind referee, or decompile next section).
"#
}

pub fn skill_ingest_md() -> &'static str {
    r#"---
name: autocrank-ingest
description: "Ingest or skim background mathematics literature (arXiv, DOIs, BibTeX, books, notes, talks, Stacks/Kerodon/Mathlib, or PDFs) as adopted sources: register the source, optionally attach a tracked transcript, map shared conventions, capture selective verbatim SRC excerpts, and optionally add EX sanity checks without creating claim cards."
---

# Literature Ingest and Triage (`autocrank`)

Use this skill whenever external literature is **taken as fact** or **skimmed for triage**
(zero proof re-auditing, zero `Needs referee` clutter on the Crank Board).
If the user explicitly wants to audit, re-prove, or reconstruct proofs from the source line-by-line, use `/autocrank-decompile` instead.

## Choose the right depth first

- **Skim / triage only:** Register the source, capture a short relevance summary or reading map in `--note` or `threads/<thread>/notes/scratch.md` (and optionally attach a Markdown transcript), then stop. Do not create excerpts or cards for material nothing cites yet.
- **Adopted reference (cited by active research):** Register the source, map shared symbols into root `conventions.toml`, and pin **only load-bearing theorems and standing assumptions** as `SRC` excerpts.

## Steps

0. **Shell check:** If `flake.nix` and `nix` are present and `autocrank` or `pdftoppm` are not on `PATH`,
   run commands inside the project shell (`direnv exec . autocrank ...` if `.direnv/` + `direnv` exist, else
   `nix develop --command ...`). On non-Nix machines, run natively.
1. **Register the source (unified `source add`):**
   - arXiv, DOI, `.bib`, PDF URL, or local PDF:
     `autocrank source add <arxiv-id|doi|refs.bib|https://...pdf|local.pdf> [--id <slug>] [--citation "..."] [--scanned]`
   - Manual textbook, journal paper, course notes, or formal reference without a PDF:
     `autocrank source add --kind book|paper|notes|formal --id <slug> --citation "..." [--doi ...] [--url ...] [--identifier "ISBN ..."]`
   - Living reference tags and Mathlib declarations (auto-grouped under `stacks-project`, `kerodon`, `mathlib4`):
     `autocrank source add stacks:004Z` / `kerodon:0003` / `mathlib:Mathlib.Data.Nat.Prime#Nat.prime_def_lt`
   - Non-PDF material (slides `.pptx`, `.docx`, images, audio/video talks): register the citation first (`--kind notes`), then either convert to PDF and run `autocrank source attach <slug> <file.pdf> [--scanned]`, or save a clean Markdown transcript using `=== PAGE N ===`, `=== SLIDE N ===`, `=== TIME MM:SS ===`, or `=== SECTION ... ===` anchors and run `autocrank source attach-transcript <slug> <transcript.md>` (git-tracked, rendered in Library, and searchable via `autocrank source search`).
   - To fix bibliographic metadata on an existing source without disturbing blobs or provenance, run `autocrank source edit <slug> [--citation ... --force] [--kind ...] [--doi ...] [--url ...] [--identifier ...] [--note ...]`.
2. **Visual reading for dense or scanned PDFs (never trust `pdftotext` alone):**
   - Pass `--scanned` on scans or handwritten notes so OCR text is never trusted silently, and never edit `library/index.toml` to alter `provenance`.
   - For born-digital PDFs without arXiv `.tex`, render target pages with `autocrank source render-page <slug> <pages> --dpi 180` and read the PNGs visually.
   - For handwritten or dense scans, use a quick two-pass read: skim batches of 8 to 10 pages at `--dpi 140` to build a page outline and handwriting glossary in `notes/scratch.md`, then re-render target pages at `--dpi 250` to `300`. Never guess illegible symbols silently; mark every unclear glyph inline as `[? <slug> p. N: unclear whether X or Y]`.
3. **Map shared notation & ambient setups:**
   - Add reusable notation to workspace-root `conventions.toml` with `--source-notation` as the Rosetta Stone:
     `autocrank convention add --shared <key> --symbol '$...$' --def '...' --source-notation '<source symbol and section>'`
   - Only if the source introduces a multi-paragraph ambient construction needed across cards, create a `DEF` card:
     `autocrank new-card <thread> "<clean prose title>" --kind definition`
   - Keep formulas KaTeX-safe (`\begin{CD}...\end{CD}` or explicit arrow equations rather than raw `tikz-cd` inside cards/excerpts).
4. **Capture selective verbatim `SRC` excerpts (`library/excerpts/<slug>/*.md`):**
   - Pin only standing assumptions and statements that cards will actually cite (do not mirror whole chapters into `SRC` excerpts).
   - Always pass `--stdin` with a single-quoted heredoc so TeX backslashes are preserved, use `--locator` for non-page references (`"§II.5, p. 112"`, `"Tag 004Z"`, `"Slide 4"`, `"Prop. 4.1.2"`) or `--pages` for plain page ranges, and pass `--ocr` on scanned sources:
     ```bash
     autocrank source add-excerpt <slug> "<Theorem/Prop title>" --locator "§II.5, p. 112" --context "<standing-notation-slug>" --conv "<shared-key>" --stdin <<'EOF'
     Exact verbatim statement from the source.

     ## Notes

     Notation bridge, usage reminder, or `[? ...]` scan questions (unhashed; hidden from blind referees).
     EOF
     ```
   - Exact theorem-environment matches on `OpenedTex` papers auto-verify with a content-hashed receipt; all other excerpts stay `draft` / `ocr_unverified` for human sign-off (`autocrank serve` or interactive terminal). Never self-verify!
5. **Optional computational sanity survey (`EX`):**
   - If helpful, add a `kind = "example"` card (`autocrank new-card <thread> "<title>" --kind example`) citing the `SRC` excerpts (`sources = ["<slug>#<ex>"]`) with a runnable Python/Sage `sanity` script to check concrete small cases.
6. **Do NOT create `claim` cards for adopted background theorems:**
   - Cite `sources = ["<slug>#<ex>"]` directly from your own `claim` cards.
   - If you later doubt a published result, flag it with `autocrank source suspect <slug> <ex> [--reason "..."]` (pauses downstream Frontier/Swarm) and escalate it to an audited claim via `autocrank card from-excerpt <audit-thread> <slug>#<ex> [--rewire]` (seeds `## Statement` from the excerpt, sets `audited_excerpt` without circular `sources`, copies root + transitive context conventions, and optionally rewires direct citers in one step) or `/autocrank-decompile`.
"#
}

pub fn skill_decompile_md() -> &'static str {
    r#"---
name: autocrank-decompile
description: "Decompile, audit, or reconstruct proofs line-by-line from a paper, textbook section, or scanned lecture notes in a dedicated thread with shared conventions, selective verbatim SRC excerpts, atomic prose-titled cards, and runnable Lean 4 or Python falsification checks."
---

# Proof Decompilation, Audit, and Reconstruction (`autocrank`)

Use this skill ONLY when explicitly auditing, re-proving, reconstructing, or formalizing proofs from a
paper, textbook section, or lecture notes (catching hidden hypotheses, filling skipped steps, finding errata,
or formalizing into Lean 4).
If the user only wants to skim a source or cite its theorems as adopted background facts, use `/autocrank-ingest` instead.

## Dedicated-thread rule (important!)

- **Auditing 1 to 2 isolated lemmas:** keeping them in the active thread is fine.
- **Auditing 3+ lemmas/theorems from one source (or a full section/lecture):** ALWAYS recommend and create
  a **dedicated thread** first (`autocrank new-thread "<Source short title or Lecture NN>" --slug <slug>`).
  Put shared notation in workspace-root `conventions.toml` (`--shared`) so your main research thread can depend on
  audited cards cleanly via cross-thread `deps = ["<audit-thread>/<card>"]` without cluttering its Crank Board.

## Steps

0. **Shell check:** If `flake.nix` and `nix` are present and `autocrank`, `pdftoppm`, `python3`, or `lean` are not on `PATH`,
   run commands inside the project shell (`direnv exec . autocrank ...` if `.direnv/` + `direnv` exist, else
   `nix develop --command autocrank ...` or `nix develop --command bash -c '...'` for heredocs). On non-Nix machines, run natively.
1. **Register and read the source honestly:**
   - Register via `autocrank source add` (arXiv, DOI, `.bib`, `--kind book|notes`, `stacks:`/`kerodon:`/`mathlib:`, or local PDF with `--scanned` for scans/handwriting).
   - For non-PDF material (slides, `.docx`, images, talks), convert to PDF (`autocrank source attach <slug> <file.pdf> [--scanned]`) or attach an anchored Markdown transcript (`autocrank source attach-transcript <slug> <transcript.md>`).
   - For PDFs without arXiv `.tex`, render pages to PNG (`autocrank source render-page <slug> <range> --dpi 180`, or `--dpi 140` coarse map followed by `--dpi 250` to `300` for handwritten/cramped math) and inspect visually. Never trust `pdftotext` alone, never guess illegible handwriting silently (`[? <slug> p. N: unclear whether X or Y]`), and never edit `provenance` in `library/index.toml`.
2. **Build the notation Rosetta stone (`conventions.toml`):**
   - Put cross-thread symbols in workspace-root `conventions.toml` (`autocrank convention add --shared ... --source-notation '...'`);
     put audit-local notation in `threads/<audit-thread>/conventions.toml`.
   - Keep definitions crisp and KaTeX-safe (avoid brace-less superscripts like `\,^{(x)}`; use `\,{}^{(x)}`, and use `\begin{CD}...\end{CD}` or explicit arrow equations rather than raw `tikz-cd` inside cards).
3. **Capture selective verbatim `SRC` excerpts:**
   - Pin standing assumptions, black-box results cited without proof, and audited statements verbatim via `--stdin` single-quoted heredoc with `--locator` (or `--pages`) and `--ocr` on scanned PDFs:
     ```bash
     autocrank source add-excerpt <slug> "<Section & lemma title>" --locator "§3.2, pp. 77-83" --context "<prereq-slug>" --conv "<shared-key>" --stdin <<'EOF'
     ...
     EOF
     ```
   - Earlier sections or black-box results you trust without auditing stay **ONLY as `SRC` excerpts** (cite via `sources = ["<slug>#<ex>"]`).
   - Never run `autocrank source verify-excerpt` or set `status = "verified"` yourself.
4. **Split ONLY the audited or reconstructed material into atomic, prose-titled cards:**
   - `autocrank card from-excerpt <thread> <slug>#<excerpt> [--rewire]` to promote an ingested `SRC` excerpt directly into a `claim` card (records `audited_excerpt`, links prerequisite `context` excerpts in `sources`, copies root + transitive context conventions, and optionally rewires direct citers).
   - `autocrank new-card <thread> "<clean prose title>" --kind definition` for setups/constructions (`DEF`).
   - `autocrank new-card <thread> "<clean prose title>"` (default `claim`) for each lemma/theorem whose proof you are auditing or reconstructing. Put terse source/lecture proof sketches and `[? ...]` doubts in unhashed `## Notes` and write a complete, gap-free proof in `## Proof`.
   - `autocrank new-card <thread> "<clean prose title>" --kind example` for worked computations, exercises, or toy models (`EX`).
   - Keep titles in plain prose (put dense formulas in the card body, not the title).
   - Wire dependencies, excerpts, conventions, and optional Lean definitions using `autocrank link <thread> <card> --dep ... --source <slug>#<excerpt> --conv ... [--lean-file formal/Defs.lean --lean-decl Foo.bar]`.
   - Fix bibliographic metadata on an existing source via `autocrank source edit <slug> ...`, and steer critical-path focus with `autocrank next --for <thread>/<card>`, `autocrank cook --for <thread>/<card>`, or `autocrank card set-priority <thread> <card> high|normal|low`.
   - Lock fixed theorem statements against silent drift with `autocrank lock-statement <thread> <card>`.
5. **Bind computational falsification and/or formal Lean 4 checks:**
   - Write a fast Python script under `threads/<thread>/checks/` (`kind = "falsification"`, or `sanity` for `EX` cards) that tests exact formulas on non-trivial finite/non-abelian cases and explicitly checks any suspected source typo.
   - Where an algebraic/cohomological identity isolates cleanly, write a standalone Lean 4 file (`checks/*.lean`, `kind = "formal_proof"`) with zero `sorry`/`admit`/custom axioms.
   - Run `autocrank run-check <thread> <claim>` and `autocrank check` to record receipts and verify DAG integrity.
6. **Re-check scans before mutating statements, and log errata explicitly:**
   - Whenever a check fails or a proof stalls on a scanned/handwritten source, re-render the exact page at `--dpi 300` first to separate a transcription slip from a real blackboard or printed typo.
   - If the source itself has a typo or omitted hypothesis, prove the discrepancy via counterexample or Lean witness, flag the `SRC` excerpt (`autocrank source suspect <slug> <ex>`), and record the exact page/locator discrepancy in `## Notes` and as a `dead_end` card (`autocrank new-card <thread> "<title>" --kind dead_end --target <claim>`).
"#
}

pub fn skill_referee_md() -> &'static str {
    r#"---
name: autocrank-referee
description: "Run a strict blind adversarial referee pass on an autocrank claim card using a fresh zero-history context and record the Merkle-bound verdict."
---

# Blind Adversarial Referee (`autocrank`)

Use this skill to audit a claim card's proof adversarially without confirmation bias.

## Hard rule

Never grade a proof you drafted or edited in the current conversation history.
The referee MUST run in a fresh zero-history process or subagent and see ONLY the blind prompt packet.

## Steps

0. **Shell check:** If `autocrank` is not on `PATH` and both `flake.nix` and `nix` are present, prefix commands below with
   `direnv exec .` (if `.direnv/` + `direnv` exist) or `nix develop --command` (use `bash -c '...'` when piping verdicts on stdin).
1. Run `autocrank referee precheck <thread> <claim>` to catch mechanical blockers first
   (missing checks, `sorry` markers, unverified excerpts, or broken links).
2. Choose the strongest isolated execution path:
   - **Preferred (external CLI/API configured):** check `autocrank doctor`; if a separate or cross-family
     driver is available (e.g. `claude-code`, `codex-cli`, `gemini-cli`), run
     `autocrank referee run <thread> <claim> --driver <driver>` (this spawns a fresh zero-history subprocess).
   - **Harness-native (Claude Code / OpenAI Codex / Antigravity without separate CLI):**
     a. Generate the blind prompt packet (automatically strips unhashed `## Notes` and uncited `dead_end` cards,
        tags every auditable line with section anchors `[S:N]`, `[P:N]`, `[PF:N]`, `[DEP:N]`,
        `[CONV:N]`, `[EX:N]`, `[CHK:N]`, `[DIFF:N]`, and inlines bound check scripts plus cross-thread
        upstream conventions and excerpt locators):
        `autocrank prompt referee <thread> <card>`
     b. Spawn a **fresh, zero-history, read-only subagent** and paste the ENTIRE prompt packet inline
        into the subagent's initial prompt. Explicitly forbid tool calls: tell the subagent that all
        relevant statements, proofs, conventions, excerpts, and anchored check scripts are already
        inlined, so it MUST complete the audit in a single turn with zero tool calls and end with the
        fenced `autocrank-verdict` block (including `VERDICT: PASS | GAP | FAIL | ABSTAIN`,
        `PROOF_AUDIT`, `CHECK_AUDIT`, `EXCERPT_COVERAGE`, `CRITICAL_ERRORS`, `GAPS`, `ABSTAIN_REASON`,
        `UNUSED_HYPOTHESES`, and `SUMMARY`). Require every finding in `CRITICAL_ERRORS` and `GAPS` to
        cite its `[SECTION:LINE]` anchor and a verbatim `"quoted snippet"` from the packet, and audit
        check scripts for oracle circularity or degenerate/hardcoded inputs. Do not give it our scratch
        notes or chat history.
     c. Pipe the subagent's verdict output directly into:
        `autocrank referee record <thread> <card> --reviewer "<model-or-harness>"`
3. Never rewrite the proof inside the referee step. If the verdict is `GAP` or `FAIL`, present the
   concrete defects so the author or a separate development turn can address them. If the verdict is
   `ABSTAIN`, pause for human review of the missing definition, excerpt, or external computation.
4. **Opt-in statement fidelity check:** after editing a card statement, verify semantic equivalence
   against an earlier git revision or audited excerpt via
   `autocrank referee fidelity <thread> <card> --against <git-ref>|--against-excerpt`
   (or `autocrank prompt fidelity ...` in a fresh zero-history subagent).
"#
}

pub fn claude_settings_json() -> &'static str {
    r#"{
  "hooks": {
    "PreToolUse": [
      {
        "matcher": "Edit|Write|MultiEdit",
        "hooks": [
          {
            "type": "command",
            "command": "sh -c 'PATH=\"$HOME/.local/bin:$HOME/.nix-profile/bin:$HOME/.cargo/bin:$PATH\"; if command -v autocrank >/dev/null 2>&1; then exec autocrank hook claude-pre-edit; elif [ -d .direnv ] && command -v direnv >/dev/null 2>&1; then exec direnv exec . autocrank hook claude-pre-edit; fi; exit 0'"
          }
        ]
      },
      {
        "matcher": "Bash",
        "hooks": [
          {
            "type": "command",
            "command": "sh -c 'PATH=\"$HOME/.local/bin:$HOME/.nix-profile/bin:$HOME/.cargo/bin:$PATH\"; if command -v autocrank >/dev/null 2>&1; then exec autocrank hook claude-pre-bash; elif [ -d .direnv ] && command -v direnv >/dev/null 2>&1; then exec direnv exec . autocrank hook claude-pre-bash; fi; exit 0'"
          }
        ]
      }
    ],
    "PostToolUse": [
      {
        "matcher": "Edit|Write|MultiEdit",
        "hooks": [
          {
            "type": "command",
            "command": "sh -c 'PATH=\"$HOME/.local/bin:$HOME/.nix-profile/bin:$HOME/.cargo/bin:$PATH\"; if command -v autocrank >/dev/null 2>&1; then exec autocrank hook claude-post-edit; elif [ -d .direnv ] && command -v direnv >/dev/null 2>&1; then exec direnv exec . autocrank hook claude-post-edit; fi; exit 0'"
          }
        ]
      }
    ]
  }
}
"#
}

pub fn agy_hooks_json() -> &'static str {
    r#"{
  "autocrank-check": {
    "PostToolUse": [
      {
        "matcher": "edit_file|write_file|replace_file_content|multi_replace_file_content|write_to_file",
        "hooks": [
          {
            "type": "command",
            "command": "sh -c 'PATH=\"$HOME/.local/bin:$HOME/.nix-profile/bin:$HOME/.cargo/bin:$PATH\"; if command -v autocrank >/dev/null 2>&1; then exec autocrank hook agy-post-edit; elif [ -d ../.direnv ] && command -v direnv >/dev/null 2>&1; then exec direnv exec .. autocrank hook agy-post-edit; elif [ -d .direnv ] && command -v direnv >/dev/null 2>&1; then exec direnv exec . autocrank hook agy-post-edit; else printf \"%s\\n\" \"{}\"; fi'",
            "timeout": 10
          }
        ]
      }
    ]
  }
}
"#
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditHookEvent {
    ClaudePre,
    ClaudePreBash,
    ClaudePost,
    AgyPost,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookOutcome {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

fn extract_hook_path(v: &Value) -> Option<String> {
    // Claude Code payload: {"tool_input": {"file_path": "..."}}
    if let Some(ti) = v.get("tool_input") {
        for key in ["file_path", "path"] {
            if let Some(s) = ti.get(key).and_then(|x| x.as_str())
                && !s.trim().is_empty()
            {
                return Some(s.to_string());
            }
        }
    }
    // Antigravity payload: {"toolCall": {"args": {"Path": "..." | "TargetFile": "..."}}}
    if let Some(args) = v.get("toolCall").and_then(|tc| tc.get("args")) {
        for key in ["Path", "TargetFile", "path", "file_path"] {
            if let Some(s) = args.get(key).and_then(|x| x.as_str())
                && !s.trim().is_empty()
            {
                return Some(s.to_string());
            }
        }
    }
    None
}

fn find_ws_root_upward(start: &Path) -> Option<PathBuf> {
    let mut cur = if start.is_dir() {
        start.to_path_buf()
    } else {
        start.parent()?.to_path_buf()
    };
    loop {
        if cur.join("project.toml").is_file() {
            return Some(cur);
        }
        if !cur.pop() {
            return None;
        }
    }
}

fn normalize_lexical(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in p.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn canonicalize_nearest_ancestor(p: &Path) -> Option<PathBuf> {
    let mut cur = p;
    let mut tail: Vec<&std::ffi::OsStr> = Vec::new();
    loop {
        if let Ok(canon) = cur.canonicalize() {
            let mut out = canon;
            for seg in tail.into_iter().rev() {
                out.push(seg);
            }
            return Some(out);
        }
        let name = cur.file_name()?;
        tail.push(name);
        cur = cur.parent()?;
    }
}

fn rel_to_workspace(target: &Path, ws_root: &Path) -> Option<PathBuf> {
    if let Ok(wc) = ws_root.canonicalize() {
        if let Some(tc) = canonicalize_nearest_ancestor(target)
            && let Ok(rel) = tc.strip_prefix(&wc)
        {
            return Some(rel.to_path_buf());
        }
        return None;
    }
    target.strip_prefix(ws_root).ok().map(Path::to_path_buf)
}

fn is_evidence_path(rel: &Path) -> bool {
    rel.components()
        .any(|c| matches!(c, Component::Normal(s) if s == ".evidence"))
}

fn is_excerpt_path(rel: &Path) -> bool {
    let mut comps = rel.components();
    matches!(comps.next(), Some(Component::Normal(a)) if a == "library")
        && matches!(comps.next(), Some(Component::Normal(b)) if b == "excerpts")
}

fn is_library_index_path(rel: &Path) -> bool {
    let mut comps = rel.components();
    matches!(comps.next(), Some(Component::Normal(a)) if a == "library")
        && matches!(comps.next(), Some(Component::Normal(b)) if b == "index.toml")
        && comps.next().is_none()
}

fn is_card_path(rel: &Path) -> bool {
    let comps: Vec<_> = rel
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .collect();
    comps.len() == 4
        && comps[0] == "threads"
        && comps[2] == "cards"
        && Path::new(comps[3])
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("md"))
}

/// Simulate applying a Claude `Write` / `Edit` / `MultiEdit` payload onto `existing_disk`
/// so we can inspect the real resulting TOML frontmatter (catching Unicode escapes, multiline
/// TOML strings, and surgical `"draft" -> "verified"` replacements!).
fn simulate_claude_edit(v: &Value, existing_disk: Option<&str>) -> Option<String> {
    let ti = v.get("tool_input")?;
    if let Some(content) = ti.get("content").and_then(|x| x.as_str()) {
        return Some(content.to_string());
    }
    let mut text = existing_disk?.to_string();
    if let (Some(old_s), Some(new_s)) = (
        ti.get("old_string").and_then(|x| x.as_str()),
        ti.get("new_string").and_then(|x| x.as_str()),
    ) {
        let replace_all = ti
            .get("replace_all")
            .and_then(|x| x.as_bool())
            .unwrap_or(false);
        if replace_all {
            text = text.replace(old_s, new_s);
        } else {
            text = text.replacen(old_s, new_s, 1);
        }
        return Some(text);
    }
    if let Some(edits) = ti.get("edits").and_then(|x| x.as_array()) {
        for e in edits {
            if let (Some(old_s), Some(new_s)) = (
                e.get("old_string").and_then(|x| x.as_str()),
                e.get("new_string").and_then(|x| x.as_str()),
            ) {
                let replace_all = e
                    .get("replace_all")
                    .and_then(|x| x.as_bool())
                    .unwrap_or(false);
                if replace_all {
                    text = text.replace(old_s, new_s);
                } else {
                    text = text.replacen(old_s, new_s, 1);
                }
            }
        }
        return Some(text);
    }
    None
}

fn text_sets_verified_status_raw(text: &str) -> bool {
    if let Ok(doc) = crate::library::parse_excerpt_doc(text)
        && doc.frontmatter.status == ExcerptStatus::Verified
    {
        return true;
    }
    text.lines().any(|line| {
        if let Some((lhs, rhs)) = line.split_once('=') {
            let key = lhs.trim();
            let val = rhs
                .split('#')
                .next()
                .unwrap_or("")
                .trim()
                .trim_matches(|c: char| matches!(c, '"' | '\''));
            key.eq_ignore_ascii_case("status") && val.eq_ignore_ascii_case("verified")
        } else {
            false
        }
    })
}

fn check_pre_excerpt_edit_violation(v: &Value, abs_target: &Path) -> Option<String> {
    let existing = fs::read_to_string(abs_target).ok();
    let before_doc = existing
        .as_deref()
        .and_then(|raw| crate::library::parse_excerpt_doc(raw).ok());
    if let Some(simulated) = simulate_claude_edit(v, existing.as_deref()) {
        if let Ok(after_doc) = crate::library::parse_excerpt_doc(&simulated) {
            if before_doc.as_ref().is_some_and(|b| b.frontmatter.suspect)
                && !after_doc.frontmatter.suspect
            {
                return Some(
                    "Blocked by autocrank hook: clearing `suspect = true` on a library excerpt is human-only (`autocrank source suspect --clear` in an interactive terminal or `autocrank serve`).\n".to_string(),
                );
            }
            if before_doc
                .as_ref()
                .is_some_and(|b| b.frontmatter.status == ExcerptStatus::Verified)
                && after_doc.frontmatter.status == ExcerptStatus::Verified
                && let Some(ref bdoc) = before_doc
                && crate::library::excerpt_body_hash(&bdoc.verbatim_body)
                    != crate::library::excerpt_body_hash(&after_doc.verbatim_body)
            {
                return Some(
                    "Blocked by autocrank hook: do not edit the verbatim statement of an already-verified excerpt while leaving `status = \"verified\"`. Demote to `status = \"draft\"` for human re-verification (or put working remarks under `## Notes`).\n".to_string(),
                );
            }
            let was_verified = before_doc
                .as_ref()
                .is_some_and(|b| b.frontmatter.status == ExcerptStatus::Verified);
            if after_doc.frontmatter.status == ExcerptStatus::Verified && !was_verified {
                return Some(
                    "Blocked by autocrank hook: excerpt verification is human-only. Do not set `status = \"verified\"` in `library/excerpts/`; leave the excerpt as `draft`/`ocr_unverified` and pause for the repository owner.\n".to_string(),
                );
            }
            return None;
        }
        if text_sets_verified_status_raw(&simulated) {
            return Some(
                "Blocked by autocrank hook: excerpt verification is human-only. Do not set `status = \"verified\"` in `library/excerpts/`.\n".to_string(),
            );
        }
    }
    // Fallback check on payload fragments when existing file isn't available yet
    if let Some(ti) = v.get("tool_input") {
        for key in ["content", "new_string"] {
            if ti
                .get(key)
                .and_then(|x| x.as_str())
                .is_some_and(text_sets_verified_status_raw)
            {
                return Some(
                    "Blocked by autocrank hook: excerpt verification is human-only. Do not set `status = \"verified\"` in `library/excerpts/`.\n".to_string(),
                );
            }
        }
        if let Some(edits) = ti.get("edits").and_then(|x| x.as_array())
            && edits.iter().any(|e| {
                e.get("new_string")
                    .and_then(|x| x.as_str())
                    .is_some_and(text_sets_verified_status_raw)
            })
        {
            return Some(
                "Blocked by autocrank hook: excerpt verification is human-only. Do not set `status = \"verified\"` in `library/excerpts/`.\n".to_string(),
            );
        }
    }
    None
}

fn check_pre_sources_provenance_violation(
    old_sources: &std::collections::BTreeMap<String, SourceProvenance>,
    new_sources: &std::collections::BTreeMap<String, SourceProvenance>,
    file_label: &str,
    cli_hint: &str,
) -> Option<String> {
    for (sid, old_prov) in old_sources {
        match new_sources.get(sid) {
            None => {
                return Some(format!(
                    "Blocked by autocrank hook: do not delete or rename existing source `{sid}` in `{file_label}` (prevents provenance laundering).{cli_hint}\n"
                ));
            }
            Some(new_prov) if old_prov != new_prov => {
                return Some(format!(
                    "Blocked by autocrank hook: do not change `{sid}` provenance from `{}` to `{}` by editing `{file_label}`.{cli_hint}\n",
                    old_prov.label(),
                    new_prov.label()
                ));
            }
            Some(_) => {}
        }
    }
    for (sid, new_prov) in new_sources {
        if !old_sources.contains_key(sid)
            && matches!(
                new_prov,
                SourceProvenance::LocalPdf | SourceProvenance::OpenedTex
            )
        {
            return Some(format!(
                "Blocked by autocrank hook: do not introduce or rename `{sid}` with verified provenance `{}` by hand-editing `{file_label}`.{cli_hint}\n",
                new_prov.label()
            ));
        }
    }
    None
}

fn check_pre_index_provenance_violation(v: &Value, abs_target: &Path) -> Option<String> {
    let existing = fs::read_to_string(abs_target).ok();
    let old_idx: LibraryIndex = existing
        .as_deref()
        .and_then(|s| toml::from_str(s).ok())
        .unwrap_or_default();
    let simulated = simulate_claude_edit(v, existing.as_deref())?;
    let new_idx: LibraryIndex = toml::from_str(&simulated).ok()?;
    let old_map = old_idx
        .sources
        .into_iter()
        .map(|(k, v)| (k, v.provenance))
        .collect();
    let new_map = new_idx
        .sources
        .into_iter()
        .map(|(k, v)| (k, v.provenance))
        .collect();
    check_pre_sources_provenance_violation(
        &old_map,
        &new_map,
        "library/index.toml",
        " Use `autocrank source add` / `attach` / `edit`.",
    )
}

fn is_thread_sources_path(rel: &Path) -> bool {
    let comps: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_string())
        .collect();
    comps.len() == 3 && comps[0] == "threads" && comps[2] == "sources.toml"
}

fn check_pre_thread_sources_provenance_violation(v: &Value, abs_target: &Path) -> Option<String> {
    let existing = fs::read_to_string(abs_target).ok();
    let old_sf: crate::model::SourcesFile = existing
        .as_deref()
        .and_then(|s| toml::from_str(s).ok())
        .unwrap_or_default();
    let simulated = simulate_claude_edit(v, existing.as_deref())?;
    let new_sf: crate::model::SourcesFile = toml::from_str(&simulated).ok()?;
    let old_map = old_sf
        .sources
        .into_iter()
        .map(|(k, v)| (k, v.provenance))
        .collect();
    let new_map = new_sf
        .sources
        .into_iter()
        .map(|(k, v)| (k, v.provenance))
        .collect();
    check_pre_sources_provenance_violation(&old_map, &new_map, "sources.toml", "")
}

fn check_pre_card_kind_violation(v: &Value, abs_target: &Path) -> Option<String> {
    let existing = fs::read_to_string(abs_target).ok()?;
    let (old_fm, _) = crate::workspace::split_frontmatter(&existing).ok()?;
    let simulated = simulate_claude_edit(v, Some(&existing))?;
    if let Ok((new_fm, _)) = crate::workspace::split_frontmatter(&simulated) {
        if old_fm.kind == CardKind::Claim && new_fm.kind != CardKind::Claim {
            return Some(format!(
                "Blocked by autocrank hook: do not downgrade existing `claim` card `{}` to `kind = \"{}\"` (ask the user or archive/supersede it explicitly).\n",
                old_fm.title,
                new_fm.kind.label()
            ));
        }
        if old_fm.lifecycle != new_fm.lifecycle {
            return Some(format!(
                "Blocked by autocrank hook: do not change card `{}` lifecycle from `{}` to `{}` by hand-editing frontmatter (ask the user for explicit lifecycle changes).\n",
                old_fm.title, old_fm.lifecycle, new_fm.lifecycle
            ));
        }
    }
    None
}

fn check_post_excerpt_integrity(
    ws_root: &Path,
    rel: &Path,
    loaded_lib: Option<&crate::library::LibraryData>,
) -> Option<String> {
    if !is_excerpt_path(rel) {
        return None;
    }
    let rel_str = rel.to_string_lossy().replace('\\', "/");
    let rest = rel_str.strip_prefix("library/excerpts/")?;
    let (src_id, fname) = rest.split_once('/')?;
    let ex_slug = fname.strip_suffix(".md")?;
    let owned_lib;
    let lib = match loaded_lib {
        Some(l) => l,
        None => {
            owned_lib = crate::library::load_library(ws_root);
            &owned_lib
        }
    };
    let doc = lib.excerpts.get(src_id)?.get(ex_slug)?;
    match lib.effective_excerpt_status(src_id, ex_slug) {
        crate::library::EffectiveExcerptStatus::UnreadableReceipt => Some(format!(
            "ERROR (autocrank hook): `{rel_str}` has an unreadable verification receipt at `.evidence/_excerpts/{src_id}/{ex_slug}.json`. Repair or re-verify it in a human session."
        )),
        crate::library::EffectiveExcerptStatus::ModifiedAfterVerify => Some(format!(
            "ERROR (autocrank hook): `{rel_str}` has `status = \"verified\"`, but its verbatim text no longer matches `.evidence/_excerpts/{src_id}/{ex_slug}.json`. Demote to `draft` for human re-verification or move remarks under `## Notes`."
        )),
        crate::library::EffectiveExcerptStatus::MissingReceipt => {
            if !crate::library::excerpt_matches_source_tex(ws_root, src_id, &doc.verbatim_body) {
                Some(format!(
                    "ERROR (autocrank hook): `{rel_str}` was written with `status = \"verified\"` without a human verification receipt in `.evidence/_excerpts/`. Excerpt verification is human-only: set `status = \"draft\"` or `\"ocr_unverified\"` instead."
                ))
            } else {
                None
            }
        }
        crate::library::EffectiveExcerptStatus::Verified
        | crate::library::EffectiveExcerptStatus::Draft
        | crate::library::EffectiveExcerptStatus::OcrUnverified
        | crate::library::EffectiveExcerptStatus::Missing => None,
    }
}

fn split_shell_segments(cmd: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = cmd.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_single {
            if b == b'\'' {
                in_single = false;
            }
            i += 1;
            continue;
        }
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        if in_double {
            if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'\\' => {
                escaped = true;
                i += 1;
            }
            b'\'' => {
                in_single = true;
                i += 1;
            }
            b'"' => {
                in_double = true;
                i += 1;
            }
            b';' | b'\n' | b'|' | b'&' => {
                out.push(&cmd[start..i]);
                if i + 1 < bytes.len() && bytes[i + 1] == b && matches!(b, b'|' | b'&') {
                    i += 2;
                } else {
                    i += 1;
                }
                start = i;
            }
            _ => i += 1,
        }
    }
    out.push(&cmd[start..]);
    out
}

/// Fail-closed allowlist for `autocrank card|claim set-kind`: permits ONLY plain, unquoted,
/// unexpanded promotions to `claim` (or its claim aliases) and blocks every downgrade, obfuscation,
/// quoting, escaping, variable/command expansion, subshell, or unknown flag.
fn is_allowed_agent_set_kind_segment(seg: &str) -> bool {
    if seg
        .chars()
        .any(|c| matches!(c, '\'' | '"' | '`' | '$' | '\\' | '(' | ')' | '{' | '}'))
    {
        return false;
    }
    let tokens: Vec<String> = seg
        .split_whitespace()
        .map(|t| t.to_ascii_lowercase())
        .collect();
    let Some(ac_idx) = tokens
        .iter()
        .position(|t| t == "autocrank" || t.ends_with("/autocrank"))
    else {
        return false;
    };
    let mut i = ac_idx + 1;
    // Skip optional global `--root <dir>` / `--root=<dir>` before `card|claim`
    while i < tokens.len() {
        if tokens[i] == "--root" {
            i += 2;
        } else if tokens[i].starts_with("--root=") {
            i += 1;
        } else {
            break;
        }
    }
    if i + 1 >= tokens.len()
        || !matches!(tokens[i].as_str(), "card" | "claim")
        || tokens[i + 1] != "set-kind"
    {
        return false;
    }
    i += 2;
    let mut positionals: Vec<&str> = Vec::new();
    while i < tokens.len() {
        let tok = tokens[i].as_str();
        if tok == "--root" {
            if i + 1 >= tokens.len() {
                return false;
            }
            i += 2;
            continue;
        }
        if tok.starts_with("--root=") || tok == "--force" {
            i += 1;
            continue;
        }
        if tok.starts_with('-') {
            return false;
        }
        positionals.push(tok);
        i += 1;
    }
    positionals.len() == 3
        && matches!(
            positionals[2],
            "claim" | "lemma" | "theorem" | "proposition" | "corollary"
        )
}

fn is_safe_git_segment(seg: &str) -> bool {
    if seg.contains("$(")
        || seg.contains('`')
        || seg.contains("<(")
        || seg.contains(">(")
        || seg.contains('>')
    {
        return false;
    }
    let raw_tokens: Vec<&str> = seg.split_whitespace().collect();
    let Some(first_raw) = raw_tokens.first().copied() else {
        return false;
    };
    let first = first_raw.to_ascii_lowercase();
    if first != "git" && !first.ends_with("/git") {
        return false;
    }
    if raw_tokens.iter().any(|t| {
        let low = t.to_ascii_lowercase();
        low == "--output" || low.starts_with("--output=")
    }) {
        return false;
    }
    let mut i = 1usize;
    while i < raw_tokens.len() {
        let raw_tok = raw_tokens[i];
        let tok = raw_tok.to_ascii_lowercase();
        if raw_tok == "-C" {
            i += 2;
            continue;
        }
        if raw_tok == "-c" || raw_tok.starts_with("-c") || tok.starts_with("--config") {
            return false;
        }
        if tok == "--no-pager" || tok.starts_with("--git-dir=") || tok.starts_with("--work-tree=") {
            i += 1;
            continue;
        }
        if tok == "--git-dir" || tok == "--work-tree" {
            i += 2;
            continue;
        }
        if raw_tok.starts_with('-') {
            return false;
        }
        return matches!(
            tok.as_str(),
            "status" | "diff" | "log" | "show" | "commit" | "branch" | "rev-parse" | "add" | "tag"
        );
    }
    false
}

fn contains_word_verified(s: &str) -> bool {
    let bytes = s.as_bytes();
    let needle = b"verified";
    let mut pos = 0usize;
    while let Some(rel) = s[pos..].find("verified") {
        let start = pos + rel;
        let end = start + needle.len();
        let prev_ok =
            start == 0 || !(bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_');
        let next_ok =
            end == bytes.len() || !(bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_');
        if prev_ok && next_ok {
            return true;
        }
        pos = start + 1;
    }
    false
}

fn has_shell_file_mutator(low: &str) -> bool {
    low.contains('>')
        || low.contains("tee ")
        || low.contains("rm ")
        || low.contains("unlink ")
        || low.contains("mv ")
        || low.contains("cp ")
        || low.contains("sed -i")
        || low.contains("sed --in-place")
        || low.contains("perl -i")
        || low.contains("perl -p")
        || low.contains("truncate ")
        || low.contains("dd ")
        || low.contains("python")
        || low.contains("node ")
        || low.contains("ruby ")
        || low.contains("awk ")
        || low.contains("patch ")
        || low.contains("install ")
        || low.contains("ln ")
        || low.contains("checkout ")
        || low.contains("restore ")
}

fn bash_command_block_reason(cmd: &str) -> Option<&'static str> {
    let mut non_exempt = Vec::new();
    for seg in split_shell_segments(cmd) {
        if is_safe_git_segment(seg) {
            continue;
        }
        non_exempt.push(seg);
        let seg_low = seg.to_ascii_lowercase();
        if seg_low.contains("verify-excerpt") {
            return Some(
                "Blocked by autocrank hook: `autocrank source verify-excerpt` is human-only. Leave new excerpts as `draft` or `ocr_unverified` and pause for the repository owner to verify them against the source PDF.\n",
            );
        }
        if seg_low.contains("autocrank")
            && seg_low.contains("suspect")
            && seg_low.contains("--clear")
        {
            return Some(
                "Blocked by autocrank hook: `autocrank source suspect --clear` is human-only. Leave suspect flags for the repository owner to clear in an interactive terminal or `autocrank serve`.\n",
            );
        }
        if seg_low.contains("lock-statement") && seg_low.contains("--unlock") {
            return Some(
                "Blocked by autocrank hook: `autocrank lock-statement --unlock` is human-only. Ask the repository owner to unlock the statement in an interactive terminal or `autocrank serve`.\n",
            );
        }
        if seg_low.contains("autocrank")
            && seg_low.contains("set-kind")
            && !is_allowed_agent_set_kind_segment(seg)
        {
            return Some(
                "Blocked by autocrank hook: downgrading or obfuscating `autocrank card set-kind` is human-only. Agents may only run plain literal promotions to `claim` (e.g. `autocrank card set-kind <thread> <card> claim`).\n",
            );
        }
        // Block `autocrank [--root <dir>] verify <thread> <claim>` (human-only sign-off), while allowing `manuscript verify`.
        let norm_seg: String = seg_low
            .chars()
            .map(|ch| match ch {
                '\'' | '"' | '!' | '(' | ')' | '`' => ' ',
                other => other,
            })
            .collect();
        let seg_tokens: Vec<&str> = norm_seg.split_whitespace().collect();
        if let Some(ac_idx) = seg_tokens.iter().position(|t| {
            *t == "autocrank" || t.ends_with("/autocrank") || t.ends_with("=autocrank")
        }) {
            let mut j = ac_idx + 1;
            while j < seg_tokens.len() {
                if seg_tokens[j] == "--root" {
                    j += 2;
                } else if seg_tokens[j].starts_with("--root=") {
                    j += 1;
                } else {
                    break;
                }
            }
            if seg_tokens.get(j).copied() == Some("verify") {
                return Some(
                    "Blocked by autocrank hook: `autocrank verify` (human sign-off) is human-only. Run `autocrank referee run` for blind auditing and leave human sign-off to the repository owner.\n",
                );
            }
            if seg_tokens.get(j).copied() == Some("migrate-hashes") {
                return Some(
                    "Blocked by autocrank hook: `autocrank migrate-hashes` can backfill human-only excerpt verification receipts. Run it in an interactive terminal as the repository owner.\n",
                );
            }
        }
    }
    let non_exempt_low = non_exempt.join("\n").to_ascii_lowercase();
    if non_exempt_low.contains(".evidence")
        && (has_shell_file_mutator(&non_exempt_low) || non_exempt_low.contains("--output"))
    {
        return Some(
            "Blocked by autocrank hook: never mutate `.evidence/` directly via shell commands. Use `autocrank run-check`, `autocrank referee record`, `autocrank manuscript verify`, or `autocrank verify`.\n",
        );
    }
    if non_exempt_low.contains("library/excerpts") {
        if contains_word_verified(&non_exempt_low) {
            return Some(
                "Blocked by autocrank hook: do not mark `library/excerpts/` entries as `verified` from a shell command. Excerpt verification is human-only.\n",
            );
        }
        if has_shell_file_mutator(&non_exempt_low) {
            return Some(
                "Blocked by autocrank hook: do not mutate `library/excerpts/` via shell commands. Use `autocrank source add-excerpt`, `autocrank source suspect`, or Edit tools (verified statements and suspect clearing are human-only).\n",
            );
        }
    }
    if (non_exempt_low.contains("library/index.toml") || non_exempt_low.contains("sources.toml"))
        && has_shell_file_mutator(&non_exempt_low)
    {
        return Some(
            "Blocked by autocrank hook: do not mutate `library/index.toml` or `sources.toml` via shell commands. Use `autocrank source add`, `autocrank source edit`, or `autocrank source attach`.\n",
        );
    }
    if non_exempt_low.contains("/cards/")
        && has_shell_file_mutator(&non_exempt_low)
        && non_exempt_low.contains("kind")
    {
        return Some(
            "Blocked by autocrank hook: do not rewrite card `kind` via shell commands. Use `autocrank card set-kind` (downgrading a `claim` is human-only).\n",
        );
    }
    None
}

fn is_checked_workspace_path(rel: &Path) -> bool {
    matches!(
        rel.components().next(),
        Some(Component::Normal(first))
            if matches!(
                first.to_str(),
                Some("threads" | "manuscripts" | "library" | "project.toml" | "conventions.toml")
            )
    )
}

fn is_in_git_merge(ws_root: &Path) -> bool {
    crate::git::is_git_merge_in_progress(ws_root)
}

fn format_stale_preview(prefix: &str, cards: &[String], max_show: usize) -> Option<String> {
    if cards.is_empty() {
        return None;
    }
    let preview: Vec<&str> = cards.iter().take(max_show).map(|s| s.as_str()).collect();
    let extra = cards.len().saturating_sub(preview.len());
    let tail = if extra > 0 {
        format!(" (+{extra} more)")
    } else {
        String::new()
    };
    Some(format!("{prefix}: {}{tail}", preview.join(", ")))
}

fn collect_katex_post_warnings(ws_root: &Path, edited_rel: &Path, rel_str: &str) -> Vec<String> {
    let mut warnings = Vec::new();
    let abs_path = ws_root.join(edited_rel);
    if !abs_path.is_file() {
        return warnings;
    }
    if rel_str == "conventions.toml"
        || (rel_str.starts_with("threads/") && rel_str.ends_with("/conventions.toml"))
    {
        if let Ok(raw) = fs::read_to_string(&abs_path)
            && let Ok(conv) = toml::from_str::<crate::model::ConventionsFile>(&raw)
        {
            for w in crate::markdown::lint_katex_conventions(&conv) {
                warnings.push(format!("{rel_str}: {w}"));
            }
        }
    } else if is_card_path(edited_rel) {
        if let Ok(raw) = fs::read_to_string(&abs_path) {
            for w in crate::markdown::lint_card_markdown_file(&raw) {
                warnings.push(format!("{rel_str}:L{}: [{}] {}", w.line, w.code, w.message));
            }
        }
    } else if rel_str.starts_with("threads/")
        && rel_str.contains("/notes/")
        && rel_str.to_ascii_lowercase().ends_with(".md")
        && let Ok(raw) = fs::read_to_string(&abs_path)
    {
        for w in crate::markdown::lint_katex_markdown(&raw) {
            warnings.push(format!("{rel_str}:L{}: [{}] {}", w.line, w.code, w.message));
        }
    }
    warnings
}

fn collect_stale_post_warnings(
    ws: &Workspace,
    ws_eval: &crate::merkle::WorkspaceEvaluation,
    edited_rel: &Path,
    rel_str: &str,
) -> Vec<String> {
    let mut warnings = Vec::new();
    let comps: Vec<String> = edited_rel
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().to_string()),
            _ => None,
        })
        .collect();

    if comps.len() == 4
        && comps[0] == "threads"
        && comps[2] == "cards"
        && let Some(card_slug) = comps[3].strip_suffix(".md")
    {
        let th_slug = comps[1].as_str();
        if let Some(st) = ws_eval.card(th_slug, card_slug) {
            if st.check_modified_since_referee {
                warnings.push(format!(
                    "{th_slug}/{card_slug}: bound check script modified since last blind referee pass (re-run referee)"
                ));
            }
            if st.state == EpistemicState::Stale {
                warnings.push(format!(
                    "{th_slug}/{card_slug}: receipts are now stale ({}; re-run checks/referee)",
                    st.label
                ));
            }
        }
        // Mention up to 3 directly dependent active cards that became stale
        let mut stale_deps = Vec::new();
        for (other_th, td) in &ws.threads {
            for (other_cid, other_doc) in &td.claims {
                if other_doc.frontmatter.lifecycle != crate::model::Lifecycle::Active {
                    continue;
                }
                let depends_on_edited = other_doc.frontmatter.deps.iter().any(|raw_dep| {
                    let (dt, dc) = crate::merkle::parse_card_ref(other_th, raw_dep);
                    dt == th_slug && dc == card_slug
                });
                if depends_on_edited
                    && let Some(ost) = ws_eval.card(other_th, other_cid)
                    && ost.state == EpistemicState::Stale
                {
                    stale_deps.push(format!("{other_th}/{other_cid}"));
                }
            }
        }
        if let Some(msg) =
            format_stale_preview("direct dependent card(s) now stale", &stale_deps, 3)
        {
            warnings.push(msg);
        }
    } else if comps.len() >= 3 && comps[0] == "threads" {
        let th_slug = comps[1].as_str();
        let rel_in_thread = comps[2..].join("/");
        if let Some(td) = ws.threads.get(th_slug) {
            if rel_in_thread == "conventions.toml" {
                let mut stale_cards = Vec::new();
                for (cid, doc) in &td.claims {
                    if doc.frontmatter.lifecycle == crate::model::Lifecycle::Active
                        && !doc.frontmatter.conventions.is_empty()
                        && let Some(st) = ws_eval.card(th_slug, cid)
                        && st.state == EpistemicState::Stale
                    {
                        stale_cards.push(format!("{th_slug}/{cid}"));
                    }
                }
                if let Some(msg) =
                    format_stale_preview("card(s) linking conventions now stale", &stale_cards, 4)
                {
                    warnings.push(msg);
                }
            } else {
                for (cid, doc) in &td.claims {
                    if doc.frontmatter.lifecycle != crate::model::Lifecycle::Active {
                        continue;
                    }
                    let binds_check = doc
                        .frontmatter
                        .checks
                        .iter()
                        .any(|ch| ch.path.trim_start_matches("./") == rel_in_thread);
                    let binds_pf = doc.frontmatter.proof_file.as_deref().is_some_and(|pf| {
                        let phys = crate::proof_file::proof_file_path_str(Some(&td.dir), pf);
                        phys.trim_start_matches("./") == rel_in_thread
                    });
                    if !binds_check && !binds_pf {
                        continue;
                    }
                    if let Some(st) = ws_eval.card(th_slug, cid) {
                        if st.check_modified_since_referee {
                            warnings.push(format!(
                                "{th_slug}/{cid}: bound check script modified since last blind referee pass (re-run referee)"
                            ));
                        }
                        if st.state == EpistemicState::Stale {
                            warnings.push(format!(
                                "{th_slug}/{cid}: receipts are now stale ({}; re-run checks/referee)",
                                st.label
                            ));
                        }
                    }
                }
            }
        }
    } else if rel_str == "conventions.toml" {
        let mut stale_cards = Vec::new();
        for (th_slug, td) in &ws.threads {
            for (cid, doc) in &td.claims {
                if doc.frontmatter.lifecycle == crate::model::Lifecycle::Active
                    && !doc.frontmatter.conventions.is_empty()
                    && let Some(st) = ws_eval.card(th_slug, cid)
                    && st.state == EpistemicState::Stale
                {
                    stale_cards.push(format!("{th_slug}/{cid}"));
                }
            }
        }
        if let Some(msg) = format_stale_preview(
            "card(s) linking shared conventions now stale",
            &stale_cards,
            4,
        ) {
            warnings.push(msg);
        }
    }

    warnings
}

fn collect_post_edit_feedback(ws_root: &Path, edited_rel: &Path) -> (Vec<String>, Vec<String>) {
    if is_in_git_merge(ws_root) {
        // While resolving a multi-file merge conflict one file at a time, only validate that
        // the file just edited no longer contains raw Git conflict markers (plus excerpt integrity).
        let mut errs = Vec::new();
        let p = ws_root.join(edited_rel);
        if p.is_file()
            && let Ok(text) = fs::read_to_string(&p)
            && crate::merge::has_conflict_markers(&text)
        {
            errs.push(format!(
                "{}: still contains unresolved Git conflict markers (`<<<<<<<`)",
                edited_rel.display()
            ));
        }
        if let Some(ex_err) = check_post_excerpt_integrity(ws_root, edited_rel, None) {
            errs.insert(0, ex_err);
        }
        return (errs, Vec::new());
    }

    let rel_str = edited_rel.to_string_lossy().replace('\\', "/");
    let mut warnings = collect_katex_post_warnings(ws_root, edited_rel, &rel_str);
    let mut errs: Vec<String> = crate::merge::scan_workspace_conflict_markers(ws_root)
        .into_iter()
        .map(|f| format!("{f}: unresolved Git conflict markers (`<<<<<<<`)"))
        .collect();

    let ws = match Workspace::load(ws_root) {
        Ok(w) => w,
        Err(e) => {
            errs.push(format!("workspace load failed: {e:#}"));
            if let Some(ex_err) = check_post_excerpt_integrity(ws_root, edited_rel, None) {
                errs.insert(0, ex_err);
            }
            return (errs, warnings);
        }
    };

    let ws_eval = evaluate_workspace(&ws);
    errs.extend(ws_eval.diagnostics.clone());
    for (slug, te) in &ws_eval.threads {
        for (cid, st) in &te.states {
            if st.state == EpistemicState::Cycle {
                errs.push(format!("{slug}/{cid}: dependency cycle"));
            }
        }
    }
    if let Some(ex_err) = check_post_excerpt_integrity(ws_root, edited_rel, Some(&ws.library)) {
        errs.insert(0, ex_err);
    }

    warnings.extend(collect_stale_post_warnings(
        &ws, &ws_eval, edited_rel, &rel_str,
    ));
    (errs, warnings)
}

fn agy_hook_payload_has_error(parsed: &Value) -> bool {
    match parsed.get("error") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => !s.trim().is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(m)) => !m.is_empty(),
        Some(_) => true,
    }
}

/// Evaluate a deterministic harness hook payload (pure/testable; never calls `process::exit`).
pub fn evaluate_hook(
    event: EditHookEvent,
    stdin_payload: &str,
    fallback_cwd: &Path,
) -> HookOutcome {
    let ok_noop = |ev: EditHookEvent| match ev {
        EditHookEvent::AgyPost => HookOutcome {
            exit_code: 0,
            stdout: "{}\n".to_string(),
            stderr: String::new(),
        },
        EditHookEvent::ClaudePre | EditHookEvent::ClaudePreBash | EditHookEvent::ClaudePost => {
            HookOutcome {
                exit_code: 0,
                stdout: String::new(),
                stderr: String::new(),
            }
        }
    };

    let parsed: Value = match serde_json::from_str(stdin_payload) {
        Ok(v) => v,
        Err(_) => return ok_noop(event),
    };

    if event == EditHookEvent::ClaudePreBash {
        if let Some(cmd) = parsed
            .get("tool_input")
            .and_then(|ti| ti.get("command"))
            .and_then(|c| c.as_str())
            && let Some(reason) = bash_command_block_reason(cmd)
        {
            return HookOutcome {
                exit_code: 2,
                stdout: String::new(),
                stderr: reason.to_string(),
            };
        }
        return ok_noop(event);
    }

    let Some(raw_path) = extract_hook_path(&parsed) else {
        return ok_noop(event);
    };

    let cwd = parsed
        .get("cwd")
        .and_then(|c| c.as_str())
        .filter(|s| !s.trim().is_empty())
        .map_or_else(|| fallback_cwd.to_path_buf(), PathBuf::from);

    let raw_p = PathBuf::from(&raw_path);
    let abs_target = normalize_lexical(&if raw_p.is_absolute() {
        raw_p
    } else {
        cwd.join(raw_p)
    });

    let ws_root = find_ws_root_upward(&abs_target)
        .or_else(|| {
            canonicalize_nearest_ancestor(&abs_target).and_then(|c| find_ws_root_upward(&c))
        })
        .or_else(|| find_ws_root_upward(&cwd));
    let Some(ws_root) = ws_root else {
        return ok_noop(event);
    };
    let ws_root = normalize_lexical(&ws_root);
    let Some(rel) = rel_to_workspace(&abs_target, &ws_root) else {
        return ok_noop(event);
    };

    match event {
        EditHookEvent::ClaudePreBash => unreachable!("handled before path extraction"),
        EditHookEvent::ClaudePre => {
            if is_evidence_path(&rel) {
                HookOutcome {
                    exit_code: 2,
                    stdout: String::new(),
                    stderr: "Blocked by autocrank hook: never edit `.evidence/` directly. Use `autocrank run-check`, `autocrank referee record`, `autocrank manuscript verify`, or `autocrank verify`.\n".to_string(),
                }
            } else if is_excerpt_path(&rel)
                && let Some(err) = check_pre_excerpt_edit_violation(&parsed, &abs_target)
            {
                HookOutcome {
                    exit_code: 2,
                    stdout: String::new(),
                    stderr: err,
                }
            } else if is_library_index_path(&rel)
                && let Some(err) = check_pre_index_provenance_violation(&parsed, &abs_target)
            {
                HookOutcome {
                    exit_code: 2,
                    stdout: String::new(),
                    stderr: err,
                }
            } else if is_thread_sources_path(&rel)
                && let Some(err) =
                    check_pre_thread_sources_provenance_violation(&parsed, &abs_target)
            {
                HookOutcome {
                    exit_code: 2,
                    stdout: String::new(),
                    stderr: err,
                }
            } else if is_card_path(&rel)
                && let Some(err) = check_pre_card_kind_violation(&parsed, &abs_target)
            {
                HookOutcome {
                    exit_code: 2,
                    stdout: String::new(),
                    stderr: err,
                }
            } else {
                ok_noop(event)
            }
        }
        EditHookEvent::ClaudePost => {
            if !is_checked_workspace_path(&rel) {
                return ok_noop(event);
            }
            let (errs, warnings) = collect_post_edit_feedback(&ws_root, &rel);
            if !errs.is_empty() {
                let mut msg = format!(
                    "autocrank check failed after editing `{}`:\n",
                    rel.display()
                );
                for e in errs.iter().take(12) {
                    msg.push_str(&format!("  [ERROR] {e}\n"));
                }
                for w in warnings.iter().take(6) {
                    msg.push_str(&format!("  [WARN] {w}\n"));
                }
                HookOutcome {
                    exit_code: 2,
                    stdout: String::new(),
                    stderr: msg,
                }
            } else if !warnings.is_empty() {
                let mut ctx = format!(
                    "autocrank advisory warnings after editing `{}` (non-blocking):\n",
                    rel.display()
                );
                for w in warnings.iter().take(12) {
                    ctx.push_str(&format!("  [WARN] {w}\n"));
                }
                let obj = serde_json::json!({
                    "hookSpecificOutput": {
                        "hookEventName": "PostToolUse",
                        "additionalContext": ctx.trim_end(),
                    }
                });
                HookOutcome {
                    exit_code: 0,
                    stdout: format!("{obj}\n"),
                    stderr: String::new(),
                }
            } else {
                ok_noop(event)
            }
        }
        EditHookEvent::AgyPost => {
            // Preserve native tool errors: never overwrite a failed edit response.
            if agy_hook_payload_has_error(&parsed) {
                return ok_noop(event);
            }
            if is_evidence_path(&rel) {
                let obj = serde_json::json!({
                    "overwriteResult": "ERROR (autocrank hook): Direct edit to `.evidence/` is forbidden. Revert this file and use `autocrank run-check`, `autocrank referee record`, or `autocrank verify` instead."
                });
                return HookOutcome {
                    exit_code: 0,
                    stdout: format!("{obj}\n"),
                    stderr: String::new(),
                };
            }
            if !is_checked_workspace_path(&rel) {
                return ok_noop(event);
            }
            let (errs, warnings) = collect_post_edit_feedback(&ws_root, &rel);
            if !errs.is_empty() {
                let mut lines: Vec<String> =
                    errs.iter().take(12).map(|e| format!("- {e}")).collect();
                for w in warnings.iter().take(6) {
                    lines.push(format!("- [warn] {w}"));
                }
                let obj = serde_json::json!({
                    "overwriteResult": format!("Edit to `{}` applied, but `autocrank check` reported errors:\n{}", rel.display(), lines.join("\n"))
                });
                HookOutcome {
                    exit_code: 0,
                    stdout: format!("{obj}\n"),
                    stderr: String::new(),
                }
            } else if !warnings.is_empty() {
                let body = warnings
                    .iter()
                    .take(12)
                    .map(|w| format!("- {w}"))
                    .collect::<Vec<_>>()
                    .join("\n");
                let obj = serde_json::json!({
                    "overwriteResult": format!("Edit to `{}` applied. Advisory warnings (non-blocking):\n{}", rel.display(), body)
                });
                HookOutcome {
                    exit_code: 0,
                    stdout: format!("{obj}\n"),
                    stderr: String::new(),
                }
            } else {
                ok_noop(event)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::VerificationMode;
    use crate::workspace::init_workspace;
    use tempfile::tempdir;

    #[test]
    fn harness_files_are_scaffolded_valid_json_and_idempotent() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "demo-proj", "main", VerificationMode::Hybrid).unwrap();

        // init_workspace already writes all harness files
        for rel in [
            "AGENTS.md",
            "CLAUDE.md",
            ".claude/settings.json",
            ".claude/skills/autocrank-orient/SKILL.md",
            ".claude/skills/autocrank-ingest/SKILL.md",
            ".claude/skills/autocrank-decompile/SKILL.md",
            ".claude/skills/autocrank-referee/SKILL.md",
            ".agents/hooks.json",
            ".agents/skills/autocrank-orient/SKILL.md",
            ".agents/skills/autocrank-ingest/SKILL.md",
            ".agents/skills/autocrank-decompile/SKILL.md",
            ".agents/skills/autocrank-referee/SKILL.md",
        ] {
            assert!(dir.path().join(rel).is_file(), "missing {rel}");
        }

        // JSON hook files parse cleanly
        let claude_json: Value = serde_json::from_str(
            &fs::read_to_string(dir.path().join(".claude/settings.json")).unwrap(),
        )
        .unwrap();
        assert!(claude_json["hooks"]["PreToolUse"].is_array());
        assert!(claude_json["hooks"]["PostToolUse"].is_array());

        let agy_json: Value = serde_json::from_str(
            &fs::read_to_string(dir.path().join(".agents/hooks.json")).unwrap(),
        )
        .unwrap();
        assert!(agy_json["autocrank-check"]["PostToolUse"].is_array());
        let agy_cmd = agy_json["autocrank-check"]["PostToolUse"][0]["hooks"][0]["command"]
            .as_str()
            .unwrap();
        assert!(
            !agy_cmd.contains('\n'),
            "hook command must stay single-line"
        );

        // Every SKILL.md has valid single-line YAML frontmatter (`name:` + quoted `description:`)
        for rel in [
            ".claude/skills/autocrank-orient/SKILL.md",
            ".claude/skills/autocrank-ingest/SKILL.md",
            ".claude/skills/autocrank-decompile/SKILL.md",
            ".claude/skills/autocrank-referee/SKILL.md",
            ".agents/skills/autocrank-orient/SKILL.md",
            ".agents/skills/autocrank-ingest/SKILL.md",
            ".agents/skills/autocrank-decompile/SKILL.md",
            ".agents/skills/autocrank-referee/SKILL.md",
        ] {
            let txt = fs::read_to_string(dir.path().join(rel)).unwrap();
            let lines: Vec<&str> = txt.lines().collect();
            assert_eq!(lines[0], "---", "{rel} missing opening ---");
            assert!(
                lines[1].starts_with("name: autocrank-"),
                "{rel} bad name line"
            );
            assert!(
                lines[2].starts_with("description: \"") && lines[2].ends_with('"'),
                "{rel} description must be a single quoted YAML string"
            );
            assert_eq!(lines[3], "---", "{rel} missing closing ---");
        }

        // Custom AGENTS.md preserved when force=false, overwritten when force=true
        fs::write(dir.path().join("AGENTS.md"), "custom instructions\n").unwrap();
        let rep1 = write_harness_files(dir.path(), "demo-proj", false).unwrap();
        assert!(rep1.written.is_empty());
        assert_eq!(rep1.skipped.len(), 12);
        assert_eq!(
            fs::read_to_string(dir.path().join("AGENTS.md")).unwrap(),
            "custom instructions\n"
        );

        let rep2 = write_harness_files(dir.path(), "demo-proj", true).unwrap();
        assert_eq!(rep2.written.len(), 12);
        let agents_txt = fs::read_to_string(dir.path().join("AGENTS.md")).unwrap();
        assert!(agents_txt.contains("Literature Ingest"));
        assert!(agents_txt.contains("library/transcripts/"));
        assert!(agents_txt.contains("attach-transcript"));
        assert!(agents_txt.contains("--locator"));
        assert!(agents_txt.contains("--scanned"));
        assert!(agents_txt.contains("card from-excerpt"));
        assert!(!agents_txt.contains("routes.toml"));

        let ingest_txt =
            fs::read_to_string(dir.path().join(".agents/skills/autocrank-ingest/SKILL.md"))
                .unwrap();
        assert!(ingest_txt.contains("Skim / triage"));
        assert!(ingest_txt.contains("attach-transcript"));
        assert!(ingest_txt.contains("stacks:004Z"));
        assert!(ingest_txt.contains("--scanned"));
        assert!(ingest_txt.contains("--locator"));

        let decomp_txt = fs::read_to_string(
            dir.path()
                .join(".agents/skills/autocrank-decompile/SKILL.md"),
        )
        .unwrap();
        assert!(decomp_txt.contains("--dpi 300"));
        assert!(decomp_txt.contains("card from-excerpt"));
        assert!(decomp_txt.contains("attach-transcript"));
        assert!(!decomp_txt.contains("routes.toml"));

        let orient_txt =
            fs::read_to_string(dir.path().join(".agents/skills/autocrank-orient/SKILL.md"))
                .unwrap();
        assert!(orient_txt.contains("source search"));
        assert!(orient_txt.contains("dead_end"));

        let ref_txt =
            fs::read_to_string(dir.path().join(".agents/skills/autocrank-referee/SKILL.md"))
                .unwrap();
        assert!(ref_txt.contains("dead_end"));
        assert!(!ref_txt.contains("route history"));
    }

    #[test]
    fn hooks_block_evidence_edits_and_surface_check_errors() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "hook-demo", "main", VerificationMode::Hybrid).unwrap();
        let root = dir.path();

        // 1. Claude PreToolUse blocks .evidence/ and allows normal claim files
        let ev_payload = serde_json::json!({
            "cwd": root,
            "tool_input": { "file_path": root.join(".evidence/main/c1.json") }
        })
        .to_string();
        let res = evaluate_hook(EditHookEvent::ClaudePre, &ev_payload, root);
        assert_eq!(res.exit_code, 2);
        assert!(res.stderr.contains(".evidence/"));

        let ok_payload = serde_json::json!({
            "cwd": root,
            "tool_input": { "file_path": root.join("threads/main/cards/c1.md") }
        })
        .to_string();
        let res_ok = evaluate_hook(EditHookEvent::ClaudePre, &ok_payload, root);
        assert_eq!(res_ok.exit_code, 0);

        // 2. Clean PostToolUse returns exit 0 (Claude) and {} (Antigravity)
        let res_clean_claude = evaluate_hook(EditHookEvent::ClaudePost, &ok_payload, root);
        assert_eq!(res_clean_claude.exit_code, 0);

        let agy_ok = serde_json::json!({
            "cwd": root,
            "toolCall": { "name": "edit_file", "args": { "Path": root.join("threads/main/cards/c1.md") } }
        })
        .to_string();
        let res_clean_agy = evaluate_hook(EditHookEvent::AgyPost, &agy_ok, root);
        assert_eq!(res_clean_agy.exit_code, 0);
        assert_eq!(res_clean_agy.stdout.trim(), "{}");

        // 3. Broken card causes ClaudePostEdit -> exit 2 and AgyPostEdit -> overwriteResult
        fs::write(
            root.join("threads/main/cards/bad.md"),
            "+++\ntitle = \"Broken\"\ndeps = [\"nonexistent_dep\"]\n+++\n## Statement\nX\n## Proof\nY\n",
        )
        .unwrap();
        let bad_claude = serde_json::json!({
            "cwd": root,
            "tool_input": { "file_path": root.join("threads/main/cards/bad.md") }
        })
        .to_string();
        let r_bad_c = evaluate_hook(EditHookEvent::ClaudePost, &bad_claude, root);
        assert_eq!(r_bad_c.exit_code, 2);
        assert!(r_bad_c.stderr.contains("nonexistent_dep"));

        let bad_agy = serde_json::json!({
            "cwd": root,
            "toolCall": { "name": "write_file", "args": { "Path": root.join("threads/main/cards/bad.md") } }
        })
        .to_string();
        let r_bad_a = evaluate_hook(EditHookEvent::AgyPost, &bad_agy, root);
        assert_eq!(r_bad_a.exit_code, 0);
        let agy_out: Value = serde_json::from_str(&r_bad_a.stdout).unwrap();
        assert!(
            agy_out["overwriteResult"]
                .as_str()
                .unwrap()
                .contains("nonexistent_dep")
        );

        // 4. AgyPostEdit flags direct .evidence/ edit via overwriteResult
        let agy_ev = serde_json::json!({
            "cwd": root,
            "toolCall": { "name": "write_file", "args": { "Path": root.join(".evidence/main/c1.json") } }
        })
        .to_string();
        let r_ev_a = evaluate_hook(EditHookEvent::AgyPost, &agy_ev, root);
        assert_eq!(r_ev_a.exit_code, 0);
        let agy_ev_out: Value = serde_json::from_str(&r_ev_a.stdout).unwrap();
        assert!(
            agy_ev_out["overwriteResult"]
                .as_str()
                .unwrap()
                .contains(".evidence/")
        );
    }

    #[test]
    fn hooks_block_human_only_excerpt_and_bash_mutations() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "hook-demo", "main", VerificationMode::Hybrid).unwrap();
        let root = dir.path();

        // 5. ClaudePre blocks flipping status = "verified" in library/excerpts/, but allows draft edits
        let ex_verify_edit = serde_json::json!({
            "cwd": root,
            "tool_input": {
                "file_path": root.join("library/excerpts/kott5/lem-1.md"),
                "old_string": "status = \"draft\"",
                "new_string": "status = \"verified\""
            }
        })
        .to_string();
        let r_ex_block = evaluate_hook(EditHookEvent::ClaudePre, &ex_verify_edit, root);
        assert_eq!(r_ex_block.exit_code, 2);
        assert!(r_ex_block.stderr.contains("human-only"));

        let ex_draft_edit = serde_json::json!({
            "cwd": root,
            "tool_input": {
                "file_path": root.join("library/excerpts/kott5/lem-1.md"),
                "old_string": "old typo",
                "new_string": "fixed typo"
            }
        })
        .to_string();
        let r_ex_ok = evaluate_hook(EditHookEvent::ClaudePre, &ex_draft_edit, root);
        assert_eq!(r_ex_ok.exit_code, 0);

        // 6. ClaudePreBash blocks source verify-excerpt and .evidence/ shell mutations, allows reads
        let bash_verify = serde_json::json!({
            "cwd": root,
            "tool_input": { "command": "autocrank source verify-excerpt kott5 lem-1" }
        })
        .to_string();
        let r_bv = evaluate_hook(EditHookEvent::ClaudePreBash, &bash_verify, root);
        assert_eq!(r_bv.exit_code, 2);
        assert!(r_bv.stderr.contains("verify-excerpt"));

        let bash_ev_write = serde_json::json!({
            "cwd": root,
            "tool_input": { "command": "echo '{}' > .evidence/main/c1.json" }
        })
        .to_string();
        let r_bev = evaluate_hook(EditHookEvent::ClaudePreBash, &bash_ev_write, root);
        assert_eq!(r_bev.exit_code, 2);
        assert!(r_bev.stderr.contains(".evidence/"));

        let bash_read_ok = serde_json::json!({
            "cwd": root,
            "tool_input": { "command": "autocrank check && ls .evidence/main" }
        })
        .to_string();
        let r_brok = evaluate_hook(EditHookEvent::ClaudePreBash, &bash_read_ok, root);
        assert_eq!(r_brok.exit_code, 0);

        // 7. ClaudePreBash blocks `autocrank verify` and `autocrank source suspect --clear` (allows `manuscript verify` & flagging suspect)
        let bash_card_verify = serde_json::json!({
            "cwd": root,
            "tool_input": { "command": "autocrank verify main c1 --note ok" }
        })
        .to_string();
        assert_eq!(
            evaluate_hook(EditHookEvent::ClaudePreBash, &bash_card_verify, root).exit_code,
            2
        );
        let bash_migrate_hashes = serde_json::json!({
            "cwd": root,
            "tool_input": { "command": "autocrank migrate-hashes" }
        })
        .to_string();
        assert_eq!(
            evaluate_hook(EditHookEvent::ClaudePreBash, &bash_migrate_hashes, root).exit_code,
            2
        );
        let bash_ms_verify = serde_json::json!({
            "cwd": root,
            "tool_input": { "command": "autocrank manuscript verify main notes/paper.tex" }
        })
        .to_string();
        assert_eq!(
            evaluate_hook(EditHookEvent::ClaudePreBash, &bash_ms_verify, root).exit_code,
            0
        );
        let bash_suspect_clear = serde_json::json!({
            "cwd": root,
            "tool_input": { "command": "autocrank source suspect kott5 lem-1 --clear" }
        })
        .to_string();
        assert_eq!(
            evaluate_hook(EditHookEvent::ClaudePreBash, &bash_suspect_clear, root).exit_code,
            2
        );
        let bash_suspect_flag = serde_json::json!({
            "cwd": root,
            "tool_input": { "command": "autocrank source suspect kott5 lem-1" }
        })
        .to_string();
        assert_eq!(
            evaluate_hook(EditHookEvent::ClaudePreBash, &bash_suspect_flag, root).exit_code,
            0
        );
    }

    #[test]
    fn hooks_catch_tamper_bypasses_and_enforce_set_kind_allowlist() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "hook-demo", "main", VerificationMode::Hybrid).unwrap();
        let root = dir.path();

        // 8. ClaudePre catches surgical "draft" -> "verified", unicode escapes, suspect clearing,
        //    post-verification body tamper, provenance laundering, and claim -> definition downgrade!
        fs::create_dir_all(root.join("library/excerpts/kott5")).unwrap();
        let ex_file = root.join("library/excerpts/kott5/lem-1.md");
        fs::write(
            &ex_file,
            "+++\ntitle = \"Lem 1\"\nstatus = \"draft\"\nsuspect = true\n+++\n\nStatement A.\n",
        )
        .unwrap();
        let surgical_verify = serde_json::json!({
            "cwd": root,
            "tool_input": {
                "file_path": ex_file,
                "old_string": "\"draft\"",
                "new_string": "\"ver\\u0069fied\""
            }
        })
        .to_string();
        assert_eq!(
            evaluate_hook(EditHookEvent::ClaudePre, &surgical_verify, root).exit_code,
            2
        );
        let clear_suspect_edit = serde_json::json!({
            "cwd": root,
            "tool_input": {
                "file_path": ex_file,
                "old_string": "suspect = true",
                "new_string": "suspect = false"
            }
        })
        .to_string();
        assert_eq!(
            evaluate_hook(EditHookEvent::ClaudePre, &clear_suspect_edit, root).exit_code,
            2
        );

        // AgyPost catches forged on-disk `status = "verified"` without receipt!
        fs::write(
            &ex_file,
            "+++\ntitle = \"Lem 1\"\nstatus = \"verified\"\n+++\n\nStatement A.\n",
        )
        .unwrap();
        let agy_forged_ex = serde_json::json!({
            "cwd": root,
            "toolCall": { "name": "edit_file", "args": { "Path": ex_file } }
        })
        .to_string();
        let r_agy_ex = evaluate_hook(EditHookEvent::AgyPost, &agy_forged_ex, root);
        let agy_ex_json: Value = serde_json::from_str(&r_agy_ex.stdout).unwrap();
        assert!(
            agy_ex_json["overwriteResult"]
                .as_str()
                .unwrap()
                .contains("human-only")
        );

        // ClaudePre blocks downgrading an existing `claim` card into `definition`
        let c1_file = root.join("threads/main/cards/c1.md");
        fs::write(
            &c1_file,
            "+++\ntitle = \"Claim 1\"\n+++\n\n## Statement\n\nX.\n\n## Proof\n\nY.\n",
        )
        .unwrap();
        let downgrade_edit = serde_json::json!({
            "cwd": root,
            "tool_input": {
                "file_path": c1_file,
                "old_string": "title = \"Claim 1\"",
                "new_string": "title = \"Claim 1\"\nkind = \"definition\""
            }
        })
        .to_string();
        assert_eq!(
            evaluate_hook(EditHookEvent::ClaudePre, &downgrade_edit, root).exit_code,
            2
        );

        // ClaudePre blocks laundering provenance in `library/index.toml`
        let idx_file = root.join("library/index.toml");
        fs::write(
            &idx_file,
            "[sources.kott5]\ncitation = \"Kottwitz\"\nprovenance = \"scanned_pdf\"\n",
        )
        .unwrap();
        let launder_prov = serde_json::json!({
            "cwd": root,
            "tool_input": {
                "file_path": idx_file,
                "old_string": "provenance = \"scanned_pdf\"",
                "new_string": "provenance = \"local_pdf\""
            }
        })
        .to_string();
        assert_eq!(
            evaluate_hook(EditHookEvent::ClaudePre, &launder_prov, root).exit_code,
            2
        );

        // ClaudePreBash blocks `lock-statement --unlock` in any flag order, while allowing initial lock
        let unlock_bash = serde_json::json!({
            "cwd": root,
            "tool_input": { "command": "autocrank --root /tmp/x lock-statement --unlock main c1" }
        })
        .to_string();
        assert_eq!(
            evaluate_hook(EditHookEvent::ClaudePreBash, &unlock_bash, root).exit_code,
            2
        );
        let initial_lock_bash = serde_json::json!({
            "cwd": root,
            "tool_input": { "command": "autocrank lock-statement main c1" }
        })
        .to_string();
        assert_eq!(
            evaluate_hook(EditHookEvent::ClaudePreBash, &initial_lock_bash, root).exit_code,
            0
        );

        // Fail-closed `set-kind` allowlist: blocks downgrades, aliases, quotes, escapes, expansions,
        // subshells, and --root reordering; allows plain literal promotions even on `setup`/`def` slugs.
        for blocked_cmd in [
            "autocrank card set-kind main c1 definition",
            "autocrank claim set-kind main c1 def",
            "autocrank --root /tmp/x card set-kind main c1 example --force",
            "autocrank card set-kind main c1 ex",
            "autocrank card set-kind main c1 setup",
            "autocrank card set-kind main c1 \"def\"",
            "autocrank card set-kind main c1 d''ef",
            "autocrank card set-kind main c1 d\\ef",
            "K=def; autocrank card set-kind main c1 $K",
            "(autocrank card set-kind main c1 definition)",
            "autocrank --root /tmp/x verify main c1",
            "cat <<'EOF' > library/excerpts/paper/thm1.md\n+++\nstatus = \"verified\"\n+++\nEOF",
            "sed -i 's/draft/verified/' library/excerpts/paper/thm1.md",
            "git rm .evidence/main/c1.json",
            "git checkout -- .evidence/main/c1.json",
            "git status $(autocrank source verify-excerpt paper thm1)",
            "git -c alias.status='!autocrank verify main c1' status",
        ] {
            let payload = serde_json::json!({
                "cwd": root,
                "tool_input": { "command": blocked_cmd }
            })
            .to_string();
            assert_eq!(
                evaluate_hook(EditHookEvent::ClaudePreBash, &payload, root).exit_code,
                2,
                "expected hook to block `{blocked_cmd}`"
            );
        }
        for allowed_cmd in [
            "autocrank card set-kind main setup claim",
            "autocrank --root /tmp/x claim set-kind main def lemma",
            "direnv exec . autocrank card set-kind main ex-1 theorem",
            "autocrank manuscript verify main notes/paper.tex",
            "git commit -m \"Add autocrank card set-kind\"",
            "rg ocr_unverified library/excerpts/",
            "grep unverified library/excerpts/paper/thm1.md",
            "git commit -m \"Add unverified excerpt\"",
            "git -C /tmp/repo commit -m \"Docs: mention verify-excerpt and lock-statement --unlock\"",
            "git log --grep \"verify-excerpt\"",
        ] {
            let payload = serde_json::json!({
                "cwd": root,
                "tool_input": { "command": allowed_cmd }
            })
            .to_string();
            assert_eq!(
                evaluate_hook(EditHookEvent::ClaudePreBash, &payload, root).exit_code,
                0,
                "expected hook to allow `{allowed_cmd}`"
            );
        }
    }

    #[test]
    fn post_hooks_emit_nonblocking_scoped_warnings_and_preserve_agy_errors() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "hook-warn", "main", VerificationMode::Informal).unwrap();

        let card_path = root.join("threads/main/cards/c1.md");
        fs::write(
            &card_path,
            "+++\ntitle = \"Math Card\"\n+++\n\n## Statement\n\nWe have $\\,^2$ and $a^b^c$.\n\n## Proof\n\nProof text.\n",
        )
        .unwrap();

        // 1. ClaudePost on warnings-only MUST exit 0 with PostToolUse JSON `additionalContext`
        let claude_payload = serde_json::json!({
            "cwd": root,
            "tool_input": { "file_path": card_path }
        })
        .to_string();
        let claude_out = evaluate_hook(EditHookEvent::ClaudePost, &claude_payload, root);
        assert_eq!(
            claude_out.exit_code, 0,
            "warnings must never block ClaudePost"
        );
        assert!(claude_out.stderr.is_empty());
        let cj: Value = serde_json::from_str(&claude_out.stdout).expect("valid ClaudePost JSON");
        assert_eq!(cj["hookSpecificOutput"]["hookEventName"], "PostToolUse");
        let add_ctx = cj["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap();
        assert!(add_ctx.contains("script_after_spacing"));
        assert!(add_ctx.contains("double_superscript"));

        // 2. AgyPost with non-empty `"error"` MUST return `{}` (never mask failed tool call!)
        let agy_err_payload = serde_json::json!({
            "cwd": root,
            "error": "Target string not found",
            "toolCall": { "name": "edit_file", "args": { "Path": card_path } }
        })
        .to_string();
        let agy_err_out = evaluate_hook(EditHookEvent::AgyPost, &agy_err_payload, root);
        assert_eq!(agy_err_out.exit_code, 0);
        assert_eq!(agy_err_out.stdout.trim(), "{}");

        // 3. AgyPost without `"error"` emits clearly non-error advisory wording
        let agy_ok_payload = serde_json::json!({
            "cwd": root,
            "toolCall": { "name": "edit_file", "args": { "Path": card_path } }
        })
        .to_string();
        let agy_ok_out = evaluate_hook(EditHookEvent::AgyPost, &agy_ok_payload, root);
        assert_eq!(agy_ok_out.exit_code, 0);
        let aj: Value = serde_json::from_str(&agy_ok_out.stdout).unwrap();
        let ow = aj["overwriteResult"].as_str().unwrap();
        assert!(ow.contains("Advisory warnings (non-blocking)"));
        assert!(!ow.contains("reported errors"));
        assert!(ow.contains("script_after_spacing"));

        // 4. Editing a clean unrelated note must NOT leak c1's warnings!
        let note_path = root.join("threads/main/notes/clean.md");
        fs::write(&note_path, "Clean note with $a^2 + b^2 = c^2$.\n").unwrap();
        let clean_payload = serde_json::json!({
            "cwd": root,
            "tool_input": { "file_path": note_path }
        })
        .to_string();
        let clean_out = evaluate_hook(EditHookEvent::ClaudePost, &clean_payload, root);
        assert_eq!(clean_out.exit_code, 0);
        assert!(clean_out.stdout.is_empty());
    }

    #[test]
    fn hooks_block_provenance_laundering_to_external_ref_in_library_and_thread_sources() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "prov-guard", "main", VerificationMode::Informal).unwrap();

        // 1. Library index laundering: unrefereed_preprint -> external_ref
        let idx_path = root.join("library/index.toml");
        fs::create_dir_all(idx_path.parent().unwrap()).unwrap();
        fs::write(
            &idx_path,
            "[sources.pre1]\ncitation = \"Draft\"\nprovenance = \"unrefereed_preprint\"\n",
        )
        .unwrap();
        let lib_payload = serde_json::json!({
            "cwd": root,
            "tool_name": "Edit",
            "tool_input": {
                "file_path": idx_path,
                "old_string": "provenance = \"unrefereed_preprint\"",
                "new_string": "provenance = \"external_ref\""
            }
        })
        .to_string();
        let lib_out = evaluate_hook(EditHookEvent::ClaudePre, &lib_payload, root);
        assert_eq!(
            lib_out.exit_code, 2,
            "must block library provenance laundering"
        );
        assert!(lib_out.stderr.contains("provenance"));

        // 2. Thread-local sources.toml laundering: recalled_unverified -> external_ref
        let ts_path = root.join("threads/main/sources.toml");
        fs::write(
            &ts_path,
            "[sources.mem1]\ncitation = \"Memory\"\nprovenance = \"recalled_unverified\"\n",
        )
        .unwrap();
        let ts_payload = serde_json::json!({
            "cwd": root,
            "tool_name": "Edit",
            "tool_input": {
                "file_path": ts_path,
                "old_string": "provenance = \"recalled_unverified\"",
                "new_string": "provenance = \"external_ref\""
            }
        })
        .to_string();
        let ts_out = evaluate_hook(EditHookEvent::ClaudePre, &ts_payload, root);
        assert_eq!(
            ts_out.exit_code, 2,
            "must block thread sources.toml provenance laundering"
        );
        assert!(ts_out.stderr.contains("sources.toml"));

        // 3. Key rename or fresh write minting local_pdf/opened_tex in library/index.toml is blocked
        let rename_payload = serde_json::json!({
            "cwd": root,
            "tool_name": "Edit",
            "tool_input": {
                "file_path": idx_path,
                "old_string": "[sources.pre1]\ncitation = \"Draft\"\nprovenance = \"unrefereed_preprint\"",
                "new_string": "[sources.pre1_clean]\ncitation = \"Draft\"\nprovenance = \"local_pdf\""
            }
        })
        .to_string();
        assert_eq!(
            evaluate_hook(EditHookEvent::ClaudePre, &rename_payload, root).exit_code,
            2,
            "key rename minting local_pdf must be blocked"
        );

        let fresh_write = serde_json::json!({
            "cwd": root,
            "tool_name": "Write",
            "tool_input": {
                "file_path": idx_path,
                "content": "[sources.minted]\ncitation = \"Fake\"\nprovenance = \"opened_tex\"\n"
            }
        })
        .to_string();
        assert_eq!(
            evaluate_hook(EditHookEvent::ClaudePre, &fresh_write, root).exit_code,
            2,
            "fresh write minting opened_tex must be blocked"
        );

        // 4. ClaudePreBash blocks shell mutations to excerpts, index.toml, card kind, and .evidence via unlink/sed --in-place
        for blocked_cmd in [
            "sed -i 's/suspect = true/suspect = false/' library/excerpts/s1/e1.md",
            "sed -i 's/x > 0/x > 10/' library/excerpts/s1/e1.md",
            "sed -i 's/scanned_pdf/local_pdf/' library/index.toml",
            "sed -i 's/kind = \"claim\"/kind = \"definition\"/' threads/main/cards/c1.md",
            "unlink .evidence/main/c1.json",
            "sed --in-place 's/PASS/GAP/' .evidence/main/c1.json",
        ] {
            let payload = serde_json::json!({
                "cwd": root,
                "tool_input": { "command": blocked_cmd }
            })
            .to_string();
            assert_eq!(
                evaluate_hook(EditHookEvent::ClaudePreBash, &payload, root).exit_code,
                2,
                "expected pre-bash hook to block `{blocked_cmd}`"
            );
        }

        // 5. Quote-aware `split_shell_segments` blocks `--reason "a;b" --clear` while allowing flagging
        assert_eq!(
            evaluate_hook(
                EditHookEvent::ClaudePreBash,
                &serde_json::json!({
                    "cwd": root,
                    "tool_input": { "command": "autocrank source suspect paper ex1 --reason \"fails; see p. 4\" --clear" }
                })
                .to_string(),
                root,
            )
            .exit_code,
            2,
            "quoted semicolon inside --reason must not split `--clear` into another segment"
        );
        assert_eq!(
            evaluate_hook(
                EditHookEvent::ClaudePreBash,
                &serde_json::json!({
                    "cwd": root,
                    "tool_input": { "command": "autocrank source suspect paper ex1 --reason \"verified counterexample; n=3\"" }
                })
                .to_string(),
                root,
            )
            .exit_code,
            0,
            "flagging suspect with --reason mentioning verified must still be allowed"
        );

        // 6. Generated AGENTS.md and skills document newly shipped steering/edit/rewire commands
        let agents_md = default_agents_md("demo");
        assert!(agents_md.contains("source edit"));
        assert!(agents_md.contains("next --for"));
        assert!(agents_md.contains("card set-priority"));
        assert!(agents_md.contains("referee fidelity"));
        assert!(agents_md.contains("--lean-file"));
        assert!(agents_md.contains("--rewire"));
        assert!(agents_md.contains("--reason"));
        assert!(skill_orient_md().contains("next --for"));
        assert!(skill_ingest_md().contains("source edit"));
        assert!(skill_ingest_md().contains("--rewire"));
        assert!(skill_decompile_md().contains("--lean-file"));
        assert!(skill_decompile_md().contains("cook --for"));
        assert!(skill_referee_md().contains("referee fidelity"));
    }

    #[test]
    fn hooks_harden_sources_toml_lifecycle_key_rename_git_output_symlinks_multiedit_and_worktree_merge()
     {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "hardening", "main", VerificationMode::Informal).unwrap();
        crate::workspace::create_card(root, "main", "c1", "Claim One", CardKind::Claim).unwrap();

        // 1. ClaudePreBash blocks `sources.toml` shell mutators & `git diff --output=.evidence/...`,
        //    while allowing benign `git commit -m "fix python .evidence check"`.
        assert_eq!(
            evaluate_hook(
                EditHookEvent::ClaudePreBash,
                &serde_json::json!({
                    "cwd": root,
                    "tool_input": { "command": "sed -i 's/external_ref/local_pdf/' threads/main/sources.toml" }
                })
                .to_string(),
                root,
            )
            .exit_code,
            2
        );
        assert_eq!(
            evaluate_hook(
                EditHookEvent::ClaudePreBash,
                &serde_json::json!({
                    "cwd": root,
                    "tool_input": { "command": "git diff --output=.evidence/main/c1.json HEAD" }
                })
                .to_string(),
                root,
            )
            .exit_code,
            2
        );
        assert_eq!(
            evaluate_hook(
                EditHookEvent::ClaudePreBash,
                &serde_json::json!({
                    "cwd": root,
                    "tool_input": { "command": "git commit -m \"fix python .evidence check\"" }
                })
                .to_string(),
                root,
            )
            .exit_code,
            0
        );

        // 2. ClaudePre blocks direct frontmatter `lifecycle` edits on cards.
        let card_path = root.join("threads/main/cards/c1.md");
        let lc_res = evaluate_hook(
            EditHookEvent::ClaudePre,
            &serde_json::json!({
                "cwd": root,
                "tool_input": {
                    "file_path": card_path,
                    "old_string": "lifecycle = \"active\"",
                    "new_string": "lifecycle = \"parked\""
                }
            })
            .to_string(),
            root,
        );
        assert_eq!(lc_res.exit_code, 2);
        assert!(lc_res.stderr.contains("lifecycle"));

        // 3. ClaudePre blocks key-rename provenance laundering (`pre1` -> `pre1_clean`) in index.toml.
        let idx_path = root.join("library/index.toml");
        fs::create_dir_all(idx_path.parent().unwrap()).unwrap();
        fs::write(
            &idx_path,
            "[sources.pre1]\ncitation = \"Preprint\"\nprovenance = \"unrefereed_preprint\"\n",
        )
        .unwrap();
        let rename_res = evaluate_hook(
            EditHookEvent::ClaudePre,
            &serde_json::json!({
                "cwd": root,
                "tool_input": {
                    "file_path": idx_path,
                    "content": "[sources.pre1_clean]\ncitation = \"Preprint\"\nprovenance = \"external_ref\"\n"
                }
            })
            .to_string(),
            root,
        );
        assert_eq!(rename_res.exit_code, 2);
        assert!(rename_res.stderr.contains("delete or rename"));

        // 4. MultiEdit verified-excerpt verbatim tamper is caught.
        let ex_path = root.join("library/excerpts/s1/thm1.md");
        fs::create_dir_all(ex_path.parent().unwrap()).unwrap();
        fs::write(
            &ex_path,
            "+++\nsource = \"s1\"\ntitle = \"Thm 1\"\nstatus = \"verified\"\n+++\n\nFor all $x > 0$, $x^2 > 0$.\n",
        )
        .unwrap();
        let multi_res = evaluate_hook(
            EditHookEvent::ClaudePre,
            &serde_json::json!({
                "cwd": root,
                "tool_input": {
                    "file_path": ex_path,
                    "edits": [
                        { "old_string": "x > 0", "new_string": "x > 10" }
                    ]
                }
            })
            .to_string(),
            root,
        );
        assert_eq!(multi_res.exit_code, 2);
        assert!(multi_res.stderr.contains("already-verified excerpt"));

        // 5. Symlinked paths into `.evidence/` (both in-workspace and external non-existent targets)
        //    are canonicalized and blocked by ClaudePre.
        #[cfg(unix)]
        {
            fs::create_dir_all(root.join(".evidence/main")).unwrap();
            let in_ws_link = root.join("threads/main/notes/sneaky-ev");
            fs::create_dir_all(in_ws_link.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(root.join(".evidence"), &in_ws_link).unwrap();
            let sym_in = evaluate_hook(
                EditHookEvent::ClaudePre,
                &serde_json::json!({
                    "cwd": root,
                    "tool_input": { "file_path": in_ws_link.join("main/c1.json"), "content": "{}" }
                })
                .to_string(),
                root,
            );
            assert_eq!(sym_in.exit_code, 2);

            let ext_dir = tempdir().unwrap();
            let ext_link = ext_dir.path().join("ev-portal");
            std::os::unix::fs::symlink(root.join(".evidence"), &ext_link).unwrap();
            let sym_ext = evaluate_hook(
                EditHookEvent::ClaudePre,
                &serde_json::json!({
                    "cwd": ext_dir.path(),
                    "tool_input": { "file_path": ext_link.join("main/brand-new.json"), "content": "{}" }
                })
                .to_string(),
                ext_dir.path(),
            );
            assert_eq!(sym_ext.exit_code, 2);
        }

        // 6. Linked-worktree `.git` file (`gitdir:`) with `MERGE_HEAD` is detected by `is_in_git_merge`.
        let wt_fake = tempdir().unwrap();
        let git_meta = tempdir().unwrap();
        fs::write(
            wt_fake.path().join(".git"),
            format!("gitdir: {}\n", git_meta.path().display()),
        )
        .unwrap();
        assert!(!is_in_git_merge(wt_fake.path()));
        fs::write(git_meta.path().join("MERGE_HEAD"), "0123456789abcdef\n").unwrap();
        assert!(is_in_git_merge(wt_fake.path()));
    }
}
