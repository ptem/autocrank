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
2. Run `autocrank check`, `autocrank context` (workspace-wide multi-thread map) or `autocrank thread list`, `autocrank next` (or `autocrank next --for <thread>/<card>` to focus on one target theorem and its prerequisites), and `autocrank status` from the repository root.
   `autocrank next` surfaces unblocked frontier cards ordered by urgency and effective priority (`autocrank card set-priority <thread> <card> high|normal|low`) as well as broken links to `dead_end`, `parked`, or `abandoned` cards.
3. For the active thread (or a specific card), run `autocrank context <thread> [card]` (or `autocrank context <thread>/<card>`)
   instead of reading every card file by hand. Check ambient `standing_assumptions` and `[defaults]` via `autocrank convention list <thread>`.
   When looking up prior literature notes, theorems, or mounted `.spool` packs, use `autocrank search "<query>" [--spool <mount>]`
   (or `autocrank source search "<query>"` for unpacked `.tex`/PDF caches), `autocrank spool list`,
   `autocrank show @<mount>/<id> [--proof] [--deps]`, and `autocrank neighbors @<mount>/<id>`.
4. Check logged `dead_end` cards, `threads/<thread>/notes/charter.md` (if present), and any open `?` questions or exploration/triage notes under `threads/<thread>/notes/`.
5. Report concisely:
   - Current verification state of active cards and any blockers or flags.
   - Logged dead ends or source errata so we do not repeat refuted work.
   - The single most impactful next action (e.g. explore, triage, falsify, formal check, blind referee, or decompile next section).
"#
}

pub fn skill_ingest_md() -> &'static str {
    r#"---
name: autocrank-ingest
description: "Ingest or skim background mathematics literature (arXiv, DOIs, BibTeX, books, notes, talks, Stacks/Kerodon/Mathlib, or PDFs) as adopted sources: register the source, optionally attach a tracked transcript, map shared conventions, capture selective verbatim SRC excerpts, and optionally add EX sanity checks without creating claim cards."
---

# Literature Ingest and Triage (`autocrank`)

Use this skill whenever external literature is **taken as fact** or **skimmed for triage**
(zero proof re-auditing, zero `Needs referee` clutter on the Board).
If the user explicitly wants to audit, re-prove, or reconstruct proofs from the source line-by-line, use `/autocrank-decompile` instead.

## Choose the right depth first

- **Mounted `.spool` packs:** If a reference corpus (such as the Stacks Project) or settled thread is already packaged as a `.spool` file, mount it via `autocrank spool add <file-or-url>` (inspect cached packs with `autocrank spool store list` and `autocrank spool inspect <file>`) and cite `@<mount>/<id>` directly instead of duplicating individual statements into `library/excerpts/`. Use `autocrank spool import` + `autocrank spool lint --strict` when converting an entire external corpus.
- **Skim / triage only:** Register the source, capture a short relevance summary or reading map in `--note` or `threads/<thread>/notes/scratch.md` (and optionally attach a Markdown transcript), then stop. Do not create excerpts or cards for material nothing cites yet.
- **Adopted reference (cited by active research):** Register the source, map shared symbols into root `conventions.toml`, and pin **only load-bearing theorems and standing assumptions** as `SRC` excerpts.
- **Multi-book or reference-corpus intake:** Before creating excerpts or cards from textbooks or multi-source collections, lock scope upfront with the user: *selective highlights vs. exhaustive chapter-by-chapter coverage (including cross-text duplicate excerpts linked to shared cards and computational/tabular examples)*. Never silently skim chapters or drop cross-text citations when thorough coverage was requested.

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
   - For born-digital PDFs without arXiv `.tex`, render target pages with `autocrank source render-page <slug> <pages> --dpi 180` (comma- or space-separated ranges, max 40 pages per call) and read the PNGs visually.
   - For handwritten or dense scans, use a quick two-pass read: skim batches of 8 to 10 pages at `--dpi 140` to build a page outline and handwriting glossary in `notes/scratch.md`, then re-render target pages at `--dpi 250` to `300`. Never guess illegible symbols silently; mark every unclear glyph inline as `[? <slug> p. N: unclear whether X or Y]`.
