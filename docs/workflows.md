[Home](./index.md) · [Getting started](./getting-started.md) · [Cards & sources](./cards.md) · [Workflows](./workflows.md) · [Agents](./agents.md) · [Workbench](./workbench.md) · [Sharing](./sharing.md) · [CLI reference](./cli-reference.md)

# Workflows

Real math research rarely splits cleanly between "reading a paper" and "proving something new." You unpack an existing paper's lemmas, catch an index typo, write a toy computational example to build intuition, then spin up a second thread that depends on those lemmas to prove your own theorem.

`autocrank` treats all of that as one continuous graph inside a single workspace.

---

## 1. Ingest and visually inspect sources

`autocrank source add` accepts an arXiv ID/URL, a direct `https://...pdf` URL, or a local PDF path:

```bash
autocrank source add 2412.04241
autocrank source add https://virtualmath1.stanford.edu/~rltaylor/kott5.pdf \
  --id kott5 \
  --citation "Jack Sempliner & Richard Taylor, Cocycles for Kottwitz Cohomology (kott5.pdf)"
autocrank source add ./local-scan.pdf --id reiner
```

- For arXiv papers, `autocrank` downloads metadata, the PDF, and the raw `.tex` source.
- For born-digital PDFs, it builds a page-indexed text cache for offline `autocrank source search`.
- For scanned PDFs (no extractable text), it marks provenance `scanned_pdf`, flagging citations (`SRC?`) until you verify an excerpt side by side against the page image.

Because `pdftotext` scrambles stacked subscripts and cocycle indices, render dense pages to PNG and inspect them visually (or let your multimodal agent read the PNGs directly):

```bash
autocrank source render-page kott5 76-85 --dpi 180
```

Save load-bearing verbatim theorems under `library/excerpts/<source>/` using `--stdin` with a single-quoted heredoc (`<<'EOF'`) so your shell never eats `\beta` or `\tau`:

```bash
autocrank source add-excerpt kott5 "Lemma 8.2 — Galois rigidifications" --pages "77-79, 83" --stdin <<'EOF'
State the verbatim definition or lemma here using the paper's notation.
EOF
```

Verify the excerpt against the rendered PDF in the **Library** tab, or mark it verified yourself in an interactive terminal:

```bash
autocrank source verify-excerpt kott5 lemma-8-2-galois-rigidifications
```

`source verify-excerpt` is **human-only**: it requires an interactive TTY with explicit confirmation and rejects non-TTY or agent shells (`CLAUDECODE`, `CODEX_SANDBOX`, `GEMINI_CLI`, `ANTIGRAVITY_AGENT`, etc.). Agents leave newly transcribed excerpts in `draft` or `ocr_unverified` status for the repository owner to confirm.

---

## 2. Set up two-tier conventions (`conventions.toml`)

Keep notation consistent across the whole workspace while allowing individual threads to specialize:

- **Workspace-wide shared conventions (`conventions.toml` at repo root):** symbols inherited by every thread (for example, your Galois tower $L \supset K \supset F$, reductive group $G$, or base field).
  ```bash
  autocrank convention add --shared split_field \
    --symbol '$L$' \
    --def 'Finite Galois splitting extension $L \supset K \supset F$.' \
    --source-notation 'D in kott5 §6–§8 (renamed from B ⊃ C ⊃ D ⊃ E ⊃ F)'
  ```
- **Thread-local conventions (`threads/<thread>/conventions.toml`):** thread-specific symbols or overrides (if a thread defines the same key, it shadows the root symbol with a visible `overrides shared` indicator).
  ```bash
  autocrank convention add kottwitz-rigidification transfer_cocycle \
    --symbol '$\gamma_{K,u,\boldsymbol{\alpha}}$' \
    --def 'Transfer correction 1-cocycle $W_{L/F,\boldsymbol{\alpha}} \to \mathbb{A}_L^\times / L^\times$.' \
    --source-notation '$\gamma_{E,u,\boldsymbol{\alpha}}$ in kott5 §8.1 p. 76'
  ```

Every convention linked to a card hashes its `(symbol, definition, source_notation)` into that card's Merkle hash and renders in the right rail, the **Conventions** ledger, and every agent prompt.

![Two-tier Conventions ledger showing shared workspace conventions and thread conventions with inline Edit controls](./images/conventions-ledger.png)

---

