[Home](./index.md) · [Getting started](./getting-started.md) · [Cards & sources](./cards.md) · [Spools](./spools.md) · [Workflows](./workflows.md) · [Agents](./agents.md) · [Web app](./workbench.md) · [Sharing](./sharing.md) · [CLI reference](./cli-reference.md)

# Workflows

Real math research rarely splits cleanly between reading a paper and proving something new. You unpack an existing lemma, catch an index typo, write a toy computational example to build intuition, then open a second thread that builds on those lemmas to prove your own theorem.

`autocrank` keeps all of that in one dependency graph inside one Git repository.

---

## The 4-step daily loop

Most sessions follow the same four steps, whether you work by hand, with a web chatbot, or with a coding agent:

1. **Orient:** Run `autocrank next` (or press `F` for **Frontier** on the Board) to see unblocked leaves at the bottom of the graph. If you work with collaborators, sync incoming changes first (`autocrank sync` or the **Sync** tab), and check open `?` questions in `## Notes` or `notes/scratch.md`.
2. **Work the math:** Add papers as `SRC` excerpts, pin shared symbols in `conventions.toml`, explore open directions in `threads/<thread>/notes/` via `/autocrank-explore` (with optional `notes/charter.md` taste calibration and full-cycle sweep mode), and audit candidates or external drafts with `/autocrank-triage` (`S / A / B / C / D / F` tiers) before promoting surviving results into `DEF`, `EX`, and `CLAIM` cards. Lock settled theorem statements (`autocrank lock-statement`), record refuted strategies as `DEAD` cards (`autocrank new-card ... --kind dead_end`), and bind Python, Sage, PARI/GP, or Lean 4 checks (`autocrank run-check`).
3. **Audit and sign off:** Run deterministic prechecks (`autocrank referee precheck`), then run a blind referee in a fresh zero-history process (`autocrank referee run` or **Copy blind referee prompt**). Get a cross-family second opinion on tough cards if you want one. Confirm transcribed `SRC` excerpts against their PDF pages in the **Library** tab, and record human sign-off (`autocrank verify`) once you have checked the proof yourself.
4. **Wrap up:** Distill key heuristics, errata, and open `?` questions into `## Notes` or `notes/scratch.md` before closing a long chat. Run `autocrank check` (which also emits non-blocking KaTeX lint and stale-receipt warnings; pass `--strict-math` to fail CI on KaTeX warnings) and `autocrank manuscript verify` before sending out a full `.tex`/`.typ` paper, then sync with `autocrank sync`.

---

## Five ways to work

You can adopt as much or as little automation as fits the problem:

1. **Manual / shared lab workstation (zero AI):** Edit cards in the browser **Card** modal or your own editor, run local Python/Sage/PARI/Lean scripts, lock statements, check PDF excerpts side by side in **Library**, and sync with collaborators through `/sync`.
2. **Ideate by hand, automate checks and formalization:** Write definitions, statements, and proof sketches yourself, lock the statements with `autocrank lock-statement`, and bring an agent in only to write falsification scripts, chase index algebra, or formalize finished steps in Lean 4.
3. **Plain web chatbot (ChatGPT, Claude.ai, Gemini web; zero CLI install):** Open any card in the **Card** modal and click **Copy card context** in the **Audit** tab. That copies a self-contained packet (scoped conventions, full card plus `## Notes`, prerequisites, cited excerpts, bound check results and sources, prior referee reports, and linked dead ends) ready to paste into a browser chat. When the proof is ready for review, open a *fresh* chat, click **Copy blind referee prompt** (which strips `## Notes` and dead ends), and paste the returned `autocrank-verdict` block into the **Record manual referee verdict** drawer.
4. **Coding agent beside the browser (`Claude Code`, `OpenAI Codex`, `Antigravity`, `Gemini CLI`, `pi`):** Open your math repo directly in your agent and keep `autocrank serve` open beside it. Edits, check receipts, and referee verdicts refresh live without clobbering unsaved browser text (see [Agents](./agents.md)).
5. **Headless CLI and optional batch mode:** Drive the full loop from a terminal (`next`, `context`, `run-check`, `referee run`, `verify`, `sync`). Once a project already has several unblocked frontier cards, `autocrank cook` and Board **Cook** offer an optional isolated-worktree batch mode, and `autocrank cook diff <branch>` / `autocrank cook merge <branch>` let you inspect drift, verify `.evidence/` integrity, and land branches safely from the terminal. Batch mode is optional, never required to use `autocrank`.

