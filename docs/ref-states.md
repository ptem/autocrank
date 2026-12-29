# States, gates, and migrations reference

Complete state dictionaries, action ownership rules, and workspace upgrade commands. For the plain-language overview, see [Cards and sources](./cards.md).

## Thread card types (`kind`)

Create Thread cards with `autocrank new-card <thread> "<title>" --kind <claim|definition|example|dead_end>`. Convert a card's kind safely with `autocrank card set-kind <thread> <card> <kind>`, which refuses locked cards, requires `--force` before converting a `claim` with proof text, and restricts `claim` downgrades to humans.

| Kind | Code | Required sections | Checks | Blind referee | Statement lock | Role in graph |
| --- | --- | --- | --- | --- | --- | --- |
| `claim` (default) | `CLAIM` | `## Statement`, `## Proof` (or `proof_file`) | Optional (`falsification`, `formal_proof`, `sanity`) | Required (unless `formal_proof` passes in `formal`/`hybrid` mode) | Supported (`lock-statement`) | Enters Frontier (`autocrank next`) until proved and refereed. |
| `definition` | `DEF` | `## Definition` | Optional (`sanity` or `formal_proof`) | Not required | Supported (`lock-statement`) | Hashes into dependent `deps`. Stays out of Frontier unless structurally broken or failing a check. |
| `example` | `EX` | `## Example` | Recommended (`sanity` or `falsification`) | Not required | Supported (`lock-statement`) | Runs toy models or concrete calculations. Clean (`OK`) after bound checks pass, or `UNCK` before checks run. |
| `dead_end` | `DEAD` | `## Approach`, `## Obstruction` (optional `## Revisit When`) | Optional counterexample `falsification` witness (`COUNTEREXAMPLE` on non-zero exit) | Excluded (hidden from blind referee packets) | Not used | Records refuted strategies via `targets` (attacked claims) and `deps` (prerequisite branched from). Toggles on Board via **Dead ends (`D`)**. |

## Thread card states

Every Thread card state is derived automatically from its Merkle hash and CLI receipts in `.evidence/`.

| Card code | Header code | Tone | Border | Meaning | How it clears |
| --- | --- | --- | --- | --- | --- |
| `● ✓` | `VER` | Green | Top rule | Clean human-verified card with no active flags. | None |
| `●` | `PASS` | Green | Top rule | Clean blind-referee pass on current hash (no active flags). | None |
| `●` | `FORMAL` | Green | Top rule | Passing `formal_proof` (Lean 4) with clean axioms and no active flags. | None |
| `●` | `OK` | Green | Top rule | Clean `DEF` card, or clean `EX` card with passing checks. | None |
| `● SRC?` | `SRC?` | Amber | Top rule | Locally passing `CLAIM`, `DEF`, or `EX` waiting on a cited source: either human excerpt sign-off (`1 sgn` / `1 inh`, agents stay unblocked) or weak source provenance (`1 cav`, such as `abstract_only` or `unrefereed_preprint`). | Human verifies the cited `SRC` excerpt in Library (no referee re-run needed), or upgrades weak source provenance. |
| `● DEPS` | `DEPS` | Amber | Top rule | Locally passing card waiting on a prerequisite `dep` that is not clean yet. | Resolve the cited prerequisite card. |
| `● LEAN?` | `LEAN?` | Amber | Top rule | Human-verified or prose-refereed card in a `formal`-mode thread missing a passing Lean `formal_proof` check. | Bind and pass a Lean 4 `formal_proof` check. |
| `● STALE` | `STALE` | Amber | Top rule | Body, prerequisite, convention, or bound check changed after the last pass. | Re-run checks and blind referee (`referee run`). |
| `● UNREF` | `UNREF` | Amber | Top rule | Bound checks passed on the current hash, but no blind referee has reviewed it yet. | Run a blind referee (`referee run`). |
| `○ DRAFT` | `DRAFT` | Muted | Top rule | Untested `CLAIM` with no current check or referee pass. | Write proof, run checks, and run blind referee. |
| `○ UNCK` | `UNCK` | Muted | Top rule | `EX` card whose bound checks have not run on the current hash. | Run checks (`run-check`). |
| `● GAP` | `GAP` | Red | 4-sided red | Blind referee returned `GAP` (missing step or justification), an unwaived gap remains on a signed-off card, or precheck blocked the proof. | Fix the proof and re-run referee, or waive via `verify --waive-gap`. |
| `● ABST` | `ABST` | Amber | Top rule | Blind referee returned `ABSTAIN` (with `ABSTAIN_REASON:`) because verification is impossible from the self-contained packet alone. Halts `cook` and holds branches for review. | Add the missing definition or computation and re-run referee, or sign off with an explicit non-empty `--note` (cannot use `--waive-gap`). |
| `● LINK` | `LINK` | Red | 4-sided red | Direct broken reference on this card (missing `dep`, missing `#excerpt`, missing source, or undefined convention). | Fix the broken slug or add the missing target. |
| `● FAIL` | `FAIL` | Red | 4-sided red | Blind referee returned `FAIL` or a bound check exited non-zero. Never waivable. | Fix the error, re-run checks, and obtain a clean referee pass. |
| `● LOCK!` | `LOCK!` | Red | 4-sided red | Statement, `kind`, semantic interface, or pinned Lean theorem signature changed while statement-locked. | Revert the edit or run human-only `lock-statement --unlock` / relock. |
| `● SUSP` | `SUSP` | Red | 4-sided red | Card (or a prerequisite) cites a `SUSP` suspect Library card or spool item. | Human clears the suspect flag or card removes the citation. |
| `● CYCLE` | `CYCLE` | Red | 4-sided red | Dependency cycle in `deps`. | Break the cycle in frontmatter `deps`. |
| `◌ REF` / `COOK` | Live | Blue | Animated top sweep | Active background referee or `cook` job running on this card. | Updates automatically when the run finishes. |