## 3. Keep rough work in scratch, then promote to typed cards

Keep rough hunches, partial sketches, and reading notes in `threads/<thread>/notes/scratch.md` or inside a card's unhashed `## Notes` section. Once something is concrete, create a typed card under `threads/<thread>/cards/`:

- **`definition`** (`## Definition`): multi-paragraph setups, ambient assumptions, and constructions. Downstream cards referencing it hash its definition into their Merkle hash; editing the definition stales downstream proofs automatically without requiring a proof or referee pass on the definition itself.
  ```bash
  autocrank new-card kottwitz-rigidification "Kottwitz cocycle triples and place-wise Galois action" \
    --kind definition --slug kottwitz-rigidification-setup
  ```
- **`claim`** (default, `## Statement` + `## Proof`): theorems, lemmas, propositions, and corollaries that require checks, proof, and blind referee review.
  ```bash
  autocrank new-card kottwitz-rigidification "Lemma 8.2(13) [p. 83] — Norm transfer commutes with Galois twist" \
    --slug transfer-twist-commutation
  ```
- **`example`** (`## Example`): worked concrete examples, toy models, or broad computational tables with bound runnable scripts. Excluded from the proof queue unless a bound check fails.
  ```bash
  autocrank new-card kottwitz-rigidification "Worked example: faithful D4 torus action and non-coboundary 2-cocycle" \
    --kind example --slug nonabelian-d4-faithful-action-example
  ```

Keep card titles in clean prose (put dense formulas inside `## Statement` / `## Definition` / `## Example`). Cross-reference cards and excerpts anywhere in prose with nLab-style wiki-links (`[[transfer-twist-commutation]]`, `[[other-thread/card]]`, `[[slug|custom label]]`, `[[kott5#lemma-8-2]]`) — math spans like `$\mathbb{Z}_p[[T]]$` and code spans are skipped automatically. Wire local or **cross-thread** dependencies (`other-thread/card`), conventions, and excerpts with `autocrank link`:

```bash
autocrank link shim2-formalism rigidified-weil-group-functoriality \
  --dep shimura-datum-conventions \
  --dep kottwitz-rigidification/transfer-twist-commutation \
  --conv base_field --conv gal_total \
  --source shim2
```

### Lock fixed statements against silent drift

When you want a theorem or definition statement frozen while an agent develops or refines its proof (so the agent cannot silently weaken hypotheses to make a proof go through), lock it:

```bash
autocrank lock-statement kottwitz-rigidification transfer-twist-commutation
```

The canonical statement hash is stored inside CLI-owned `.evidence/` (blocked from direct agent edits by hooks). Editing `## Proof` or `## Notes` keeps the lock intact; editing `## Statement` immediately flags `LOCK BROKEN`, fails `autocrank check`, and raises the card to priority #1 in `autocrank next` until you revert the change or explicitly run `autocrank lock-statement <thread> <card> --unlock`.

---

## 4. Work the bottom-up frontier, log dead ends, and falsify first

At any point, ask `autocrank` what is actually unblocked at the bottom of your DAG:

```bash
autocrank next
autocrank next --thread kottwitz-rigidification --json
```

`autocrank next` sorts unblocked active work strictly by priority:

1. Broken cards (failed checks, falsified verdicts, broken statement locks, cycles, missing deps)
2. Unblocked claims with an open blind-referee `GAP`
3. Unblocked `Stale` claims
4. Unblocked `Needs referee` claims
5. Unblocked `Untested` leaves

Ties break by `unblocks_count` descending — the leaf that unblocks the most downstream cards across the whole workspace comes first.

Before writing a proof, map candidate strategies and log dead ends or paper typos in `routes.toml` so future sessions do not re-walk refuted paths:

```bash
autocrank route add kottwitz-rigidification \
  "Strict commutation on raw representatives" \
  --status dead_end \
  --obstacle "False on raw representatives; the two sides differ by conjugation by A(sigma, u)." \
  --claim transfer-twist-commutation
```

![Routes and dead-end board tracking active strategies and refuted approaches](./images/routes-board.png)

Then bind falsification scripts and/or Lean 4 formal proofs in the card's frontmatter (`+++ ... +++`):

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

Run them and write receipts into `.evidence/`:

```bash
autocrank run-check kottwitz-rigidification transfer-twist-commutation
autocrank check
```

Check kinds have distinct meanings:

- `falsification` — actively tries to break a claim on small, boundary, or non-abelian cases with non-trivial actions and non-degenerate inputs. A failing `falsification` check marks the card `Falsified`.
- `sanity` — auxiliary check or worked-example computation (never upgrades a `claim` card's epistemic state; marks an `example` card `Example (checked)` when passing or `Example (check failed)` when failing).
- `formal_proof` — runs Lean 4, appends `#check` and `#print axioms` on `target`, and fails if `sorryAx` or any custom axiom outside `{propext, Classical.choice, Quot.sound}` appears. Set `fresh_checker = true` plus `module = "MyModule"` to also replay through `leanchecker --fresh`.

For long proofs or publishable drafts, keep a normal LaTeX/Typst file and point the card at it with `proof_file = "notes/my_proof.tex"`. `autocrank` hashes the `.tex` file, compiles it with `-no-shell-escape` (`autocrank compile-pdf`), and renders the PDF inline.

---

## 5. Run a blind referee audit (including check-script source & second opinions)

Never grade a proof inside the same chat that drafted it. Run deterministic pre-checks first (`autocrank referee precheck`), then run a fresh zero-history referee (see [Agents](./agents.md)).

When `autocrank` builds a blind referee prompt (`autocrank prompt referee <thread> <card>`), it automatically:

- Strips unhashed `## Notes` and route history so the referee grades only the hashed mathematics.
- Inlines every declared bound check script's **source code with line numbers** (including `UNRUN` and `STALE` checks, up to 20 KB per file) so the referee catches subtle bugs like trivial group actions, coboundary-only inputs, or vacuous Lean hypotheses.
- Inlines cross-thread upstream statements alongside any conventions from those upstream threads.
- Requires structured sub-check fields (`PROOF_AUDIT`, `CHECK_AUDIT`, `EXCERPT_COVERAGE` = `PASS | FAIL | N/A`) inside `autocrank-verdict` and mechanically demotes `VERDICT: PASS` to `GAP` whenever any sub-check is `FAIL` (or `CRITICAL_ERRORS` / `GAPS` is non-empty).
- Records SHA-256 hashes of every bound check script inside the referee verdict receipt — if you later edit a check script without touching the proof, `autocrank` flags a non-staling warning (`Check script modified since last referee pass`) without invalidating downstream proofs.

### Second-opinion multi-verdict passes and scoped fixes

- **Get a second opinion on the same revision:** run `autocrank referee run <thread> <card> --driver <other-driver> [--model <m>] [--effort high|max]` (or open **Get second opinion** in the Workbench `Audit` tab). Independent passes on the same `claim_hash` are preserved in `.evidence/` and aggregated conservatively (`FAIL > GAP > PASS`), so a second opinion catches missed defects and never erases an unresolved `GAP` or `FAIL` on an unchanged revision. Editing the card produces a new Merkle hash and starts a fresh pass list.
- **Close gaps cheaply:** generate a pre-packed scoped fixer prompt with `autocrank prompt fix <thread> <card>` (bundles the card, all non-PASS referee reports, linked conventions, upstream statements, excerpts, and numbered check scripts into turn 1 while skipping thread-wide frontier bloat).

---

## 6. Sign off, waive non-blocking gaps, and audit the standalone manuscript

Once you have checked the proof yourself, record human sign-off with `autocrank verify <thread> <card> --note "..."` (or use **Verify (human sign-off)** in the Workbench `Audit` tab).

If a referee raises a `GAP` you judge to be a false positive or an intentional assumption, you can waive that exact finding explicitly:

```bash
autocrank verify <thread> <card> --waive-gap --note "Boundary case p=2 excluded by ambient assumption"
```

Waivers bind to the exact `finding_hash` of that `GAP` report: any newer or different `GAP` automatically invalidates the waiver, and `FAIL` verdicts can never be waived.

Before sharing or submitting a full `.tex` or `.typ` writeup, run standalone manuscript seam verification:

```bash
autocrank manuscript precheck <thread> notes/paper.tex
autocrank manuscript verify <thread> notes/paper.tex --driver <driver> [--model <m>] [--effort high]
```

Manuscript verification audits the standalone document with zero card side context and splits findings into `MUST_FIX` vs `IGNORABLE`. Inspect local per-run token usage across referee, fix, cook, and manuscript passes anytime with `autocrank stats [--thread <slug>] [--json]`.
