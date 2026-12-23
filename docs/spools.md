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
   ```
   `autocrank spool import` reads a streaming JSONL file (or stdin with `-`) and builds the verified `.spool` file directly. It works outside any workspace.

## What `autocrank` owns vs. what stays external

External math corpora (Stacks Project, nLab, Kerodon, Mathlib, lecture notes, textbooks) each have their own LaTeX or Markdown dialect, numbering schemes, and macro quirks. Splitting conversion cleanly at the JSONL boundary keeps both sides simple:

* **`autocrank` owns:** the `.spool` SQLite schema, full-text search indexing, deterministic logical `content_hash`, item hash generation when omitted, security scanning for control characters and prompt injections, dangling-edge cleanup, and reader verification. Converter authors never write SQL or re-implement hashing.
* **External converters own:** parsing the upstream source format, choosing stable item IDs and human-readable titles, extracting chapter or section context, cleaning dialect-specific macros, and emitting JSONL records.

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
    { "stem": "Spec", "tex": "\\mathop{\\mathrm{Spec}}", "typst": "Spec", "definition": "Prime spectrum of a ring" }
  ]
}
```

Declare the corpus's preamble macros in `symbols` rather than expanding them away in prose. `autocrank` loads a spool's scope symbols automatically when rendering its items in the Library and hover popovers, and lets users adopt individual macros into their own `conventions.toml` with one click or `$@` math autocomplete.

### `item` (one record per theorem, definition, lemma, remark, or page)

Minimal required fields are `id`, `kind`, `title`, and `statement`. Optional fields default cleanly (`scope_id` to `"root"`, `slug` to `id`, `exported` to `true`, `state` to `"corpus"` for corpus packs, and `interface_hash`/`full_hash` computed deterministically from canonical fields).

```json
{
  "record": "item",
  "id": "01VB",
  "slug": "morphisms-lemma-base-change-smooth",
  "kind": "lemma",
  "title": "Base change smooth (Smooth morphisms)",
  "statement": "The base change of a morphism which is smooth is smooth.",
  "proof": "Follows from Definition Tag 01V8.",
  "notes": "Reference: EGA IV, 17.3.3.",
  "scope_id": "root",
  "locator": "Tag 01VB · Morphisms of Schemes",
  "aliases": ["morphisms-lemma-base-change-smooth", "Morphisms of Schemes", "Smooth morphisms"],
  "state": "corpus"
}
```

### `dep`, `link`, `external_ref`, and `retired` (optional graph and lookup records)

```json
{"record": "dep", "from_id": "01W6", "to_id": "01W5"}
{"record": "link", "from_id": "01W6", "to_id": "01W5", "relation": "proof_ref", "anchor_text": "Tag 01W5"}
{"record": "external_ref", "item_id": "01W6", "authority": "stacks_label", "ref_key": "morphisms-lemma-image-proper-scheme-closed"}
{"record": "retired", "old_id": "0000", "reason": "split", "targets": ["01W6"], "note": "Split into two lemmas."}
```

By default `autocrank spool import` drops edges pointing to IDs not present in the spool (for instance, references to untagged equations or section headings) and prints the dropped count. Pass `--strict-edges` to fail on any dangling edge.

## Worked example: converting the Stacks Project

The reference converter [scripts/convert-stacks-spool.py](../scripts/convert-stacks-spool.py) converts a local checkout of `https://github.com/stacks/stacks-project` using Python's standard library only:

```bash
git clone --depth 1 https://github.com/stacks/stacks-project.git /tmp/stacks-project
python3 scripts/convert-stacks-spool.py /tmp/stacks-project \
  | autocrank spool import - -o /tmp/stacks.spool
autocrank spool add /tmp/stacks.spool
```

On the full 116-chapter checkout (`c3044306`), this produces:

* **16,513 items** (lemmas, definitions, theorems, propositions, remarks, examples, situations), **6,981 statement-level deps**, **43,916 cross-reference links**, and **28 preamble symbols**
* **68 MB** single read-only `.spool` file, built and verified in **~6 seconds** (zero scan flags)
* **4 to 8 ms** CLI `search`, `show`, and `neighbors` queries, and **~13 ms** server roundtrip in the web Library

### Rough edges we hit and how to handle them

Building a real corpus converter surfaced six recurring issues that any external converter should plan for:

1. **Most theorems have no explicit title.** Over 95% of Stacks Project environments omit `[Title]` and `\begin{slogan}`. Fall back in order: explicit `[Title]`, then short `\begin{slogan}`, then a humanized label slug paired with the enclosing section title. Put the raw label, chapter title, and section title in `aliases` so search matches all of them.
2. **Identical section titles repeat across chapters.** `Smooth morphisms` appears in Schemes, Algebraic Spaces, and Algebraic Stacks, so three distinct lemmas all had the title `Base change smooth (Smooth morphisms)`. Including the chapter title in `locator` (`Tag 01VB · Morphisms of Schemes`) disambiguates search results and editor autocomplete immediately.
3. **Custom preamble macros break KaTeX unless declared in `scope.symbols`.** Macros like `\Spec`, `\Sch`, `\Ob`, `\QCoh`, and `\SheafHom` render as red errors if stripped of their definitions. Exporting them once in the spool's `scope` record lets `autocrank` render all formulas cleanly while keeping the workspace's own `conventions.toml` untouched.
4. **Diagram packages like `\xymatrix` are not supported by KaTeX.** Wrap raw `\xymatrix{...}` blocks in fenced ` ```tex ` code blocks so they display cleanly as readable source instead of parse errors.
5. **Run text-mode TeX cleanup before adding Markdown code fences.** Converting LaTeX quotes (`` `` `` and `''`), `{\it ...}`, `{\bf ...}`, and `\noindent` after inserting ` ```tex ` fences will mangle triple backticks into `"`tex`. Always normalize TeX prose first, then fence diagrams.
6. **Keep internal prose references mount-independent.** Write `Tag 01W6` in item prose rather than hardcoding `[[@stacks/01W6]]`, because users can mount a spool under any alias (`--as sp`). Store the structured graph in `dep` and `link` records so `autocrank neighbors` works under any mount name.