---

## 1. Papers and sources (`SRC` excerpts vs proof audits)

Register papers, books, DOIs, `.bib` files, grouped references (`stacks:<TAG>`, `kerodon:<TAG>`, `mathlib:<Decl>`), direct PDF URLs, or local PDFs with `autocrank source add`. For arXiv papers, `autocrank` fetches metadata, the PDF, and raw `.tex` source. For born-digital PDFs, when `pdftotext` (`poppler-utils`) is installed it indexes page text for offline `autocrank source search` (without `pdftotext`, `autocrank` warns, stores the PDF conservatively as `scanned_pdf`, and lets you index locally later with `autocrank source fetch --rescan`). For scanned or handwritten PDFs, pass `--scanned` so `pdftotext` is skipped cleanly and excerpts stay `ocr_unverified` (`SRC?`) until verified against page images. For non-PDF material (talks, slides, lecture transcripts), register the citation first and attach a git-tracked Markdown transcript via `autocrank source attach-transcript <id> <transcript.md>`.

Decide how you are using a paper before creating cards:

- **Taking a paper's theorems as given (`/autocrank-ingest`):** Keep each cited result once as a Library `SRC` excerpt under `library/excerpts/<source>/`, link prerequisite `context` excerpts and shared root `conventions`, and cite `source#slug` directly from any thread. Do not copy accepted background theorems into `CLAIM` cards. If you later spot or confirm a published error, flag it with `autocrank source suspect <source> <slug>` or record a confirmed erratum with `autocrank source erratum <source> <slug> --note "..." [--superseded-by <thread>/<card>]`.
- **Checking or formalizing a paper's proofs (`/autocrank-decompile`):** Keep the original statements as `SRC` anchors in the Library, then unpack the paper's definitions, calculations, and lemmas into `DEF`, `EX`, and `CLAIM` cards inside a thread so you can bind checks and run blind referees on every step. To promote a single ingested excerpt straight into an audited `CLAIM` card, run `autocrank card from-excerpt <thread> <source>#<excerpt> [--lock] [--rewire]`: it records `audited_excerpt` separately from `sources` (preventing circular citations and `suspect` deadlocks), seeds `## Statement`, copies root and transitive context conventions, links prerequisite `context` excerpts in `sources`, and with `--rewire` updates direct active citers from `sources` to `deps`.

