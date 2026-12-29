# Workflows

Math projects rarely stay in one mode: reading papers, testing hunches, formalizing lemmas, and drafting prose all feed into one another. `autocrank` keeps those pieces in one dependency graph and one git repository.

## The daily loop

Most sessions follow a simple bottom-up rhythm, whether you work by hand, with a web chat, or with a coding agent.

Start by orienting on the graph. Run `autocrank next` (or press `F` on the Board) to list unblocked leaves at the base of the dependency tree. On a shared repository, pull incoming changes first via `autocrank sync` (or the **Sync** tab) and glance at open `?` questions in `## Notes` or `notes/scratch.md`.

Next, work the math. Add cited papers as Library `SRC` excerpts, pin shared symbols in `conventions.toml`, and explore open ideas in Lab (`threads/<thread>/notes/`). Once an idea holds up, promote it into `DEF`, `EX`, and `CLAIM` cards, lock settled statements with `autocrank lock-statement`, record refuted attempts as `DEAD` cards, and run bound scripts or Lean 4 checks via `autocrank run-check`.

Before trusting a proof, audit it and sign off. Run offline prechecks (`autocrank referee precheck`), then invoke a blind referee in a fresh process with no prior chat history (`autocrank referee run` or **Copy blind referee prompt**). Verify transcribed `SRC` excerpts against their PDF pages in Library, and record your own sign-off with `autocrank verify` once you have read the proof.

When wrapping up, distill heuristics, errata, and open `?` questions into `## Notes` or `notes/scratch.md`. Run `autocrank check` before pushing (passing `--strict-math` to fail on KaTeX warnings), run `autocrank manuscript verify` before circulating a paper, and push via `autocrank sync`.

## Five ways to work

You can adopt as much or as little automation as fits the problem.

1. Work entirely by hand (zero AI): edit cards in the browser or your own editor, run Python, Sage, PARI/GP, or Lean scripts, lock statements, verify PDF quotes in Library, and sync with collaborators through `/sync`.
2. Draft by hand and automate checking: write definitions, statements, and proof sketches yourself, lock each statement, and hand only falsification scripts, index checks, or Lean 4 formalization to an agent.
3. Pair with a plain web chatbot: click **Copy card context** in the Card modal's **Audit** tab to paste a self-contained packet into ChatGPT, Claude.ai, or Gemini web. For review, open a fresh chat, click **Copy blind referee prompt** (which strips `## Notes` and dead ends), and paste the returned verdict block into **Record manual referee verdict**.
4. Run a coding agent beside the browser: open the math repository in Claude Code, OpenAI Codex, Antigravity, or Gemini CLI while keeping `autocrank serve` open next to it; edits and receipts refresh live (see [Agents](./agents.md)).
5. Drive headless runs and optional batch cooking: run the loop from the terminal (`next`, `context`, `run-check`, `referee run`, `verify`, `sync`). When several unblocked frontier cards are ready at once, `autocrank cook` and Board **Cook** offer an optional unattended batch runner in isolated git worktrees, with `autocrank cook diff` and `autocrank cook merge` to inspect and land finished branches.

## Reading papers: adopt as given vs. audit proofs

Register arXiv IDs, DOIs, `.bib` files, books, talks, URLs, or local PDFs with `autocrank source add`. For arXiv papers, `autocrank` fetches metadata, the PDF, and raw `.tex` source. For scanned or handwritten PDFs, pass `--scanned` so excerpts stay marked `OCR unverified` until checked against rendered page images (`autocrank source render-page <source> <pages> --dpi 180`). For talks or slides, attach a git-tracked Markdown transcript via `autocrank source attach-transcript`.

Decide how you are using a paper before creating cards. External theorems you take as given belong once in `library/excerpts/<source>/` via `autocrank source add-excerpt --stdin <<'EOF'` and are cited as `source#slug` from any thread; avoid duplicating accepted literature into `CLAIM` cards. When you want to check or formalize a paper's proofs, keep the original statements as `SRC` anchors in Library and unpack the paper's definitions, calculations, and lemmas into Thread cards (or escalate one excerpt via `autocrank card from-excerpt <thread> <source>#<slug> --rewire`).

Transcribed PDF excerpts can be checked side by side in Library or with human-only `autocrank source verify-excerpt`. Exact arXiv `.tex` theorem matches verify automatically.

## Shared and thread conventions

Shared symbols and standing setup inherited by every thread belong in workspace-root `conventions.toml` (`autocrank convention add --shared ...`), while thread-specific symbols or overrides go in `threads/<thread>/conventions.toml`.

Use `--source-notation` to record how a paper's notation maps onto yours, and `--expanded-tex` when a shorthand hides a longer expression readers can inspect on hover or expand with `Shift+E`. Linked conventions and ambient standing setup hash into dependent cards so notation changes mark downstream proofs stale automatically. Standalone `.tex` and `.typ` drafts in Lab can also import a generated `_autocrank_macros.tex` or `_autocrank_macros.typ` sidecar so shared macros compile without copying preambles by hand.

