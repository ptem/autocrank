[Home](./index.md) · [Getting started](./getting-started.md) · [Cards & sources](./cards.md) · [Spools](./spools.md) · [Workflows](./workflows.md) · [Agents](./agents.md) · [Web app](./workbench.md) · [Sharing](./sharing.md) · [CLI reference](./cli-reference.md)

# Cards and sources

`autocrank` uses two card systems inside Git (**Thread cards** and **Library cards**) plus read-only **Spools** mounted outside Git:

- Use **Thread cards** (`CLAIM`, `DEF`, `EX`, `DEAD`) for any math you prove, decompile, test, refute, or audit, including published proofs that you unpack and verify step by step.
- Use **Library cards (`SRC`)** for verbatim external statements extracted from individual papers or PDFs that you cite as given, or as source anchors during a paper decompilation. An `SRC` card tracks transcription fidelity against the primary PDF or `.tex`, not proof correctness.
- Use **Spools** (`@<mount>/<id>`, registered in `spools.toml`) for large read-only reference corpora (such as the Stacks Project) or packed settled threads stored outside Git in `~/.local/share/autocrank/spools/`. `corpus` spools cite in card `sources` and `cards` spools cite in card `deps`; newly mounted spools start at `adopted` trust (adding a non-blocking `1 cav` caveat until promoted to `trusted` by a human). See [Spools](./spools.md).

---

## Thread cards vs Library cards

| Property | Thread cards (`CLAIM`, `DEF`, `EX`, `DEAD`) | Library cards (`SRC`) |
| --- | --- | --- |
| **Purpose** | Hold definitions, examples, claims you prove or audit, and refuted dead-end approaches (`DEAD`). | Hold one canonical verbatim excerpt of an external statement cited as given (or used to anchor a decompilation). |
| **File path** | `threads/<thread>/cards/<slug>.md` | `library/excerpts/<source>/<slug>.md` |
| **Visual rule** | `2px` top horizontal rule on a raised surface (`DEAD` uses muted dead-end styling). | `2.5px` left vertical rule on a recessed surface. |
| **Board position** | Main dependency graph (`DEAD` cards hide by default behind **Dead ends (`D`)** inline overlays). | Left source column, toggled by **Sources (`S`)**. |
| **Edges on Board** | Solid arrows within a thread; dashed arrows across threads. | Dashed arrows from the source column into citing thread cards. |
| **Hashed content** | `## Statement` / `## Definition` / `## Example`, `## Proof`, `proof_file` (whole file or scoped `path#label` with transitive macros), linked `deps`, linked `sources`, ambient `standing_assumptions` and `[defaults]`, and linked `conventions` (including `expanded_tex`). | Verbatim body, linked `context` excerpts, and linked workspace-root `conventions`. |
| **Unhashed content** | `## Notes` (excluded from hashes and hidden from blind referees). | `## Notes` (excluded from hashes and hidden from blind referees). |
| **Verification** | Bound checks (`run-check`), blind referee (`referee run`), and optional human sign-off (`verify`). | Transcription check only: exact arXiv `.tex` environment match (`OpenedTex`) or human check against the PDF (`source verify-excerpt`). |
| **Reuse scope** | Cited via `deps = ["slug"]` or `deps = ["other-thread/slug"]`. | Cited from any thread via `sources = ["source#slug"]`. |

![Board overview showing Library SRC cards in the left source column, raised top-ruled DEF, EX, and CLAIM Thread cards in the main graph, pinned dependency-chain edges, and the full-width KaTeX preview drawer](./images/cards-board-overview.png)

In the Board view above:
- The **left source column** shows Library `SRC` cards with a left vertical bar. Multi-excerpt sources collapse into one `SRC · PDF` or `SRC · TEX` stack showing `verified/total VER`.
- The **main graph** shows Thread cards (`DEF`, `EX`, `CLAIM`) with a top horizontal bar.
- Clicking a card pins its dependency chain (prerequisites and dependents), dims unrelated cards, and loads the rendered card into the full-width KaTeX preview drawer at the bottom.

![Expanded scrollable source container in the left Board column showing five visible SRC cards, live-bending dashed citation arrows, and a standalone red suspect SRC card](./images/cards-board-sources.png)