3. **Map shared notation & ambient setups:**
   - Add reusable notation to workspace-root `conventions.toml` with `--source-notation` mapping source symbols to workspace symbols, plus `--expanded-tex` / `--expanded-typst` when shorthand macros need a full semantic expansion:
     `autocrank convention add --shared <key> --symbol '$...$' --def '...' --source-notation '<source symbol and section>' [--expanded-tex '<full TeX>'] [--expanded-typst '<full Typst>']`
   - Capture source-wide standing hypotheses and convention defaults (inspect canonical keys via `autocrank convention vocab`):
     `autocrank convention set-assumptions --source <slug> --text '...'` and `autocrank convention set-default --source <slug> <key>=<value>`
   - Only if the source introduces a multi-paragraph ambient construction needed across cards, create a `DEF` card:
     `autocrank new-card <thread> "<clean prose title>" --kind definition`
   - Keep formulas KaTeX-safe (`\begin{CD}...\end{CD}` or explicit arrow equations rather than raw `tikz-cd` inside cards/excerpts).
4. **Capture selective verbatim `SRC` excerpts (`library/excerpts/<slug>/*.md`):**
   - Pin only standing assumptions and statements that cards will actually cite (do not mirror whole chapters into `SRC` excerpts).
   - Always pass `--stdin` with a single-quoted heredoc so TeX backslashes are preserved, use `--locator` for non-page references (`"§II.5, p. 112"`, `"Tag 004Z"`, `"Slide 4"`, `"Prop. 4.1.2"`) or `--pages` for plain page ranges, optionally attach excerpt-local `--standing-assumptions` / `--default <k=v>` (hashed into the verification receipt; keeps the excerpt `draft` until human sign-off), and pass `--ocr` on scanned sources:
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
   - If you later doubt a published result, flag it with `autocrank source suspect <slug> <ex> [--reason "..."]` (pauses dependent Frontier and Cook runs) and escalate it to an audited claim via `autocrank card from-excerpt <audit-thread> <slug>#<ex> [--rewire]` (seeds `## Statement` from the excerpt, sets `audited_excerpt` without circular `sources`, copies root + transitive context conventions, and optionally rewires direct citers in one step) or `/autocrank-decompile`.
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
  audited cards cleanly via cross-thread `deps = ["<audit-thread>/<card>"]` without cluttering its Board.

## Steps

0. **Shell check:** If `flake.nix` and `nix` are present and `autocrank`, `pdftoppm`, `python3`, or `lean` are not on `PATH`,
   run commands inside the project shell (`direnv exec . autocrank ...` if `.direnv/` + `direnv` exist, else
   `nix develop --command autocrank ...` or `nix develop --command bash -c '...'` for heredocs). On non-Nix machines, run natively.
1. **Register and read the source honestly:**
   - Register via `autocrank source add` (arXiv, DOI, `.bib`, `--kind book|notes`, `stacks:`/`kerodon:`/`mathlib:`, or local PDF with `--scanned` for scans/handwriting).
   - For non-PDF material (slides, `.docx`, images, talks), convert to PDF (`autocrank source attach <slug> <file.pdf> [--scanned]`) or attach an anchored Markdown transcript (`autocrank source attach-transcript <slug> <transcript.md>`).
   - For PDFs without arXiv `.tex`, render pages to PNG (`autocrank source render-page <slug> <range> --dpi 180`, comma- or space-separated ranges up to max 40 pages per call, or `--dpi 140` coarse map followed by `--dpi 250` to `300` for handwritten/cramped math) and inspect visually. Never trust `pdftotext` alone, never guess illegible handwriting silently (`[? <slug> p. N: unclear whether X or Y]`), and never edit `provenance` in `library/index.toml`.
2. **Build the shared notation map and ambient setup (`conventions.toml`):**
   - Put cross-thread symbols in workspace-root `conventions.toml` (`autocrank convention add --shared ... --source-notation '...' [--expanded-tex '<full TeX>'] [--expanded-typst '<full Typst>']`);
     put audit-local notation in `threads/<audit-thread>/conventions.toml`.
   - Record thread-wide or source-wide standing hypotheses and `[defaults]` (`autocrank convention vocab`, `set-assumptions`, `set-default`) instead of repeating boilerplate hypotheses across every card.
   - Keep definitions crisp and KaTeX-safe (avoid brace-less superscripts like `\,^{(x)}`; use `\,{}^{(x)}`, and use `\begin{CD}...\end{CD}` or explicit arrow equations rather than raw `tikz-cd` inside cards).
