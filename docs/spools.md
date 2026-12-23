# Spools: Building and Converting Reference Packs

Spools are read-only reference packs stored outside Git (in `~/.local/share/autocrank/spools/`) and mounted into a workspace through `spools.toml`. Workspaces cite items as `@<mount>/<id>`, pin cited item hashes in `.evidence/_spools/`, and query tens of thousands of results in milliseconds without bloating the repository.

## Two ways to build a spool

1. **Pack your own settled autocrank threads:**
   ```bash
   autocrank spool pack schemes morphisms -o algebra.spool --name algebra --version 1.0.0
   ```
   `spool pack` exports all exported cards from the selected threads, bundles transitive definition stubs, copies ambient standing assumptions, defaults, and symbols, and writes a deterministic `.spool` file.

2. **Convert an external corpus or textbook via JSONL:**
   ```bash
   python3 scripts/convert-stacks-spool.py /path/to/stacks-project \
     | autocrank spool import - -o stacks.spool
   autocrank spool lint stacks.spool --strict
   autocrank spool inspect stacks.spool --sample 10
   ```
   `autocrank spool import`, `spool lint`, and `spool inspect` all work outside any workspace.

## What `autocrank` owns vs. what stays external

External math corpora (Stacks Project, nLab, Kerodon, Mathlib, lecture notes, textbooks) each have their own LaTeX or Markdown dialect, numbering schemes, and macro quirks. Splitting conversion cleanly at the JSONL boundary keeps both sides simple:

* **`autocrank` owns:** the `.spool` SQLite schema, diacritic-aware search and citation-authority ranking, deterministic logical `content_hash`, item hash generation when omitted, security scanning for control characters and prompt injections, static corpus hygiene linting (`spool lint`), offline SVG commutative diagram rendering (`xymatrix` and `tikzcd`), and mount-independent `[[@self/<id>|label]]` link resolution. Converter authors never write SQL or re-implement hashing.
* **External converters own:** parsing the upstream source format, choosing stable item IDs and clean titles, extracting chapter or section context, cleaning dialect-specific macros in prose while preserving math mode, and emitting JSONL records.

## JSONL interchange format

Each non-empty line in the input stream is one JSON object tagged by `"record"`.

### `manifest` (one record; CLI flags override fields)

```json
{
  "record": "manifest",
  "name": "stacks",
  "kind": "corpus",
  "version": "2026-12-16-c3044306",
  "built_at": "2026-12-16T12:00:00Z",
  "cite_key": "stacks-project",
  "citation": "The Stacks Project Authors, The Stacks Project",
  "url_template": "https://stacks.math.columbia.edu/tag/{id}",
  "locator_template": "Tag {id}"
}
```

* `kind` is `"corpus"` (external reference corpus, cited in card `sources`) or `"cards"` (proven card pack, allowed in card `deps`).

### `scope` (optional; an empty `"root"` scope is created automatically if omitted)

```json
{
  "record": "scope",
  "scope_id": "root",
  "standing_assumptions": "All rings are commutative with $1$.",
  "defaults": { "ring": "commutative_unital", "natural_numbers": "from_1" },
  "symbols": [
    { "stem": "Spec", "tex": "\\mathop{\\mathrm{Spec}}", "typst": "Spec", "definition": "Prime spectrum of a ring" },
    { "stem": "etale", "tex": "\\mathrm{\\acute{e}tale}", "typst": "etale", "definition": "Étale topology or site subscript" }
  ]
}
```

Declare the corpus's math-mode preamble macros in `symbols` rather than expanding them globally. `autocrank` loads a spool's scope symbols automatically when rendering its items and commutative diagrams in the Library and hover popovers, and lets users adopt individual macros into their own `conventions.toml` with one click or `$@` math autocomplete (handling collisions via inline alias recovery).

### `item` (one record per theorem, definition, lemma, remark, or page)

Minimal required fields are `id`, `kind`, `title`, and `statement`. Optional fields default cleanly (`scope_id` to `"root"`, `slug` to `id`, `exported` to `true`, `state` to `"corpus"` for corpus packs, and `interface_hash`/`full_hash` computed deterministically from canonical fields).

```json
{
  "record": "item",
  "id": "0GNA",
  "slug": "descent-lemma-compare-etale-zariski-flat",
  "kind": "lemma",
  "title": "Compare etale zariski flat",
  "statement": "In [[@self/070S|Lemma 070S]] the morphism of ringed sites $\\text{id}_{small,\\etale,Zar} : S_\\etale \\to S_{Zar}$ is flat.",
  "proof": "Recall that étale morphisms are open, see [[@self/03WT|Lemma 03WT]].[^1]\n\n[^1]: Pick an affine open covering...",
  "notes": "Reference: EGA IV.",
  "scope_id": "root",
  "locator": "Tag 0GNA · Descent › Quasi-coherent sheaves and topologies, II",
  "aliases": ["descent-lemma-compare-etale-zariski-flat", "lemma-compare-etale-zariski-flat"],
  "state": "corpus"
}
```

Formatting conventions supported natively by `autocrank`:

* **Mount-independent links:** write `[[@self/<id>|label]]` in item prose or proofs. `autocrank` resolves `@self` to whatever mount alias the user chose (`@stacks`, `@sp`, etc.), opens links in-pane in the Library reader, supports `Shift+click` inline peeking, and rewrites `@self` to `@<mount>` automatically when an item is forked into a thread.
* **Commutative diagrams:** emit ```` ```xymatrix ```` or ```` ```tikzcd ```` fenced code blocks outside math mode. `autocrank` renders them offline to SVG + KaTeX using the spool's scope macros, with a `TeX` source toggle button on every diagram.
* **Footnotes:** use standard CommonMark footnotes (`[^1]` with `[^1]: ...` at the bottom of the statement or proof).
* **Chapter facets:** format `locator` as `<short-id> · <Chapter> › <Section>` (for example `Tag 01VB · Morphisms of Schemes › Smooth morphisms`). `autocrank` extracts `<Chapter>` automatically for the Library chapter filter and uses `<short-id>` as the concise label in `@` editor autocomplete.

### `dep`, `link`, `external_ref`, and `retired` (optional graph and lookup records)

```json
{"record": "dep", "from_id": "01W6", "to_id": "01W5"}
{"record": "link", "from_id": "01W6", "to_id": "01W5", "relation": "proof_ref", "anchor_text": "Lemma 01W5"}
{"record": "external_ref", "item_id": "01W6", "authority": "stacks_label", "ref_key": "morphisms-lemma-image-proper-scheme-closed"}
{"record": "retired", "old_id": "0000", "reason": "split", "targets": ["01W6"], "note": "Split into two lemmas."}
```

By default `autocrank spool import` drops edges pointing to IDs not present in the spool and reports dropped `deps`, `links`, and `external_refs` counts separately. Pass `--strict-edges` to fail on any dangling edge, `--dry-run` to validate without writing a `.spool` file, or `--allow-overrides` to apply overlay patch records on top of a base JSONL stream.

## Fast quality loop: `spool lint` + lightweight agent spot-checking

For messy corpora (decades-old wikis like nLab, multi-author lecture notes, or PDF transcriptions), keep the deterministic converter lean and pair it with a two-step verification loop:

1. **Automated mechanical gate (`autocrank spool lint`):**
   ```bash
   autocrank spool lint corpus.spool --strict
   ```
   Catches broken accented math scripts (`S_étale`), leaked raw TeX prose (`\footnote{`, `{\it `, `\ref{`), code fences nested inside `$$...$$`, unbalanced `$` delimiters, dangling `[[@self/<id>]]` links, and security scan flags across the entire corpus in under a second.

2. **Lightweight worker spot-check + JSONL overlay (`--allow-overrides`):**
   Sample items by kind or citation authority with `autocrank spool inspect corpus.spool --sample 15 --json`, hand small slices (10 to 20 items each) to fast worker subagents to compare against the upstream source for missing assumptions, garbled diagrams, or mangled macros, and either fix the converter or append a small `patches.jsonl` overlay:
   ```bash
   cat base.jsonl patches.jsonl | autocrank spool import - -o corpus.spool --allow-overrides
   ```
   Re-running `autocrank spool lint corpus.spool --strict` confirms the final pack is clean before mounting or sharing.

## Worked example: converting the Stacks Project

The reference converter [scripts/convert-stacks-spool.py](../scripts/convert-stacks-spool.py) converts a local checkout of `https://github.com/stacks/stacks-project` using Python's standard library only:

```bash
git clone --depth 1 https://github.com/stacks/stacks-project.git /tmp/stacks-project
python3 scripts/convert-stacks-spool.py /tmp/stacks-project \
  | autocrank spool import - -o /tmp/stacks.spool
autocrank spool lint /tmp/stacks.spool --strict
autocrank spool add /tmp/stacks.spool
```

### Lessons from converting a 16,513-item corpus

1. **Keep prose and math modes strictly separate.** Running text-mode replacements (like `\etale -> étale` or `{\it ...} -> *...*`) globally breaks math-mode expressions like `$S_\etale$` into `$S_étale$` (rendered by KaTeX as `S_{\acute{e}}tale`). Parse math delimiters first, keep math macros in `scope.symbols`, and apply text cleanups only to prose segments.
2. **Unwrap display wrappers around diagrams.** TeX authors frequently wrap `\xymatrix{...}` inside `$$...$$`, `\[...\]`, `\begin{equation*}`, or `\vcenter{...}`. Unwrap those outer containers before emitting a ```` ```xymatrix ```` block so Markdown parsers never trap a code fence inside math delimiters.
3. **Do not repeat section titles in item titles or `aliases`.** Repeating `"Zariski topology of schemes"` inside every lemma title and alias in that section drowns out landmark results (`Zariski's Main Theorem`, `Zariski topology`) in full-text ranking. Keep `title` focused on the result itself and put `Chapter › Section` in `locator`.
4. **Emit `[[@self/<id>|label]]` instead of dead text or hardcoded mount names.** Cross-references become live in-pane links and `Shift+click` peeks regardless of what mount alias the workspace uses, and `spool lint` catches any broken target ID automatically.