When you expand a source stack that holds more than five excerpts, the Board opens a fixed-height scrollable container (five cards visible at once). As you scroll the container, the dashed citation arrows update in real time and clamp cards scrolled out of view to the top or bottom edge of the frame.

---

## Thread cards (Board and Card modal)

Thread cards live in `threads/<thread>/cards/<slug>.md`. Each file has TOML frontmatter (`+++ ... +++`) followed by Markdown and LaTeX sections.

### Card anatomy

Every Thread card uses the same three-slot layout on the Board and in Board's **Cards** drawer:

1. **Top slot (identity and status):** kind tag (`CLAIM`, `DEF`, `EX`), optional Frontier rank (`#1`, `#2`, ...) or statement lock icon, and a monospace status code on the right. Clean cards stay visually quiet (a green dot only, or `✓` after human sign-off).
2. **Middle slot (title):** up to two lines of plain prose. Put formulas in `## Statement`, not the title.
3. **Bottom slot (counts):** passing check counts (`1/1 chk`), referee passes (`1 pass`), dependent uses (`2 uses`), or active issue counts (`1 sgn`, `1 cav`, `1 inh`, `2 blk`).

![Card modal showing a GAP claim with rendered KaTeX statement and proof on the left, draggable divider, and Audit controls including Blockers, Checks, Prerequisites, and Human Sign-off on the right](./images/cards-workbench-anatomy.png)

### Card types (`kind`)

Create Thread cards with `autocrank new-card <thread> "<title>" --kind <claim|definition|example|dead_end>` or the `+ New card` form inside Board's **Cards** drawer.

| Kind | Code | Required sections | Checks | Blind referee | Statement lock | Role in graph |
| --- | --- | --- | --- | --- | --- | --- |
| `claim` (default) | `CLAIM` | `## Statement`, `## Proof` (or `proof_file`) | Optional (`falsification`, `formal_proof`, `sanity`) | Required (unless `formal_proof` passes in `formal`/`hybrid` mode) | Supported (`lock-statement`) | Enters Frontier (`autocrank next`) until proved and refereed. |
| `definition` | `DEF` | `## Definition` | Optional (`sanity` or `formal_proof`) | Not required | Supported (`lock-statement`) | Hashes cleanly into dependent `deps`. Does not enter Frontier unless it has a structural blocker or failed check. |
| `example` | `EX` | `## Example` | Recommended (`sanity` or `falsification`) | Not required | Supported (`lock-statement`) | Runs toy models or concrete calculations. Clean (`OK`) after its bound checks pass, or `UNCK` before checks run. |
| `dead_end` | `DEAD` | `## Approach`, `## Obstruction` (optional `## Revisit When`) | Optional counterexample `falsification` witness (`CX WITNESS` when exit is non-zero) | Excluded (hidden from blind referee packets) | Not used | Records refuted strategies attached via `targets` (attacked claims) and `deps` (prerequisite branched from). Excluded from Frontier; toggles on Board via **Dead ends (`D`)**. |

**Notes on statement locks and kind conversions:** `autocrank lock-statement <thread> <card>` records the SHA-256 hash of `kind` plus `## Statement` (or `## Definition` / `## Example`) inside `.evidence/`. If anyone edits the locked text or changes `kind` without unlocking first, the card turns `LOCK!` (red) and blocks verification. Use `autocrank card set-kind <thread> <card> <claim|definition|example|dead_end>` (or the Card modal **Kind** control) to convert a card safely: it rewrites the first non-fenced primary heading while preserving suffixes and `## Notes`, refuses locked cards, requires `--force` before converting a `claim` with existing proof text or `proof_file`, and restricts `claim` downgrades to humans. To turn an ingested Library `SRC` excerpt into an audited `CLAIM` card without circular `sources` citations or `suspect` deadlocks, run `autocrank card from-excerpt <thread> <source>#<excerpt>` (which records `audited_excerpt` separately from `sources`).

### Thread card states

`autocrank` derives every Thread card state from its Merkle hash and CLI receipts in `.evidence/`. You never edit status badges by hand.