3. **Capture selective verbatim `SRC` excerpts (or cite mounted `.spool` packs):**
   - When the source or a cited dependency already lives in a mounted `.spool` pack, query it via `autocrank search "<q>" --spool <mount>`, `show @<mount>/<id>`, and `neighbors @<mount>/<id>`, cite `@<mount>/<id>` via `autocrank link --auto @<mount>/<id>` (or `link --sync-body`), or copy an item for local proof reconstruction with `autocrank card adopt <thread> @<mount>/<id> [--rewire]`.
   - Pin standing assumptions, black-box results cited without proof, and audited statements verbatim via `--stdin` single-quoted heredoc with `--locator` (or `--pages`), optional `--standing-assumptions` / `--default <k=v>`, and `--ocr` on scanned PDFs:
     ```bash
     autocrank source add-excerpt <slug> "<Section & lemma title>" --locator "§3.2, pp. 77-83" --context "<prereq-slug>" --conv "<shared-key>" --stdin <<'EOF'
     ...
     EOF
     ```
   - Earlier sections or black-box results you trust without auditing stay **ONLY as `SRC` excerpts** (cite via `sources = ["<slug>#<ex>"]`).
   - Never run `autocrank source verify-excerpt` or set `status = "verified"` yourself.
4. **Split ONLY the audited or reconstructed material into atomic, prose-titled cards:**
   - **One core definition or theorem per card (strict atomicity):** Never bundle distinct theorems, lemmas, or unrelated corollaries into a composite card. For multi-chapter textbook or multi-book decompilations, lock coverage expectations upfront (selective vs. exhaustive, including cross-text duplicate excerpts linked to the same card and computational/tabular examples as `EX` cards) and emit a chapter/section-to-card coverage checklist before declaring a text complete.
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

pub fn skill_explore_md() -> &'static str {
    r#"---
name: autocrank-explore
description: "Run structured, computationally grounded divergent math research in threads/<thread>/notes/ without creating premature claim cards: optional charter setup, parallel exploration lenses, exact small-case probes, minimal inline diagrams, and an optional full-cycle explore-and-triage sweep returning one filtered report."
---

# Divergent Research Exploration (`autocrank`)

Use this skill to push beyond known results, probe boundaries, and uncover mechanisms or obstructions before committing anything to `cards/`.
To audit an existing report, card set, or external draft directly, use `/autocrank-triage`.

## Hard rules

1. **Zero `CLAIM` cards during exploration.** Write reports to flat `threads/<thread>/notes/explore-<topic>.md` (renders live in the Lab tab, stays unhashed and hidden from blind referees), probe scripts under `threads/<thread>/notes/scripts/`, and figure sources/renders under `threads/<thread>/notes/figures/`. Leave `cards/`, `checks/`, `library/`, and `.evidence/` untouched until the user approves promotions afterward.
2. **Evidence over storytelling.** Every candidate must include an executed check or explicit construction, its **stripped mathematical statement** (wrapper jargon removed), exact raw fingerprints (sequences, tables, polynomials, minimal witnesses), and an honest status tag: `[PROVED SKETCH]`, `[COMPUTED TO ...]`, `[OBSTRUCTION FOUND]`, or `[REFUTED AT ...]`.
3. **Separate borrowed engines from new claims.** Tag any imported theorem or cross-field tool `[ENGINE / BORROWED]` on sight so it is never later misremembered as original.
4. **Record refuted hunches.** Log refuted conjectures with their minimal counterexample so future sweeps do not repeat them.

## Choose a mode first

- **Interactive scout (default):** Run one exploration round, write `threads/<thread>/notes/explore-<topic>.md`, and stop so the user can steer or run `/autocrank-triage`.
- **Full-cycle sweep (when asked to run automated parallel explorers and filter the results):** Run parallel explorer subagents, automatically pipe their stripped raw candidates into a fresh zero-history `/autocrank-triage` pass (using the `S / A / B / C / D / F` scale), and deliver one clean report with surviving `S` and `A` results on top and `C / D / F` items collapsed into a compact rejected-items appendix.

## Steps

0. **Shell check and orient:** Use `direnv exec .` or `nix develop --command` if `flake.nix` + `nix` are present and tools are not on `PATH` (otherwise run natively). Run `autocrank context <thread>` and `autocrank convention list <thread>` (checking ambient `standing_assumptions`, `[defaults]`, and `expanded_tex`), inspect `library/` baselines, mounted `.spool` packs (`autocrank search`, `show @<mount>/<id>`, `neighbors @<mount>/<id>`), and logged `DEAD` cards, and read `threads/<thread>/notes/charter.md` if present.
1. **Optional charter calibration:**
   - Trigger ONLY if `threads/<thread>/notes/charter.md` does not exist (or the user asks to recalibrate) and the direction or taste bar is open. Skip immediately if the user gave a clear brief or says "just run it."
   - Use the harness's native interactive question tool if available (otherwise plain text Q&A) for 1 to 2 tight batches (3 to 5 questions total), proposing concrete defaults inferred from `library/` so the user can accept or override quickly:
     1. **Goal shape:** close a concrete open problem/obstruction, build a structural or constructive explanation (e.g., bijection, geometric model), push a family to its failure boundary, or map open territory.
     2. **Native dialect and audience:** target community's objects and terminology (and which neighboring formalisms belong only as hidden engines or `A [Bridge]` translations).
     3. **Quality criteria:** what counts as a high-value win here (sharp obstructions, phase transitions, explicit maps, exact collapses, structural invariants).
     4. **Anti-goals:** low-value directions to drop early (routine parameter tweaks, notation relabeling, asymptotics without finite mechanism, retreads).
     5. **Baselines, neighboring dialects, and databases:** propose 3 to 5 adjacent communities and domain-appropriate invariant databases (e.g., OEIS, LMFDB, FindStat, Stacks/Kerodon, Mathlib, zbMATH) for the user to confirm or tweak.
   - Save the distilled 10 to 20 line charter to `threads/<thread>/notes/charter.md`.