![Two-pane Conventions view showing By scope and By source views on the left and the convention inspector on the right](./images/conventions-ledger.png)

## Lab exploration, dead ends, and statement locks

Rough hunches, research charters (`notes/charter.md`), exploration trails (`notes/explore-<topic>.md`), triage reports, offline plots (`notes/figures/`), and probe scripts (`notes/scripts/`) stay under `threads/<thread>/notes/`, where nothing affects card hashes or blind referee packets.

You can use `/autocrank-explore` to probe open directions and `/autocrank-triage` to filter out false claims, trivial corollaries, and known literature before promoting surviving candidates with `autocrank new-card` or an atomic `autocrank crystallize stage|preview|apply` plan. Within prose, `[[slug]]`, `[[other-thread/slug]]`, and `[[source#excerpt]]` form wiki-links while math spans like `$\mathbb{Z}_p[[T]]$` are left untouched. Reusable sublemmas can be factored out of a long card with `autocrank card extract`.

When an approach fails, log the obstruction as a `DEAD` card (`autocrank new-card <thread> "<title>" --kind dead_end --dep <prereq> --target <claim>`) so later sessions do not re-try the same path.

![Board with Dead ends toggled on, showing nested DEAD cards tucked under target claims and a dead-end card open in the preview drawer](./images/dead-ends-board.png)

Once a statement is settled, lock it with `autocrank lock-statement <thread> <card>`, which pins the statement hash, semantic interface hash, and any fresh passing Lean 4 theorem signatures. After editing an unlocked statement or translating an excerpt into local notation, `autocrank referee fidelity <thread> <card>` checks whether the mathematical meaning stayed equivalent.

## Bound checks

Runnable scripts bind in card frontmatter via `[[checks]]` tables and run with `autocrank run-check <thread> <card>`. New cards start with `checks = []`; remove that empty-array line when you add your first `[[checks]]` entry, because TOML rejects defining `checks` twice:

```toml
[[checks]]
id = "small-primes"
kind = "falsification"
path = "checks/test_small_primes.py"
description = "Check bound for primes up to 31"
```

Three check scopes keep test roles clear:

- `falsification` scripts try to break a claim on small, boundary, or non-abelian cases. A non-zero exit marks a `CLAIM` `FAIL`, or confirms a `DEAD` card as a `COUNTEREXAMPLE`.
- `sanity` scripts run auxiliary calculations or worked examples, verifying `EX` cards without claiming to prove a `CLAIM`.
- `formal_proof` checks run Lean 4, verify `#check` and `#print axioms` stay within `{propext, Classical.choice, Quot.sound}`, reject `sorryAx` and kernel-bypass patterns, and optionally replay through `leanchecker --fresh`.

For long proofs kept in an existing paper, point a card at a `.tex` or `.typ` file (`proof_file = "notes/paper.tex#thm:main"`). Scoped `#label` references hash only the target theorem, its paired proof, and transitively referenced macros so editing sibling lemmas does not stale the card.

## Blind refereeing, second opinions, and manuscripts

Never grade a proof inside the chat that drafted it. `autocrank referee run` (or `autocrank prompt referee`) strips `## Notes` and dead ends, inlines every bound check script's source code for oracle auditing, includes cross-thread prerequisites and conventions, and requires any `GAP` or `FAIL` finding to quote the proof text it objects to.

You can run a second model family via `autocrank referee run --driver ...` or **Get second opinion** in the Card modal. Multiple passes on the same revision combine strictly under `FAIL > GAP > ABSTAIN > PASS`, so a later `PASS` never erases an earlier finding on unchanged text. When a referee flags gaps, `autocrank prompt fix <thread> <card>` builds a compact repair prompt with the failing reports, prerequisites, and check scripts.

Once you have reviewed a proof yourself, record sign-off with `autocrank verify <thread> <card> --note "..."`. Passing `--waive-gap` with an explicit note waives a false-positive `GAP` bound to that exact report (`FAIL` is never waivable). For a deterministic verification summary with a workspace Merkle root, run `autocrank audit [thread] [--json] [--strict]`.

Cards from any thread can also be assembled into a compilable LaTeX or Typst draft in the **Manuscript** tab (or `autocrank manuscript new|seed|sync|compile`). Local wording edits stay inside hash-fenced blocks without altering card Merkle hashes and can be checked with per-slot Statement Fidelity and Proof Audits (`manuscript fidelity`, `manuscript audit-proof`). Before sharing a draft, run `autocrank manuscript precheck` and `autocrank manuscript verify`. Book-scale projects can also export a Gerby / Stacks Project tree via `autocrank export --gerby <dir>`, and `autocrank stats` tracks local token usage anytime.