| Card code | Header code | Tone | Border | Meaning | How it clears |
| --- | --- | --- | --- | --- | --- |
| `● ✓` | `VER` | Green | Top rule | Clean human-verified card with no active flags. | None |
| `●` | `PASS` | Green | Top rule | Clean blind-referee pass on current hash (no active flags). | None |
| `●` | `FORMAL` | Green | Top rule | Passing `formal_proof` (Lean 4) with clean axioms and no active flags. | None |
| `●` | `OK` | Green | Top rule | Clean `DEF` card, or clean `EX` card with passing checks. | None |
| `● SRC?` | `SRC?` | Amber | Top rule | Locally passing `CLAIM`, `DEF`, or `EX` waiting on a cited source: either human excerpt sign-off (`1 sgn` / `1 inh`, **agents stay unblocked**) or weak source provenance (`1 cav`, e.g. `abstract_only` or `unrefereed_preprint`). | Human verifies the cited `SRC` excerpt in Library (no referee re-run needed), or upgrades weak source provenance. |
| `● DEPS` | `DEPS` | Amber | Top rule | Locally passing card waiting on a prerequisite `dep` that is not clean yet. | Resolve the cited prerequisite card. |
| `● LEAN?` | `LEAN?` | Amber | Top rule | Human-verified or prose-refereed card in a `formal`-mode thread missing a passing Lean `formal_proof` check. | Bind and pass a Lean 4 `formal_proof` check. |
| `● STALE` | `STALE` | Amber | Top rule | Body, prerequisite, convention, or bound check changed after the last pass. | Re-run checks and blind referee (`referee run`). |
| `● UNREF` | `UNREF` | Amber | Top rule | Bound checks passed on the current hash, but no blind referee has reviewed it yet. | Run a blind referee (`referee run`). |
| `○ DRAFT` | `DRAFT` | Muted | Top rule | Untested `CLAIM` with no current check or referee pass. | Write proof, run checks, and run blind referee. |
| `○ UNCK` | `UNCK` | Muted | Top rule | `EX` card whose bound checks have not run on the current hash. | Run checks (`run-check`). |
| `● GAP` | `GAP` | Red | **4-sided red** | Blind referee returned `GAP` (missing step or justification), an unwaived gap remains on a signed-off card, or precheck blocked the proof. | Fix the proof and re-run referee, or explicitly waive via `verify --waive-gap`. |
| `● ABST` | `ABST` | Amber | Top rule | Blind referee returned `ABSTAIN` (with concrete `ABSTAIN_REASON:`) because verification is impossible from the self-contained packet alone. Halts `cook` and holds worktree branches for human review. | Add the missing definition or computation and re-run referee, or sign off with an explicit non-empty override `--note` (cannot use `--waive-gap`). |
| `● LINK` | `LINK` | Red | **4-sided red** | Direct broken reference on this card (missing `dep`, missing `#excerpt`, missing source, or undefined convention). | Fix the broken slug or add the missing target. |
| `● FAIL` | `FAIL` | Red | **4-sided red** | Blind referee returned `FAIL` or a bound check exited non-zero. **Never waivable.** | Fix the error, re-run checks, and obtain a clean referee pass. |
| `● LOCK!` | `LOCK!` | Red | **4-sided red** | Statement or `kind` changed while statement-locked. | Revert the edit or run `lock-statement --unlock`. |
| `● SUSP` | `SUSP` | Red | **4-sided red** | Card (or a prerequisite) cites a `SUSP` suspect Library card. | Human clears the suspect flag or card removes the citation. |
| `● CYCLE` | `CYCLE` | Red | **4-sided red** | Dependency cycle in `deps`. | Break the cycle in frontmatter `deps`. |
| `◌ REF` / `COOK` | Live | Blue | Animated top sweep | Active background referee or `cook` job running on this card. | Updates automatically when the run finishes. |

**Multi-pass aggregation and history:** When a card receives multiple referee passes on the same Merkle hash (for example via **Get second opinion**), `autocrank` keeps every pass and uses the strictest verdict under `FAIL > GAP > ABSTAIN > PASS`. A later `PASS` on the same unchanged text never erases an earlier `GAP`, `ABSTAIN`, or `FAIL`. Receipts in `.evidence/` also retain append-only `referee_history` and `statement_history` logs (merged commutatively on `autocrank sync`) for the `autocrank audit` report.

### Lifecycle states

Lifecycle is separate from verification state. Set `lifecycle` in frontmatter or inside the Card modal's **Audit** tab:

- `active` (default): shown on the Board, tracked by `autocrank check`, and eligible for `autocrank next`.
- `parked`: paused route or lemma kept for later reference.
- `superseded`: replaced by another card (optionally record `superseded_by = "<slug>"`).
- `abandoned`: dead end retained for history.

Non-active cards hide by default behind **Show archived** in Board's **Cards** drawer and do not enter `autocrank next` or the active Board graph.

### Board controls for Thread cards

- **Click card:** selects the card and pins its dependency chain (prerequisites and dependents). Direct 1-hop arrows highlight at full weight; transitive dependency-chain arrows render at medium weight; unrelated cards dim. Click empty canvas or press `Escape` to unpin.
- **`Open card →`, corner `↗` icon, double-click, or `Enter`:** opens the card in the **Card** modal over the Board so you can read, edit, diff, run checks/referees, and sign off in place.
- **Preview drawer:** opens by default at the bottom of the Board so clicking any card shows its full-width KaTeX `Statement`/`Proof` beside blockers and links. Press `Space` or click the centered chevron in the footer bar to collapse or reopen it (change the default in **Settings**).
- **`Frontier (F)`, `Sources (S)`, and `Dead ends (D)`:** toggle Frontier highlights, the left Library source column, or the inline `DEAD` card overlay in place without moving the camera. Press `0` to fit the full Board or `/` to jump to a card.

---

## Library cards (`SRC`)

Library cards store verbatim theorems, lemmas, and standing assumptions under `library/excerpts/<source>/<slug>.md`. Register papers, DOIs, `.bib` entries, grouped references (`stacks:<TAG>`, `kerodon:<TAG>`, `mathlib:<Decl>`), books/notes/talks, direct PDF URLs, or local PDFs once with `autocrank source add`, attach optional git-tracked Markdown transcripts under `library/transcripts/<source>.md` with `autocrank source attach-transcript`, and extract specific statements with `autocrank source add-excerpt`.

### When to use a Library card vs a Thread card

- **Citing an external result as given:** store it once as a Library `SRC` card and cite `source#slug` from any thread. Do not copy it into a thread as an unproved `CLAIM` or `DEF`.
- **Decompiling and auditing a paper:** create `DEF`, `EX`, and `CLAIM` Thread cards for every definition, calculation, and lemma you want to unpack, check with scripts or Lean 4, and pass through blind referees. `SRC` cards cannot run checks or undergo proof audits.
- **Anchoring a decompilation:** keep the paper's key statements or standing assumptions as Library `SRC` cards and cite them from your decompiled Thread cards so blind referees see the original verbatim text beside your proof.

### Anatomy of a Library card

An `SRC` file contains TOML frontmatter and verbatim statement text:

```markdown
+++
title = "Theorem 1.1 (Free module basis)"
pages = "4-5"
page_start = 4
status = "ocr_unverified"
context = ["standing-assumptions"]
conventions = ["smith_toda"]
+++

Let $p \ge 5$ be prime and $V(1)$ the Smith-Toda complex. Then $V(1)_* K(ku)$ is
a free $P(v_2)$-module on explicitly listed generators.

## Notes

Unhashed reminder: double-check degree shift at $p = 5$ against page 5 before signing off.
```