2. **Assign 2 to 4 complementary exploration lenses:**
   Pick distinct angles aligned with the charter rather than redundant brainstorming:
   - *Boundary and obstruction:* push parameters until naive generalizations break; isolate minimal failures, thresholds, and impossibility obstructions.
   - *Mechanism / dual representation:* attack the same object from a contrasting viewpoint (combinatorial/bijective vs analytic/generating-function, geometric vs algebraic) to explain *why* formulas hold.
   - *Negative space and defects:* study sign changes, remainders, differences, and cancellations for hidden structured objects.
   - *Uniqueness and phase change:* test which special cases are sporadic versus infinite families, tracking where the mechanism genuinely changes.
   - *Cross-field tool probe (optional):* test whether an external tool breaks a wall the native literature hit (tagged `[ENGINE / BORROWED]`).
3. **Run explorers (parallel subagents when supported, sequential otherwise):**
   Give each explorer `notes/charter.md`, relevant `library/` baselines, mounted `.spool` packs (`autocrank search`, `show @<mount>/<id>`, `neighbors @<mount>/<id>`), logged `DEAD` cards, its assigned lens, and a strict contract:
   - Leave `cards/`, `library/`, and `.evidence/` untouched; place probe scripts in `threads/<thread>/notes/scripts/`.
   - Return at most the 3 to 5 sharpest surviving candidates per lens (native statement, naked form, status tag, script path, exact raw fingerprints) plus a brief killed-hunches list and honest "could this be routine or known?" flags.
4. **Synthesize a readable report with tasteful visuals:**
   - **Prose and reporting discipline:** Follow any prose, writing, or deslopping rules/skills active in the user's environment. Write clear, direct mathematical exposition in connected prose; lead with what actually survived, cut promotional fluff, and keep formulas KaTeX-safe.
   - **Harness-aware report delivery:** Always save the canonical note to `threads/<thread>/notes/explore-<topic>.md` (with figure sources in `threads/<thread>/notes/figures/`). If the active harness provides a user-facing Markdown artifact or rich report pane (such as Antigravity), also publish the finished report as a user-facing artifact (copying any embedded PNG/SVG figures into the artifact directory so images render inline) and keep the chat reply concise, pointing to the artifact and open decisions. In terminal harnesses without an artifact pane (such as Claude Code or Codex CLI), output a clean, readable summary directly in chat alongside the saved note. Never invoke this skill inside automated `autocrank cook` worker turns (`AUTOCRANK_COOK_WORKER=1`).
   - **Minimal inline visuals (where genuinely helpful):** Add 1 to 4 clean diagrams that illuminate a structure, bijection, graph, obstruction, or quantitative curve without replacing any exact statement or formula. Use inline KaTeX (`\begin{CD}...\end{CD}`, arrays) for commutative diagrams and small tables (renders in both `autocrank serve` and IDE viewers). For geometric, combinatorial, or plotted figures, generate `.svg`, `.png`, or self-contained single-file offline `.html` explorers in `threads/<thread>/notes/figures/` and embed them in trail Markdown with `![caption](figures/plot.html)` (or `.svg`/`.png`). Zero-CDN rule for `.html` figures: use inline `<style>`, `<script>`, `<svg>`, or `<canvas>` only; never emit `<script src="https://...">`, `<link href="https://...">`, `@import`, or `fetch()` (Lab serves `.html` figures inside a network-isolated sandboxed iframe).
   - **In Interactive scout mode:** Write `threads/<thread>/notes/explore-<topic>.md` with: *Overview & Charter*, *Surviving Candidates*, *Borrowed Engines / Possible A [Bridge] Items*, *Refuted Hunches & Minimal Obstructions*, and *Open Frontiers*. Stop and recommend `/autocrank-triage` before promoting any candidate to `cards/`.
   - **In Full-cycle sweep mode:**
     a. Collect all explorer candidates, strip narrative hype, and pass ONLY the numbered bare statements, script paths + raw fingerprints, `library/` baselines, and `notes/charter.md` to **fresh, zero-history triage subagent(s)** executing `/autocrank-triage`.
     b. Write one filtered report to `threads/<thread>/notes/explore-<topic>.md` ordered strictly by tier:
        1. **Executive tier scorecard** (counts across `S / A / B / C / D / F` plus a 2 to 3 sentence takeaway).
        2. **`S` Flagship candidates and `A` Strong results (`A [New]` and `A [Bridge]`)** in native dialect with minimal illuminating diagrams, scripts, exact fingerprints, and dialects checked.
        3. **`B` Modest observations** (concise list, if substantive) and **Folklore calibration shortlist** (2 to 3 jargon-free questions ready for MathOverflow or boundary experts).
        4. **Sharpest open frontiers** for a follow-up round.
        5. **Compact rejected-items and prior-art appendix (`C` / `D` / `F` / explorer dead ends):** 1 line per item with citation, 5-line derivation, or counterexample so refuted directions are not repeated.
     c. Stop and wait for the user to approve which `A [Bridge]`/`C` sources to ingest (`autocrank source add`) and which `S`/`A [New]` candidates to promote (`autocrank new-card`). When promoting accepted results, keep each card atomic and factor supporting lemmas or definitions cleanly via `autocrank card extract` (internal helper lemmas with active dependent callers are evaluated on logical necessity rather than standalone novelty during triage).