Multiple referee passes on the same Merkle hash accumulate conservatively under `FAIL > GAP > ABSTAIN > PASS`, so a later `PASS` on unchanged text never erases an earlier `GAP`, `ABSTAIN`, or `FAIL`. Receipts retain append-only referee and statement histories merged commutatively by `autocrank sync`.

### Lifecycle states

Set `lifecycle` in frontmatter or inside the Card modal's **Audit** tab:

- `active` (default): shown on the Board, checked by `autocrank check`, eligible for `autocrank next`.
- `parked`: paused route or lemma kept for later reference.
- `superseded`: replaced by another card (optionally record `superseded_by = "<slug>"`).
- `abandoned`: dead end retained for history.

Non-active cards hide behind **Show archived** in the Board's **Cards** drawer and do not enter `autocrank next`.

## Library card (`SRC`) states

| Card code | Header code | Tone | Border | Meaning | Effect on dependent Thread cards and automation |
| --- | --- | --- | --- | --- | --- |
| `●` | `VER` | Green | Left rule | Verified by exact arXiv `.tex` match or human check against the PDF, bound by a receipt in `.evidence/_excerpts/`. | Clean. Zero dependent flag on citing cards. |
| `● DRAFT` | `DRAFT` | Amber | Left rule | Newly added excerpt not yet verified against the PDF. | Marks citing cards `SRC?` (`sgn`, non-blocking). Agents stay unblocked. |
| `● OCR` | `OCR` | Amber | Left rule | Transcribed from rendered PDF page images (`OCR unverified`), awaiting human check. | Marks citing cards `SRC?` (`sgn`, non-blocking). Agents stay unblocked. |
| `● MOD` | `MOD` | Amber | Left rule | Marked `verified` earlier, but the verbatim body changed after its `.evidence/_excerpts/` receipt was written. | Treated as unverified (`SRC?` / `sgn`) until re-verified by a human. |
| `● SUSP` | `SUSP` | Red | 4-sided red | Flagged suspect (`suspect = true`) because the published result or transcription may contain an error. | Hard blocker. Always shown on the Board and pauses dependent Frontier and Cook until cleared by a human. |

Confirmed errors in a published excerpt are recorded via `autocrank source erratum <source> <slug> --note "..." [--superseded-by <thread>/<card>]`. Recording an erratum preserves the verbatim PDF transcription and its receipt while flagging direct active citers until they are rewired to a replacement card.

## Action ownership