- **Verbatim body (hashed):** hashed directly into every dependent Thread card that cites `source#slug`, and inlined verbatim into blind referee prompts.
- **`## Notes` (unhashed):** excluded from hashes and hidden from blind referees. Use it for reading reminders or errata checks.
- **`context = ["..."]`:** links prerequisite excerpts (such as a paper's Section 1 standing assumptions). `autocrank` hashes linked `context` excerpts into citing Thread cards and inlines them into blind referee prompts.
- **`conventions = ["..."]`:** links workspace-root shared notation entries from `conventions.toml` (including `source_notation` mappings from paper symbols to workspace symbols).
- **`pages` and `page_start`:** record the page reference and open the side-by-side Library PDF viewer directly to that page.

![Library Excerpts view showing the unified source and excerpt outline rail on the left, paper notation table, rendered KaTeX excerpt statements with dependency and citation backlinks, and the synced light-paper PDF viewer on the right](./images/cards-library-src.png)

### Library card states

| Card code | Header code | Tone | Border | Meaning | Effect on dependent Thread cards and automation |
| --- | --- | --- | --- | --- | --- |
| `●` | `VER` | Green | Left rule | Verified by exact arXiv `.tex` match (`OpenedTex`) or human check against the PDF (`HumanVerified`), bound by a receipt in `.evidence/_excerpts/`. | Clean. Zero dependent flag on citing cards. |
| `● DRAFT` | `DRAFT` | Amber | Left rule | Newly added excerpt not yet verified against the PDF. | Marks citing cards `SRC?` (`sgn`, non-blocking). **Agents stay unblocked.** |
| `● OCR` | `OCR` | Amber | Left rule | Transcribed from rendered PDF page images (`ocr_unverified`), awaiting human check. | Marks citing cards `SRC?` (`sgn`, non-blocking). **Agents stay unblocked.** |
| `● MOD` | `MOD` | Amber | Left rule | Marked `verified` earlier, but the verbatim body changed after its `.evidence/_excerpts/` receipt was written. | Treated as unverified (`SRC?` / `sgn`) until re-verified by a human. |
| `● SUSP` | `SUSP` | Red | **4-sided red** | Flagged suspect (`suspect = true`) because the published result or transcription may contain a mathematical error. | **Hard blocker.** Always shown on the Board (even with `Sources` off) and **pauses dependent Frontier and Cook** until a human clears the flag. |

**Confirmed errata:** Once a published error in an excerpt is confirmed, record it via `autocrank source erratum <source> <slug> --note "..." [--superseded-by <thread>/<card>]` (or the **Erratum** dialog in Library). Recording an erratum preserves the verbatim PDF transcription and its verification receipt while flagging direct active citers until they are rewired to the replacement card (for example with `autocrank card from-excerpt <thread> <source>#<slug> --rewire`).

---

## Automation vs manual actions

`autocrank` splits work into two independent queues so agents do not stall on routine PDF sign-off paperwork and cannot weaken human trust gates.

### Two queues: Agent Frontier vs Human Sign-off

1. **Agent Frontier (`autocrank next`, `cook`, Board Cook):**
   - Pulls active `CLAIM` Thread cards with structural work (`DRAFT`, `STALE`, `UNREF`, `GAP`, `FAIL`, `LOCK!`, failed checks) whose prerequisite dependencies have no structural blockers and no `SUSP` suspect Library cards.
   - **Ignores passive human source sign-off (`SRC?` / `sgn`).** If a lemma passed its checks and blind referee while citing an `OCR` or `DRAFT` Library card, agents treat it as ready prerequisite context and keep proving dependent claims.
   - **Stops at `SUSP` suspect sources.** If an agent or human flags a cited Library card as suspect, every dependent Thread card pauses and stays out of `next` and Cook until a human clears the flag or the dependency changes.

2. **Human Sign-off Queue** (Board **Sign-off (`V`)**, Cards drawer `Sign-off` filter, and Library `Todo` / `Susp` filters):
   - Lists root Library cards that need human review, ordered with `SUSP` suspect sources first and then by dependent card count.
   - Verifying an unchanged `DRAFT` or `OCR` Library card clears `SRC?` (`sgn`) across every dependent Thread card immediately **without re-running blind referees**, because `autocrank` hashes excerpt text independently of its verification status.

![Human sign-off queue modal on the Board listing a suspect source with Clear suspect and draft or OCR excerpts with Open PDF verifier and Mark verified controls](./images/cards-signoff-modal.png)

### Action ownership matrix

| Action | CLI / UI control | Agents & automation | Humans | Enforcement |
| --- | --- | --- | --- | --- |
| Create or edit Thread cards (`CLAIM`, `DEF`, `EX`, `DEAD`) | `new-card`, `card extract`, `card from-excerpt`, `card adopt`, file edit, Card modal / Board Cards drawer | Allowed | Allowed | Statements locked via `lock-statement` fail check (`LOCK!`) if edited. |
| Run checks (`python`, `sage`, `gp`, `lean`) | `run-check`, Card modal **Run** | Allowed | Allowed | CLI writes `.evidence/` receipt bound to claim hash + script hash. |
| Run blind referee audit | `referee run`, Board / Card modal **Run referee**, `cook` | Allowed (must run in fresh zero-history process) | Allowed | Built-in CLI referees run locked down; never self-referee in the authoring chat. |
| Run opt-in statement fidelity check | `referee fidelity`, Card modal **Statement fidelity check**, Cook **Check statement fidelity** | Allowed interactively (blocked in `AUTOCRANK_COOK_WORKER`) | Allowed | Runs blind (proofs and notes stripped) and logs a fidelity check in `.evidence/` without changing verification state. |
| Convert card kind (`definition`/`example` to `claim`) | `card set-kind <t> <c> claim`, Card modal **Kind** | Allowed interactively (blocked in `AUTOCRANK_COOK_WORKER`) | Allowed | Refuses locked cards; preserves heading suffixes and `## Notes`. |
| **Convert card kind (`claim` to `definition`/`example`)** | `card set-kind <t> <c> definition\|example [--force]`, Card modal **Kind** | **Blocked** | **Human-only** | Interactive TTY / browser gate, agent-env check, fail-closed `claude-pre-bash` allowlist, and `--force` proof-preservation guard. |
| Run automated build loops | `next`, `cook`, Board **Cook** | Allowed | Allowed | Respects structural blockers, `SUSP` pauses, and worktree tamper guards. |
| Add Library sources, transcripts, and `draft`/`ocr_unverified` `SRC` cards | `source add`, `source attach-transcript`, `source add-excerpt` | Allowed | Allowed | Auto-verifies only on exact `OpenedTex` theorem environment match. |
| Flag a Library `SRC` card as suspect or record confirmed erratum | `source suspect`, `source erratum`, Library **Flag as suspect** / **Erratum** | Allowed (recommended when an error is spotted) | Allowed | `suspect = true` pauses dependent Frontier/Cook; `erratum` flags direct active citers while preserving verbatim verification. |
| **Verify a Library `SRC` card against PDF** | `source verify-excerpt`, Library **Verify excerpt against PDF**, Sign-off **Mark verified** | **Blocked** | **Human-only** | Interactive TTY / browser gate, agent-env check, hooks, `cook` guard, and `.evidence/_excerpts/` hash receipt. |
| **Clear a `SUSP` suspect flag** | `source suspect --clear`, Library / Sign-off **Clear suspect** | **Blocked** | **Human-only** | Interactive TTY / browser gate, agent-env check, hooks, and `cook` guard. |
| **Dismiss import scan flags on a source** | `source edit --clear-flags`, Library **Edit metadata** | **Blocked** | **Human-only** | Interactive TTY / browser gate, agent-env check, and `claude-pre-bash` hook. |
| **Human card sign-off / waive a `GAP`** | `verify [--waive-gap]`, Card modal **Verify (human sign-off)** | **Blocked** | **Human-only** | Interactive TTY / browser gate, agent-env check, and hooks. `FAIL` is never waivable. |
| **Unlock a locked statement** | `lock-statement --unlock`, Card modal **Unlock statement** | **Blocked** | **Human-only** | Interactive TTY / browser gate, agent-env check, and `claude-pre-bash` hook. |
| **Reopen a settled thread** | `thread reopen`, Project Map **Reopen** | **Blocked** | **Human-only** | Interactive TTY / browser gate, agent-env check, and hooks. |
| **Change spool trust, upgrade a spool, force-remove a cited spool, or prune the local spool store** | `spool trust`, `spool update`, `spool remove --force`, `spool store prune --apply`, Library **Spools** trust/remove controls | **Blocked** | **Human-only** | Interactive TTY / browser gate and agent-env check; upgrading updates `spools.toml` and marks changed pinned hashes stale, and store prune defaults to dry-run. |
| Direct edits to `.evidence/` | Manual file edit | **Blocked** | **Do not edit** | Hooks and `cook` reject writes; only `autocrank` CLI/web handlers write receipts. |

### Upgrading older workspaces

If you upgrade an existing workspace to this version, run `autocrank migrate-hashes` once at the repo root to backfill tamper-evident `.evidence/_excerpts/` receipts and re-stamp legacy receipts cleanly. If your repo still has legacy `threads/<slug>/routes.toml` files, run `autocrank migrate-routes` to convert dead-end and parked entries into `DEAD` cards and archive active/succeeded notes into `notes/scratch.md`.