Because `pdftotext` scrambles stacked subscripts and cocycle indices, render dense pages to PNG (`autocrank source render-page <source> <pages> --dpi 180`) and read the images directly. Save verbatim excerpts via `autocrank source add-excerpt --stdin <<'EOF'` so your shell never eats TeX backslashes (exact command recipes live in [CLI reference § Common recipes](./cli-reference.md#common-recipes)).

Verify each excerpt side by side against the PDF in the **Library** tab, or in an interactive terminal with `autocrank source verify-excerpt <source> <slug>`. Excerpt verification is **human-only**: agents leave new excerpts in `draft` or `ocr_unverified` status (unless an exact arXiv `.tex` theorem environment match auto-verifies them), and `source verify-excerpt` rejects non-TTY and agent shells.

---

## 2. Shared and thread conventions (`conventions.toml`)

Keep notation consistent across the whole workspace while letting individual threads specialize:

- **Workspace-root conventions (`conventions.toml`):** symbols inherited by every thread (for example your base field $F$, Galois tower $L \supset K \supset F$, or reductive group $G$). Add them with `autocrank convention add --shared ...` or in the **Conventions** tab.
- **Thread-local conventions (`threads/<thread>/conventions.toml`):** symbols specific to one thread, or explicit overrides of a shared key (marked `overrides shared`).

Attach `--source-notation` to map awkward paper symbols back to your workspace notation, and add `--expanded-tex` when a compact shorthand (such as `\sgap{G}`) hides a longer mathematical expression you want readers to inspect on hover or expand inline (`Shift+E`). Every convention linked to a card hashes its ambient scope (`standing_assumptions` and `[defaults]`) plus `(symbol, definition, expanded_tex)` and transitive `expanded_tex` dependencies into that card's Merkle hash (keeping display-only `tex`/`typst` macros and `source_notation` mappings unhashed) and renders in the Card modal, the **Conventions** tab, and every blind referee packet. Standalone `.tex` and `.typ` drafts in **Lab** can also opt in to a generated sibling macro sidecar (`_autocrank_macros.tex` / `_autocrank_macros.typ`) so your `conventions.toml` macros compile without hand-copying preambles.

![Two-pane Conventions view showing By scope and By paper views on the left and the convention inspector on the right](./images/conventions-ledger.png)

---

## 3. Scratch notes, typed cards, wiki-links, and statement locks

Keep rough hunches, research charters (`notes/charter.md`), exploration trails (`notes/explore-<topic>.md`), triage reports (`notes/triage-<topic>.md`), offline plots (`notes/figures/`), and exploratory probe scripts (`notes/scripts/`) under `threads/<thread>/notes/`. Everything there renders in the **Lab** tab while staying outside card Merkle hashes and hidden from blind proof referees, just like a card's unhashed `## Notes` section.

Run `/autocrank-explore` to investigate open questions without cluttering the Board, and `/autocrank-triage` to filter out false claims (`F`), trivial corollaries or weak results (`D`), and known literature (`C` / `A [Bridge]`). Promote surviving candidates into `threads/<thread>/cards/` via `autocrank new-card`, Board's `+ New card` form, Lab's **+ Card**, or an atomic multi-card `autocrank crystallize stage|preview|apply` plan (reviewed with diffs and transitive stale dependents in Lab):

- **`definition` (`DEF`, `## Definition`):** multi-paragraph setups and constructions. Dependent cards referencing it hash its definition automatically; editing it marks dependent proofs stale without requiring a proof or referee pass on the definition itself.
- **`claim` (`CLAIM`, default, `## Statement` + `## Proof`):** theorems, lemmas, propositions, and corollaries that enter the proof frontier (`autocrank next`), take bound checks, and require blind referee review.
- **`example` (`EX`, `## Example`):** worked examples, toy models, or computational tables with bound runnable scripts. Excluded from the proof queue unless a bound check fails.
- **`dead_end` (`DEAD`, `## Approach` + `## Obstruction`):** refuted strategies linked via `targets` (the claim they tried to prove) and `deps` (the prerequisite they branched from), with optional runnable counterexample witnesses. Excluded from the Frontier and blind referee packets so future sessions do not repeat dead ends.

Keep card titles in plain prose and put dense formulas in the body. Cross-reference cards and excerpts anywhere in prose with nLab-style wiki-links (`[[slug]]`, `[[other-thread/slug]]`, `[[slug|label]]`, `[[source#excerpt]]`). Math spans like `$\mathbb{Z}_p[[T]]$` and code spans are skipped automatically. Wire local or cross-thread `deps`, `sources`, `conventions`, and Lean declarations via `autocrank link` (or the **Links & conventions** chip rows inside the Card modal's editor). When a large card grows a reusable sublemma or setup, factor it out with `autocrank card extract <thread> <card> "<title>" [--kind claim|definition]` to create the helper card, copy its conventions, and wire it into `deps` without rewriting your source prose.

### Lock fixed statements and check statement fidelity

Once a theorem or definition statement is settled, lock it with `autocrank lock-statement <thread> <card>` (or **Lock statement** in the Card modal). `autocrank` records the canonical statement hash inside `.evidence/`. Editing `## Proof` or `## Notes` keeps the lock intact; changing `## Statement` or `kind` flags `LOCK!`, fails `autocrank check`, and jumps the card to priority #1 in `autocrank next` until you revert the change or explicitly run the human-only `autocrank lock-statement <thread> <card> --unlock`.

If a card needs a different role (for instance promoting a `definition` sketch to a `claim` or converting an unproved stub into an `example`), use `autocrank card set-kind <thread> <card> <claim|definition|example>` (or the Card modal **Kind** selector), which rewrites the primary heading safely while guarding statement locks and existing proof text. Whenever you intentionally refactor an unlocked statement or translate an `audited_excerpt` into your workspace conventions, you can run an opt-in blind check (`autocrank referee fidelity <thread> <card> [--against <git-ref> | --against-excerpt]` or the Card modal **Statement fidelity check** drawer) to confirm the edited statement stayed logically equivalent rather than quietly adding hypotheses or dropping edge cases.

---

## 4. Bottom-up frontier, dead ends, and bound checks

Run `autocrank next` (or `autocrank next --thread <slug> --json`, or `autocrank next --for <thread>/<card>` to focus strictly on one target theorem and its prerequisites, steering scheduling order with unhashed `autocrank card set-priority <thread> <card> high|normal|low`) to list unblocked active leaves sorted strictly by priority:

1. Broken cards (failed checks, falsified verdicts, broken statement locks, cycles, missing deps)
2. Unblocked claims with an open blind-referee `GAP`
3. Unblocked `Stale` claims
4. Unblocked `Needs referee` claims
5. Unblocked `Untested` leaves

Ties break by `unblocks_count` descending so the leaf that unblocks the most dependent cards comes first.

Before writing a proof, check existing `DEAD` cards in `autocrank context <thread>` or press `D` on the Board to see pruned dead-end approaches nested beneath the claims they attacked. Log refuted attempts with `autocrank new-card <thread> "<title>" --kind dead_end --dep <prereq> --target <claim> --approach "..." --obstruction "..."` (and optionally bind a `falsification` script that exits non-zero as a `CX WITNESS`), so future sessions never repeat the same obstruction. Legacy `routes.toml` files can be converted in one step via `autocrank migrate-routes`.

![Board with Dead ends (D) toggled on, showing nested DEAD cards tucked under target claims and a dead-end card open in the KaTeX preview drawer](./images/dead-ends-board.png)

Bind runnable scripts in the card frontmatter (`[[checks]]`, see [CLI reference § Common recipes](./cli-reference.md#common-recipes)) and run them with `autocrank run-check <thread> <card>`:

- **`falsification`:** actively tries to break the claim on small, boundary, or non-abelian cases with non-trivial actions. A failing `falsification` check marks a `CLAIM` card `FAIL` (`Falsified`), or marks a `DEAD` card `CX WITNESS` as a confirmed counterexample witness.
- **`sanity`:** auxiliary check or worked-example computation (marks an `EX` card `OK` when passing or `FAIL` when failing; never upgrades a `CLAIM` card's verification state).
- **`formal_proof`:** runs Lean 4 with random-nonce sentinel markers around `#check` and `#print axioms` on `target`, validates identifiers and module paths, scans `.lean` files and Lake configs for kernel-bypass patterns (`skipKernelTC`, `addDeclWithoutChecking`, macro/elab hijacking), and fails if `sorryAx` or any custom axiom outside `{propext, Classical.choice, Quot.sound}` appears. Set `fresh_checker = true` plus `module = "MyModule"` to also replay through `leanchecker --fresh`.

For long proofs or multi-theorem paper drafts, keep a normal `.tex` or `.typ` file and point the card at either the whole file (`proof_file = "notes/my_proof.tex"`) or a specific label (`proof_file = "notes/paper.tex#thm:main"` or `notes/paper.typ#thm:main`). Scoped `#label` references hash only the target theorem/section, its paired or delayed proof, and transitively referenced preceding macros (including local `\input` macro files), so editing a sibling lemma or an unrelated preamble macro does not stale the card. `autocrank compile-pdf` strips `#label` fragments automatically and compiles the document with `-no-shell-escape`.

---

## 5. Blind refereeing, second opinions, and human sign-off

Never grade a proof inside the chat that drafted it. Run deterministic prechecks first (`autocrank referee precheck`), then run a fresh zero-history referee (`autocrank referee run` or **Copy blind referee prompt** into a fresh chat; see [Agents](./agents.md)).

When `autocrank` builds a blind referee prompt (`autocrank prompt referee <thread> <card>`), it automatically:

- Strips unhashed `## Notes` and dead ends so the referee grades only the hashed mathematics, with monotonic line anchors (`[S:N]`, `[P:N]`, `[PF:N]`, `[DEP:N]`, `[CONV:N]`, `[EX:N]`, `[CHK:N]`, `[DIFF:N]`) across every auditable section.
- Inlines every declared bound check script's **source code with line numbers** (including `UNRUN` and `STALE` checks, up to 20 KB per file) plus unified `CHECK_MODIFIED` diffs whenever a check script changed since the previous refereed commit, instructing `CHECK_AUDIT` to catch circular oracles, trivial actions, coboundary-only inputs, or vacuous Lean hypotheses.
- Inlines cross-thread prerequisite statements alongside conventions from those prerequisite threads.
- Requires structured sub-checks (`PROOF_AUDIT`, `CHECK_AUDIT`, `EXCERPT_COVERAGE` = `PASS | FAIL | ABSTAIN | N/A`) inside `autocrank-verdict`, mechanically demotes `VERDICT: PASS` to `GAP` if any sub-check is `FAIL` (or to `ABSTAIN` if a sub-check is `ABSTAIN`), and verifies that `CRITICAL_ERRORS` / `GAPS` cite exact `[SECTION:LINE]` anchors and verbatim quotes (with a bounded 1-shot retry and an `unanchored quote` flag if still ungrounded).
- Supports explicit `ABSTAIN` (with a required `ABSTAIN_REASON:`) when verification is genuinely impossible from the self-contained packet alone, halting `cook` and holding worktree branches for human inspection instead of forcing a noisy guess.
- Records SHA-256 hashes of every bound check script in the receipt. Editing a check script later without changing the proof raises a non-staling warning (`Check script modified since last referee pass`) without invalidating dependent proofs.

### Second opinions, scoped fixes, sign-off, audit reports, and manuscripts

- **Second opinions on the same revision:** Run `autocrank referee run` with a second driver/model (or open **Get second opinion** in the Card modal's **Audit** tab), or configure `--second-opinion-driver` on CLI `cook` and Board **Cook** to run an automatic cross-family check whenever a primary referee returns `PASS` on a card with prior `GAP`/`FAIL` attempts. Independent passes on the same `claim_hash` accumulate conservatively under `FAIL > GAP > ABSTAIN > PASS`, so a later `PASS` never erases an unresolved finding on unchanged text.
- **Cheap gap repair:** Run `autocrank prompt fix <thread> <card>` to print a ready-to-paste fixer prompt containing the card, all non-PASS referee reports, linked conventions, prerequisite statements, excerpts, and numbered check scripts without thread-wide frontier bloat.
- **Human sign-off and GAP waivers:** Once you check the proof yourself, record sign-off with `autocrank verify <thread> <card> --note "..."` (or **Verify (human sign-off)** in the `Audit` tab). To explicitly waive a false-positive or intentional `GAP`, pass `--waive-gap` with a non-empty `--note` (bound to that report's exact `finding_hash`; any new or different `GAP` invalidates the waiver, and `FAIL` is never waivable). Signing off over an `ABSTAIN` verdict requires a non-empty `--note` without `--waive-gap`.
- **Merkle-bound audit report:** Run `autocrank audit [thread] [--json] [--strict]` (or use **Copy Audit Markdown** / **Copy Audit JSON** in `/stats`) to generate a self-contained summary of claim verification tiers, Section 0 open blockers, statement revision history, excerpt dependent counts, and referee scrutiny with a deterministic workspace `math_merkle_root`.
- **Cross-thread manuscript assembly:** Assemble verified cards across threads in the **Manuscript** tab (or `autocrank manuscript new|seed|inspect|meta|set-prose|set-slot|sync|compile`, or via `/autocrank-manuscript`). Start from a **Notes** (`article`, no abstract) or **Paper** (`amsart`, fenced abstract) preset with inline prose, standing `setup = true` prose blocks, reference-only `backing` helpers, hash-tracked card sync, and `references.bib` generation. Local wording edits stay inside `paper.tex` or `paper.typ` fences without changing card Merkle hashes, while verbatim synced cards stay quiet.
- **Per-slot audits, manuscript audits, and Gerby export:** For locally edited slots, run blind Statement Fidelity (`autocrank manuscript fidelity`) and Proof Audit (`autocrank manuscript audit-proof`, or `autocrank prompt manuscript-fidelity|manuscript-proof` plus `record-fidelity|record-proof`), storing content-bound receipts in `.evidence/_manuscripts/_slots/<slug>.json`. Before sharing any `.tex` or `.typ` writeup, run `autocrank manuscript precheck` (blocking on recorded statement drift or proof failures while warning on unchecked overrides or `ABSTAIN`) and `autocrank manuscript verify` to audit the standalone paper with zero card side context (`MUST_FIX` vs `IGNORABLE`). For book-scale projects hosted as a Stacks Project or Kerodon site, export a one-way Gerby chapter tree and append-only 4-character `tags/tags` ledger via `autocrank manuscript export-gerby <slug> --out <dir>` (with optional `--verified-only` and `--include-backing`) or `autocrank export --gerby <dir>`. Inspect local per-run token totals anytime with `autocrank stats`.