| Action | CLI / UI control | Agents & automation | Humans | Enforcement |
| --- | --- | --- | --- | --- |
| Create or edit Thread cards (`CLAIM`, `DEF`, `EX`, `DEAD`) | `new-card`, `card extract`, `card from-excerpt`, `card adopt`, Card modal | Allowed | Allowed | Statements locked via `lock-statement` fail check (`LOCK!`) if edited. |
| Run checks (`python`, `sage`, `gp`, `lean`) | `run-check`, Card modal **Run** | Allowed | Allowed | CLI writes `.evidence/` receipt bound to claim hash + script hash. |
| Run blind referee audit | `referee run`, Board / Card modal **Run referee**, `cook` | Allowed (fresh process only) | Allowed | Built-in CLI referees run locked down; never self-referee in the authoring chat. |
| Record manual `PASS` referee verdict | `referee record --verdict PASS` (or piped `--stdin` with `VERDICT: PASS`), Card modal **Record manual referee verdict** | Blocked (non-`PASS` findings allowed) | Human-only | Interactive human TTY outside agent shells (or browser action); use `autocrank referee run` for automated `PASS`. |
| Run opt-in statement fidelity check | `referee fidelity`, Card modal **Statement fidelity check** | Allowed interactively (blocked in unattended Cook workers) | Allowed | Runs blind (proofs and notes stripped) and logs a fidelity check without changing verification state. |
| Convert card kind (`definition`/`example` to `claim`) | `card set-kind <t> <c> claim`, Card modal **Kind** | Allowed interactively (blocked in unattended Cook workers) | Allowed | Refuses locked cards; preserves heading suffixes and `## Notes`. |
| Convert card kind (`claim` to `definition`/`example`) | `card set-kind <t> <c> definition\|example [--force]` | Blocked | Human-only | Interactive TTY / browser gate, agent-env check, hook allowlist, and `--force` proof guard. |
| Run automated build loops | `next`, `cook`, Board **Cook** | Allowed | Allowed | Respects structural blockers, `SUSP` pauses, and worktree tamper guards. |
| Add Library sources, transcripts, and `draft`/`OCR unverified` `SRC` cards | `source add`, `source attach-transcript`, `source add-excerpt` | Allowed | Allowed | Auto-verifies only on exact arXiv `.tex` theorem environment match. |
| Flag a Library `SRC` card or spool item as suspect, or record erratum | `source suspect`, `source erratum`, `suspect @<mount>/<id>` | Allowed | Allowed | `suspect` pauses dependent Frontier/Cook; `erratum` flags direct active citers. |
| Verify a Library `SRC` card against PDF | `source verify-excerpt`, Library **Verify**, Sign-off **Mark verified** | Blocked | Human-only | Interactive TTY / browser gate, agent-env check, hooks, and `.evidence/_excerpts/` hash receipt. |
| Clear a `SUSP` suspect flag or erratum | `source suspect --clear`, `source erratum --clear`, `suspect --clear` | Blocked | Human-only | Interactive TTY / browser gate, agent-env check, and hooks. |
| Dismiss import scan flags or force-replace a PDF | `source edit --clear-flags`, `source attach --force` | Blocked | Human-only | Interactive TTY / browser gate, agent-env check, and hooks. |
| Human card sign-off / waive a `GAP` | `verify [--waive-gap]`, Card modal **Verify (human sign-off)** | Blocked | Human-only | Interactive TTY / browser gate, agent-env check, and hooks. `FAIL` is never waivable. |
| Unlock or relock a broken statement lock | `lock-statement --unlock`, `lock-statement` on broken lock | Blocked | Human-only | Interactive TTY / browser gate, agent-env check, and hooks (covers statement, interface, and pinned Lean signatures). |
| Reopen a settled thread | `thread reopen`, Project Map **Reopen** | Blocked | Human-only | Interactive TTY / browser gate, agent-env check, and hooks. |
| Change spool trust, upgrade a spool, force-remove a cited spool, or prune store | `spool trust`, `spool update`, `spool remove --force`, `spool store prune --apply` | Blocked | Human-only | Interactive TTY / browser gate and agent-env check; store prune defaults to dry-run. |
| Direct edits to `.evidence/` | Manual file edit | Blocked | Do not edit | Hooks and `cook` reject writes; only `autocrank` CLI/web handlers write receipts. |

## Upgrading older workspaces

Run `autocrank migrate-hashes` once at the repository root to backfill tamper-evident `.evidence/_excerpts/` receipts and re-stamp legacy receipts cleanly. If a workspace still has legacy `threads/<slug>/routes.toml` files, run `autocrank migrate-routes` to convert dead-end and parked entries into `DEAD` cards and archive active notes into `notes/scratch.md`.
