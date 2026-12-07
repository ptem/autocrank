[Home](./index.md) · [Getting started](./getting-started.md) · [Workflows](./workflows.md) · [Agents](./agents.md) · [Workbench](./workbench.md) · [Sharing](./sharing.md) · [CLI reference](./cli-reference.md)

# Workflows

People use `autocrank` in two main ways: breaking down a dense existing paper so every step and index is verified, or developing new proofs from scratch. Both use the same files and state machine.

---

## Mode 1: Paper decompilation

Use this when you are unpacking a 50–100 page paper with heavy notation, checking every lemma, or building Lean 4 formalizations of the hard algebraic steps.

### Step 1 — Register the paper

`autocrank source add` accepts an arXiv ID/URL, a direct `https://...pdf` URL, or a local PDF path:

```bash
autocrank source add 2412.04241
autocrank source add https://virtualmath1.stanford.edu/~rltaylor/kott5.pdf \
  --id kott5 \
  --citation "Jack Sempliner & Richard Taylor, Cocycles for Kottwitz Cohomology (kott5.pdf)"
autocrank source add ./local-scan.pdf --id reiner
```

- For arXiv papers, `autocrank` downloads metadata, the PDF, and the raw `.tex` source.
- For born-digital PDFs, it extracts a page-indexed text cache for `autocrank source search`.
- For scanned PDFs (no extractable text), it marks provenance `scanned_pdf`, which taints citations until you verify an excerpt against the page image.

### Step 2 — Visually inspect dense pages

`pdftotext` routinely scrambles stacked subscripts, tildes, and cocycle indices. Render the exact pages you care about to PNG and read them visually (or let your multimodal agent read the PNGs directly):

```bash
autocrank source render-page kott5 76-85 --dpi 180
```

Rendered PNGs are written under git-ignored `library/cache/pages/<source>/`.

### Step 3 — Build your notation Rosetta stone

If the source paper uses awkward letters (for instance `B ⊃ C ⊃ D ⊃ E ⊃ F`), pick cleaner notation for your thread and record the paper's original symbol with `--source-notation`:

```bash
autocrank convention add kottwitz-rigidification split_field \
  --symbol '$L$' \
  --def 'Finite Galois splitting extension $L \supset K \supset F$.' \
  --source-notation 'D in kott5 §6–§8 (renamed from B ⊃ C ⊃ D ⊃ E ⊃ F)'
```

Every convention you link to a claim becomes part of that claim's Merkle hash and appears in the right rail, the **Conventions** ledger, and every agent prompt.

![Conventions ledger showing canonical symbols, KaTeX definitions, source_notation mappings, and reverse claim links](./images/conventions-ledger.png)

### Step 4 — Record verbatim excerpts

Save load-bearing theorems or definitions from the paper under `library/excerpts/<source>/`. Always pass `--stdin` with a single-quoted heredoc (`<<'EOF'`) so your shell never interprets `\beta` or `\tau` as control characters:

```bash
autocrank source add-excerpt kott5 "Lemma 8.2 — Galois rigidifications" --pages "77-79, 83" --stdin <<'EOF'
State the verbatim definition or lemma here using the paper's notation.
EOF
```

Check the excerpt side by side against the PDF in the **Library** tab, then mark it verified:

```bash
autocrank source verify-excerpt kott5 lemma-8-2-galois-rigidifications
```

### Step 5 — Split into atomic, prose-titled cards

Create one card per logical step. Keep the title in plain prose so the sidebar stays readable, and put exact formulas inside `## Statement` and `## Proof`:

```bash
autocrank new-claim kottwitz-rigidification "Lemma 8.2(13) [p. 83] — Norm transfer commutes with Galois twist" \
  --slug transfer-twist-commutation
```

Wire dependencies, conventions, and verified excerpts with `autocrank link` instead of hand-editing TOML arrays:

```bash
autocrank link kottwitz-rigidification transfer-twist-commutation \
  --dep transfer-correction-cocycle \
  --dep galois-twist-cocycle-law \
  --conv base_field --conv gal_total --conv gal_rel --conv norm_transfer \
  --source kott5#lemma-8-2
```

### Step 6 — Bind falsification scripts and Lean 4 checks

Declare checks in the claim's TOML frontmatter (`+++ ... +++`):

```toml
[[checks]]
id = "lean-lemma-8-2-13"
kind = "formal_proof"
path = "checks/Lemma8_2_13.lean"
theorem = "Kott5.Lemma8213Context.lemma_8_2_13_full"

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

- `falsification` — actively tries to break the claim on small, boundary, or non-abelian cases. A failing `falsification` check marks the claim `Falsified`.
- `sanity` — auxiliary check that verifies examples without proving the claim.
- `formal_proof` — runs Lean 4, appends `#check` and `#print axioms` on your target theorem, and fails if `sorryAx` or any custom axiom outside `{propext, Classical.choice, Quot.sound}` appears. Set `fresh_checker = true` plus `module = "MyModule"` to also replay through `leanchecker --fresh`.

### Step 7 — Log paper typos and dead ends

If your Python check or Lean proof catches a typo in the source paper, record the exact page/line discrepancy in the claim's `## Notes` (unhashed) and log any false-start interpretations in `routes.toml`:

```bash
autocrank route add kottwitz-rigidification \
  "Strict commutation on raw representatives" \
  --status dead_end \
  --obstacle "False on raw representatives; the two sides differ by conjugation by A(sigma, u)." \
  --claim transfer-twist-commutation
```

![Routes and dead-end board tracking active strategies and refuted approaches](./images/routes-board.png)

---

## Mode 2: Original research

Use this when you do not know yet whether a statement is true.

1. **Stay in scratch first.** Keep rough ideas, heuristics, and failed sketches in `threads/<thread>/notes/scratch.md`. Promote a statement to `claims/` via `autocrank new-claim` only when it is concrete enough to test.
2. **Map routes before proving.** Log 2–4 candidate strategies in `routes.toml` (`autocrank route add`). Every `scout`, `falsify`, and `develop` prompt automatically receives the route board so later sessions do not re-walk refuted paths.
3. **Falsify before proving.** Write a `kind = "falsification"` script under `checks/` first to hit small cases, edge values, and degenerate parameters.
4. **Develop the proof.** Write short proofs directly under `## Proof`. For long proofs or publishable drafts, keep a normal LaTeX/Typst file and point the card at it with `proof_file = "notes/my_proof.tex"`. `autocrank` hashes the `.tex` file, compiles it with `-no-shell-escape` (`autocrank compile-pdf`), and renders the PDF inline.
5. **Run a blind referee pass.** Never grade a proof inside the same chat that drafted it. Run deterministic pre-checks first (`autocrank referee precheck`), then run a fresh-context referee (see [Agents](./agents.md)).
6. **Sign off once you have checked it yourself.** Record your own sign-off with `autocrank verify <thread> <claim> --note "..."` (or use the right rail in the workbench).
7. **Audit the standalone writeup.** Before sending out a `.tex` or `.typ` manuscript, run:

```bash
autocrank manuscript precheck <thread> notes/paper.tex
autocrank manuscript verify <thread> notes/paper.tex --driver <driver>
```

Manuscript verification audits the standalone document with zero claim-card side context and splits issues into `MUST_FIX` vs `IGNORABLE`.