"#
}

pub fn skill_triage_md() -> &'static str {
    r#"---
name: autocrank-triage
description: "Adversarially triage candidate math results from an exploration report, existing autocrank cards, or an external draft/preprint into S/A/B/C/D/F tiers via fast falsification, blind 5-line deflation, taste checks, invariant DB fingerprinting, and single-dialect prior-art fan-out without mutating cards."
---

# Adversarial Novelty, Deflation, and Taste Triage (`autocrank`)

Use this skill to separate real, high-value mathematics from false claims, disguised corollaries, routine filler, and known literature.
Works standalone on any input: an `autocrank-explore` report (`threads/<thread>/notes/explore-*.md`), existing `threads/<thread>/cards/`, or an external **unvetted draft** (pasted LLM output, draft `.tex`, or preprint PDF).

## Hard rules

1. **Strictly read-only on `cards/`, `library/`, and `.evidence/`.** Deliver the triage report directly (and optionally save to `threads/<thread>/notes/triage-<topic>.md` inside a workspace). Never create, edit, park, or delete cards without user approval.
2. **Never claim "proved novel."** Only failure (`F`), triviality (`D`), and prior art (`A [Bridge]` / `C`) can be proved. Every surviving novel item (`S`, `A [New]`, `B`) is strictly **provisional** and must state the exact attacks it survived and remaining blind spots.
3. **Blind to hype.** Strip promotional framing ("unified framework", "deep duality", "groundbreaking") and `## Notes` commentary before evaluating any claim.
4. **Fail cheap before searching.** Execute strictly in cost order: Stage 1 (`F` falsification) -> Stage 2 (`D` blind deflation and taste filter) -> Stage 3 (`S / A / B / C` fingerprinting and multi-dialect prior-art fan-out). Never spend web searches on false, vacuous, or 5-line-corollary claims.

## Tier scale (`S` flagship to `F` false)

- **`S` (Flagship candidate, provisional novel):** Cleared all checks with a genuine mechanism (explicit bijection/construction, sharp obstruction/impossibility, phase transition, or unexpected exact collapse).
- **`A` (Strong result):** Either **`A [New]`** (clean provisional novel proposition) or **`A [Bridge]`** (known in another field, unfamiliar in target community, high editorial value as a concise attributed translation/engine).
- **`B` (Modest / serviceable):** True, survives 5-line deflation, yet narrow reach or limited mechanism (proposition, remark, or `EX` card rather than headline theorem).
- **`C` (Known in target field):** Classical or published in the target literature; cite as `SRC` only if needed, zero `CLAIM` cards.
- **`D` (Deflated / routine):** True, yet follows in 5 lines or fewer from baselines or fails taste checks; drop or demote to a brief remark.
- **`F` (False / vacuous / circular / ill-posed):** Concrete counterexample, unsatisfiable hypotheses, circular check/proof, or broken definitions; rejected at Stage 1.

## DAG-aware rule for existing workspace cards

