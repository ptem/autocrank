# Cards and sources

A workspace separates your own mathematical work from external literature into two kinds of Markdown files, with optional mounted reference packs stored outside git.

Thread cards under `threads/<thread>/cards/*.md` hold the definitions (`DEF`), worked examples (`EX`), claims (`CLAIM`), and refuted dead ends (`DEAD`) that you write, test, or unpack from a paper. Library cards under `library/excerpts/<source>/*.md` hold verbatim statements from external papers you cite as given; they track whether the quoted text matches the PDF rather than whether the paper's proof holds. When you need a large read-only corpus such as the Stacks Project, or settled threads packed from another project, you can mount it via `spools.toml` instead of committing thousands of files.

![Card anatomy diagram showing hashed frontmatter and Statement/Proof, unhashed Notes, and CLI-owned .evidence receipts](./images/diagram-card-anatomy.svg)

## Anatomy of a Thread card

```markdown
+++
title = "Discrete Cheeger inequality"
kind = "claim"
deps = ["normalized-laplacian"]
sources = ["bourgain-gamburd-2008#prop-2-cheeger"]
conventions = ["cheeger_const"]
+++

## Statement
For every finite connected $d$-regular graph $G$, $\frac{h(G)^2}{2} \le \lambda_1(G) \le 2 h(G)$.

## Proof
...

## Notes
Unhashed intuition, reminders, and open ? questions stay here.
```

Card titles work best in plain prose, leaving formulas for the body. Each card has one of four kinds (`--kind`):

| Kind | Badge | Role |
| --- | --- | --- |
| `claim` (default) | `CLAIM` | Theorems, lemmas, and propositions you prove or audit. Enters `autocrank next` and requires checks and blind refereeing. |
| `definition` | `DEF` | Multi-paragraph setups (`## Definition`) hashed into dependent cards without needing a proof. |
| `example` | `EX` | Worked examples or calculations (`## Example`) backed by runnable scripts. |
| `dead_end` | `DEAD` | Refuted approaches (`## Approach` and `## Obstruction`), optionally backed by a counterexample check (`COUNTEREXAMPLE`), hidden from blind referees and toggled on the Board with `D`. |

To prevent agents or later edits from weakening a settled claim, lock it with `autocrank lock-statement <thread> <card>`. Locking pins the statement hash, semantic interface hash, and any fresh passing Lean 4 theorem signatures in `.evidence/`. Editing a locked statement or weakening a pinned Lean theorem marks the card `LOCK!` and requires a human terminal or browser action to unlock or relock.

## Four states you will see every day

Status is derived from each card's Merkle hash and CLI receipts in `.evidence/`, so you never edit badges by hand.

- `DRAFT` (gray): untested claim with no current check or referee pass.
- `STALE` (amber): the statement, proof, notation, or a prerequisite changed after the last pass. Re-run checks and a fresh blind referee.
- `GAP` or `FAIL` (red): a referee spotted a missing step (`GAP`), rejected the proof (`FAIL`), or a bound check exited non-zero.
- `PASS`, `FORMAL`, or `VER` (green): clean referee pass (`PASS`), passing Lean 4 proof (`FORMAL`), or human sign-off (`VER`) on the current revision.

Waiting indicators such as `DEPS` (prerequisite not clean yet) and `SRC?` (cited PDF quote awaiting human verification) warn without blocking your drafting. All 18 Thread states, 5 Library states, lifecycle values (`active`, `parked`, `superseded`, `abandoned`), and upgrade migrations are listed in [States and gates](./ref-states.md).

![Board overview showing Library SRC cards in the left source column, Thread cards in the main graph, pinned dependency edges, and the KaTeX preview drawer](./images/cards-board-overview.png)

## Library cards (`SRC`)

Register arXiv papers, DOIs, `.bib` files, books, talks, URLs, or local PDFs once with `autocrank source add`, attach optional git-tracked transcripts with `autocrank source attach-transcript`, and capture cited statements with `autocrank source add-excerpt`.

```markdown
+++
title = "Theorem 1.1 (Free module basis)"
pages = "4-5"
page_start = 4
status = "ocr_unverified"
context = ["standing-assumptions"]
conventions = ["smith_toda"]
+++

Let $p \ge 5$ be prime and $V(1)$ the Smith-Toda complex...

## Notes
Check degree shift at $p = 5$ against page 5 before signing off.
```

External theorems taken as given belong once in `library/excerpts/` and are cited via `sources = ["paper#slug"]`. If you want to audit or formalize a paper's proof instead of taking it on faith, unpack its lemmas into Thread cards (or promote a single excerpt with `autocrank card from-excerpt <thread> <source>#<slug>`).

If a published result looks doubtful, flag it with `autocrank source suspect <source> <slug>`, which pauses dependent Frontier and Cook runs until a human clears the flag. Confirmed errors in a paper can be recorded via `autocrank source erratum <source> <slug> --note "..." --superseded-by <thread>/<card>`.

![Library Excerpts view showing source outline, notation table, rendered excerpt statements, and the synced PDF viewer on the right](./images/cards-library-src.png)

## Two queues: Agent Frontier vs. Human Sign-off

Automated proof work and human sign-off run on separate queues so agents do not stall on routine PDF checks and cannot weaken approval gates.

![Diagram of two independent queues: Agent Frontier unblocked by passive SRC? excerpts but stopping on FAIL, GAP, LOCK!, or SUSP, beside the human-only Sign-off queue](./images/diagram-two-queues.svg)

Agents may draft cards, run checks, run blind referees, and flag suspect excerpts. Only a human (via an interactive terminal or browser click) can verify a transcribed PDF quote, clear a suspect flag, dismiss import scan flags, unlock or relock a broken statement lock, downgrade a `claim`, reopen a settled thread, trust or upgrade a spool, or record human sign-off. Verifying an unchanged `SRC` excerpt clears `SRC?` across every dependent card immediately without re-running blind referees.

![Human sign-off modal on the Board listing suspect sources and draft or OCR excerpts with PDF verifier and Mark verified actions](./images/cards-signoff-modal.png)

See the [action ownership table](./ref-states.md#action-ownership) for every command and UI gate.

## Large reference packs (spools)

When citing a large corpus such as the Stacks Project, or reusing settled threads across projects, you can mount a read-only `.spool` pack outside git instead of committing thousands of Markdown files:

```bash
autocrank spool add ./stacks.spool
```

Typing `@` in any editor searches mounted packs and inserts `[[@stacks/01VB]]`, wiring the link into `sources` for corpus packs or `deps` for card packs. Typing `$@` inside math mode adopts a spool macro into `conventions.toml`. Newly mounted `cards` spools start at `adopted` trust (adding a non-blocking caveat until promoted with `autocrank spool trust <mount>`); `corpus` spools such as the Stacks Project are external literature cited in `sources` and do not use `spool trust`. Any spool item can be forked into an editable Thread card via `autocrank card adopt <thread> @<mount>/<id>`.

![Library Spools view showing mounted pack search, rendered KaTeX with an offline commutative diagram, standing setup, and symbol adoption controls](./images/library-spools.png)

To pack settled threads or convert an external corpus via JSONL, see the [Spool format reference](./ref-spools.md).