When triaging existing `threads/<thread>/cards/` inside an `autocrank` repository, distinguish endpoints from internal helper lemmas before grading:
- **Endpoints, terminal cards, `explore` reports, and external drafts** (cards with zero active dependents, thread `exports`, or external inputs): apply the full `S / A / B / C / D / F` novelty scale and 5-line deflation check strictly.
- **Internal helper `claim` cards** (cards with at least one active dependent in the DAG): judge on **logical necessity, load-bearing clarity, and statement/proof cleanliness** rather than standalone novelty. Never recommend demoting or removing a necessary helper lemma simply because it is small or routine.
- **Unreferenced orphan `claim` cards** (no active dependents and not a target endpoint or export): flag for parking or pruning unless they stand on their own merits as an endpoint.
- **Bloated monolithic cards:** recommend factoring supporting steps cleanly via `autocrank card extract <thread> <card> "<title>"` rather than merging helpers into one unreadable statement.

## Steps

0. **Shell check, input check, and minimal calibration:**
   - Use `direnv exec .` or `nix develop --command` if `flake.nix` + `nix` are present and tools are not on `PATH` (otherwise run natively).
   - Read `threads/<thread>/notes/charter.md` if inside a workspace. For dense or scanned PDFs, render key pages visually rather than trusting `pdftotext`.
   - Skip long interviews on unvetted drafts or direct audit requests. Ask 1 to 2 quick questions (via the harness's native question tool if available, with defaults) ONLY if the target community/dialect or whether `A [Bridge]` translations count as valuable is genuinely unclear.
1. **Stage 1: Atomize and smoke-test (`F` filter, essential for unvetted drafts):**
   - Strip rhetorical prose and split the input into a numbered inventory of **atomic mathematical assertions** (separating definitions, borrowed machinery, and claimed results; discard vague non-claims).
   - For unverified inputs (external drafts, unscripted claims), run fast exact small-case, boundary, and hypothesis-satisfiability checks (Python/Sage/PARI) to verify each claim is well-posed and numerically consistent. For already-scripted cards or reports, confirm scripts test independent ground truth rather than a circular formula.
   - Immediately grade anything broken, vacuous, circular, or ill-posed **`F`** with its concrete witness, and exclude it from Stages 2 and 3.
2. **Stage 2: Blind internal deflation and taste audit (`D` filter, offline before web search):**
   Run in a **fresh, zero-history, read-only subagent** (when supported) given ONLY the stripped atomic claims, `library/` baselines, adopted mounted `.spool` pack baselines (when applicable), and `notes/charter.md`. For every Stage 1 survivor:
   - **Bare-object reduction:** Rewrite the claim as a bare sequence, bare generating function/equation, bare algebraic/geometric equality, or bare bijection with all wrapper jargon stripped away.
   - **5-line deflation test:** Actively try to derive the bare claim in 5 lines or fewer from baseline theorems (differentiating, specializing, conjugating, dualizing, taking log-derivatives, substituting standard identities). If it collapses in 5 lines, grade **`D`** even if nobody printed that exact line.
   - **Taste checklist:** Flag every hit explicitly (severe hits grade **`D`**; milder hits cap the claim at **`B`**):
     - *Unnecessary machinery:* imports heavy formalism without using any theorem unavailable elementarily.
     - *Tautological reformulation:* restates a known definition or identity in heavier symbols with no added constraint or consequence.
     - *Routine parameter tweaks:* copy-paste generalization adding indices or restrictions with no new obstruction, mechanism, or phase change.
     - *Definition inflation:* invents bespoke notation or terms chiefly to disguise triviality or evade standard keywords.
     - *Dialect drift:* framed in an alien subfield's vocabulary rather than the target domain (unless justified as an `A [Bridge]` translation).
     - *Headline inflation:* claims "Main Theorem" status for a small observation, numeric table, or short corollary lacking a genuine mechanism.
3. **Stage 3: Invariant fingerprinting and multi-dialect prior-art fan-out (`S / A / B / C`, survivors only):**
   - **Compute language-independent fingerprints** via script (raw integer sequences, coefficient triangles, $q$-expansions, small-$n$ counts, canonical invariants, normalized algebraic skeletons with standard variable names, and boundary specializations).
   - **Check mounted `.spool` packs and invariant/formula databases first** as appropriate to the field: run `autocrank search "<q>" [--spool <mount>]`, `show @<mount>/<id>`, and `neighbors @<mount>/<id>` against mounted `.spool` corpora (such as Stacks or theorem-search), check workspace `standing_assumptions`/`[defaults]` and `expanded_tex` so hidden hypotheses are not missed, and query OEIS, LMFDB, FindStat, zbMATH / Approach0 formula search, arXiv TeX search, Stacks Project, Kerodon, Mathlib, or Graded Ring Database. Separate "the sequence/object exists in a database" from "this specific realization, bijection, or obstruction is known."
   - **Multi-dialect terminology fan-out:** List 3 to 5 neighboring subfields studying the same object under different names, translate surviving claims into each field's native vocabulary, and run **separate, single-dialect searches** (in parallel subagents clustered by topic when supported). Never rely on mixed-dialect queries.
   - **Anchor citation and monograph check:** On the 3 to 5 closest anchor papers, inspect bibliographies, "Note added in proof" remarks, forward citations (OpenAlex, Semantic Scholar, zbMATH, MathSciNet), and canonical monographs or textbook exercises.
4. **Stage 4: Readable triage report, minimal visuals, and stopping line:**
   - **Prose and visuals:** Follow any writing or deslopping skills/rules active in the user's environment. Write crisp, plain-English exposition with zero filler. Where a compact visual clarifies a counterexample, reduction chain, obstruction, or structural map (for example, a KaTeX `\begin{CD}` diagram, a small compiled TikZ/SVG structure, or a quick data plot for an `S`/`A` survivor or `F` counterexample), inline it cleanly as a supplement to the exact formulas and inspect rendered images visually.
   - **Harness-aware report delivery:** Inside a workspace, optionally save the canonical note to `threads/<thread>/notes/triage-<topic>.md` (with figure sources in `threads/<thread>/notes/figures/`). If the active harness provides a user-facing Markdown artifact or rich report pane (such as Antigravity), publish the triage report as a user-facing artifact (copying any embedded PNG/SVG figures into the artifact directory so images render inline) and keep the chat reply short, highlighting the tier counts and open decisions. In terminal harnesses without an artifact pane (such as Claude Code or Codex CLI), deliver the clean, formatted report directly in chat. Never invoke this skill inside automated `autocrank cook` worker turns (`AUTOCRANK_COOK_WORKER=1`).
   - **Report layout:**
     1. **Executive tier scorecard:** counts across `S / A [New] / A [Bridge] / B / C / D / F` and a plain summary of what actually holds up.
     2. **Ranked breakdown (`S` down to `F`):** full evidence for `S` and `A` (mechanisms, fingerprints, databases, dialects searched, remaining blind spots such as pre-1995 monographs or unpublished folklore); concise single-line entries for `C`, `D`, and `F` (exact citation, 5-line derivation/red flag, or counterexample witness).
     3. **Folklore calibration shortlist:** for top `S` / `A [New]` survivors, 2 to 3 completely jargon-free, single-paragraph questions ready for MathOverflow or emailing boundary experts.
     4. **Proposed workspace actions (wait for approval):** concrete `autocrank source add`, `autocrank new-card`, `autocrank card extract`, `autocrank card set-lifecycle`, or a staged batch plan via `autocrank crystallize stage <plan.json>` (with `triage_ref` pointing to `notes/triage-<topic>.md` and `rows` using `create_new`, `update_proof`, `link_existing`, or `attach_check`) only for items the user decides to act on.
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
     `autocrank referee run <thread> <claim> --driver <driver> [--no-eval]` (spawns a fresh zero-history subprocess with optional sandboxed Python/Sage scratchpad evaluation via `autocrank-eval`).
   - **Harness-native (Claude Code / OpenAI Codex / Antigravity without separate CLI):**
     a. Generate the blind prompt packet (automatically strips unhashed `## Notes` and uncited `dead_end` cards,
        tags every auditable line with section anchors `[S:N]`, `[P:N]`, `[PF:N]`, `[DEP:N]`,
        `[CONV:N]`, `[EX:N]`, `[CHK:N]`, `[DIFF:N]`, and inlines bound check scripts, ambient
        `standing_assumptions` and `[defaults]`, `expanded_tex` definitions, cross-thread upstream
        conventions, excerpt locators, and cited `@<mount>/<id>` spool statements/scopes):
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
     c. Record `GAP`, `FAIL`, or `ABSTAIN` findings non-interactively via:
        `autocrank referee record <thread> <card> --reviewer "<model-or-harness>"`
        (Piped `VERDICT: PASS` requires an interactive human terminal or Workbench confirmation;
        for automated `PASS` verdicts, run `autocrank referee run <thread> <card> --driver <driver>`.)
3. Never rewrite the proof inside the referee step. If the verdict is `GAP` or `FAIL`, present the
   concrete defects so the author or a separate development turn can address them. If the verdict is
   `ABSTAIN`, pause for human review of the missing definition, excerpt, or external computation.
4. **Opt-in statement fidelity check:** after editing a card statement, verify semantic equivalence
   against an earlier git revision or audited excerpt via
   `autocrank referee fidelity <thread> <card> --against <git-ref>|--against-excerpt`
   (or `autocrank prompt fidelity ...` in a fresh zero-history subagent).
"#
}

pub fn skill_manuscript_md() -> &'static str {
    r#"---
name: autocrank-manuscript
description: "Assemble, adapt, and audit cross-thread manuscripts (notes or paper drafts) using the deterministic autocrank manuscript CLI without mutating canonical cards or Merkle hashes."
---

# Manuscript Assembly and Per-Slot Audits (`autocrank`)

Use this skill to structure, draft, refine, and audit a workspace manuscript under `manuscripts/<slug>/` from verified cards across threads while keeping canonical `threads/` cards untouched.

## Hard rules

1. Never run manuscript mutations or audits inside an automated `autocrank cook` worker (`AUTOCRANK_COOK_WORKER=1`).
2. Keep local wording edits inside `manuscripts/<slug>/paper.tex` (or `paper.typ`) fences via `autocrank manuscript set-prose` and `autocrank manuscript set-slot`. Never edit `.evidence/` directly.
3. Never grade your own adapted statement or proof in the same chat session. Always run `autocrank manuscript fidelity` / `audit-proof` with an external `--driver` OR pass `autocrank prompt manuscript-fidelity|manuscript-proof` to a fresh, zero-history, read-only subagent and pipe its fenced verdict into `record-fidelity` / `record-proof`.

## Workflow

1. **Create and seed:**
   - Start personal notes (`article`, no abstract) or a paper draft (`amsart`, fenced abstract):
     `autocrank manuscript new <slug> --preset notes|paper [--title "..."] [--author "..."] [--thread <t> | --for <t>/<card>]`
   - Or seed an existing manuscript topologically from a thread or a target card and its prerequisites:
     `autocrank manuscript seed <slug> (--thread <t> | --for <t>/<card>)`
2. **Inspect state:**
   - Run `autocrank manuscript inspect <slug> [--json]` to read sections, prose IDs, slot IDs, sync states, `backing` helpers, per-slot fidelity/proof audit states, missing or out-of-order dependencies, and offline precheck findings.
3. **Adapt prose and card slots surgically:**
   - Update paper title, authors, or fenced abstract via `autocrank manuscript meta <slug> [--title ...] [--author ...] [--abstract-stdin | --no-abstract]`.
   - Write narrative or standing-assumption prose via `autocrank manuscript set-prose <slug> <prose-id> --stdin` (pass `--setup true` on standing-assumption blocks so downstream Statement Fidelity hashes include them alongside thread/source `standing_assumptions` and `[defaults]` while normal narrative edits never invalidate receipts).
   - Cited `@<mount>/<id>` spool items auto-emit BibTeX entries into `references.bib`, and `expanded_tex` / `expanded_typst` conventions drive expanded notation mode when configured on the manuscript.
   - Adapt a card slot's presentation or local wording via `autocrank manuscript set-slot <slug> <slot> [--env ...] [--display-title ... | --hide-title] [--add-backing <t>/<c>] [--statement-file ...] [--proof-file ...]` (`backing` helpers stay reference-only by default; pass `--splice-backing` only when explicitly folding helper proofs inline).
   - Reconcile canonical card edits via `autocrank manuscript sync <slug> [--accept-clean | --accept <slot> | --keep-local <slot> | --check]`.
4. **Audit modified slots independently (blind context only):**
   - Verbatim `Synced` slots need zero slot audits.
   - For locally edited slots, run Statement Fidelity and Proof Audit independently:
     - External driver:
       `autocrank manuscript fidelity <slug> [<slot> | --all-modified] [--driver <drv>] [--model <m>] [--effort <level>]`
       `autocrank manuscript audit-proof <slug> [<slot> | --all-modified] [--driver <drv>] [--model <m>] [--effort <level>]`
     - Harness-native fresh subagent:
       1. Print the blind packet with `autocrank prompt manuscript-fidelity <slug> <slot>` (or `manuscript-proof`).
       2. Spawn a fresh, zero-history, read-only subagent with the packet inline and forbid tool calls.
       3. Pipe the subagent's fenced output into `autocrank manuscript record-fidelity <slug> <slot> --stdin` (or `record-proof`).
5. **Precheck, compile, and whole-draft manuscript audit:**
   - Run `autocrank manuscript precheck <slug>` (catches recorded blocking slot drift/failures, unresolved refs/wikilinks, flagged sources, and LLM artifacts offline; unchecked overrides and `ABSTAIN` emit non-blocking warnings).
   - Compile via `autocrank manuscript compile <slug>` and run the standalone whole-draft manuscript audit via `autocrank manuscript verify <slug>`.
"#
}
