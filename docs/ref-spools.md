# Spool format and import reference

Reference for packing settled threads into `.spool` files and importing external corpora via JSONL v1.2. For mounting and citing spools inside a workspace, see [Cards and sources](./cards.md#large-reference-packs-spools). External corpus converters (Stacks Project, nLab, DLMF, Kerodon, LMFDB, Symmetric Functions, and others) are maintained in [autocrank-spools](https://github.com/ptem/autocrank-spools); see [scripts/README.md](https://github.com/ptem/autocrank/blob/main/scripts/README.md) for local QA helpers.

## Two ways to build a spool

To pack settled `autocrank` threads into a reusable card pack:

```bash
autocrank thread settle schemes
autocrank spool pack schemes morphisms -o algebra.spool --name algebra --version 1.0.0
```

`spool pack` exports cards from the selected threads (refusing cards with blocking structural, falsified, or suspect-source taints, or dependencies on unrefereed upstream claims even if settled with `--allow-unrefereed`; standalone unrefereed claims pack as `unverified`), rewrites internal `[[slug]]` links to `[[@self/<id>]]`, strips unhashed `## Notes` unless `--include-notes` is passed, bundles supporting stubs and scope notation, and writes a deterministic `.spool` file.

To import an external corpus via JSONL (running outside any workspace, along with `spool lint` and `spool inspect`):

```bash
python3 convert-mycorpus-spool.py /path/to/source \
  | autocrank spool import - -o mycorpus.spool
autocrank spool lint mycorpus.spool --strict
autocrank spool inspect mycorpus.spool --sample 10 --strategy stratified
```

## Responsibility split at the JSONL boundary

`autocrank` owns the `.spool` v1.2 SQLite schema (contentless FTS indexing and citation-authority ranking), deterministic logical `content_hash`, item hash generation when omitted, security scanning for control characters and prompt injections (including symbol `expanded_tex` fields), static corpus linting (`spool lint`), offline SVG commutative diagram rendering (`xymatrix` including 2-cells and `tikzcd`), and mount-independent `[[@self/<id>|label]]` link resolution.

External converters own parsing the upstream format, choosing stable item IDs and clean titles, extracting chapter and section context, cleaning dialect-specific prose macros while preserving math mode, and emitting JSONL records.

## JSONL v1.2 interchange format

Each non-empty line in the stream is one JSON object tagged by `"record"`.

### Identifier rules

Mount and pack `name` must be 1 to 64 bytes of `[a-z0-9][a-z0-9_-]*` (`"self"` is reserved). Item `id` must be 1 to 128 bytes of `[A-Za-z0-9._:-]+` (excluding `.` and any `..`). `cite_key` must be 1 to 80 bytes of `[A-Za-z0-9._:-]+`.

Format chapter facets in `locator` as `<short-id> · <Chapter> › <Section>` (for example `Tag 01VB · Morphisms of Schemes › Smooth morphisms`). `autocrank` extracts `<Chapter>` for the Library chapter filter and uses `<short-id>` in `@` autocomplete.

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

`kind` is `"corpus"` (external reference corpus, cited in card `sources`) or `"cards"` (proven card pack, cited in card `deps`). `url_template` supports `{id}`, `{slug}`, `{slug_url}`, and `{title_url}` (`*_url` variants encode spaces as `+` and percent-encode non-ASCII bytes). Items with `kind` set to `entry`, `wiki`, `article`, `concept`, or `page` render their `proof` prose inline, label outgoing links `Links in entry`, and label `notes` as `Upstream references` (other kinds fold `proof` under `Proof / prose` and `notes` under `Notes & references`).

### `scope` and `scope_patch` (optional; defaults to empty `"root"` scope)

```json
{
  "record": "scope",
  "scope_id": "root",
  "standing_assumptions": "All rings are commutative with $1$.",
  "defaults": { "ring": "commutative_unital", "natural_numbers": "from_1" },
  "symbols": [
    { "stem": "Spec", "tex": "\\mathop{\\mathrm{Spec}}", "typst": "Spec", "expanded_tex": "\\operatorname{Spec}", "definition": "Prime spectrum of a ring" },
    { "stem": "etale", "tex": "\\mathrm{\\acute{e}tale}", "typst": "etale", "definition": "Étale topology or site subscript" }
  ]
}
```

Declare math-mode macros in `symbols` rather than expanding them globally. `autocrank` loads scope symbols automatically when rendering spool items, preview drawers, and commutative diagrams, and lets users adopt macros into `conventions.toml` with one click or `$@` math autocomplete.

### `item` and `item_patch`

Required fields on `item` are `id`, `kind`, `title`, and `statement`. Optional fields default cleanly (`scope_id = "root"`, `slug = id`, `exported = true`, `state = "corpus"` for corpus packs, deterministic `interface_hash` and `full_hash`).

```json
{
  "record": "item",
  "id": "0GNA",
  "slug": "descent-lemma-compare-etale-zariski-flat",
  "kind": "lemma",
  "title": "Compare étale Zariski flat",
  "statement": "In [[@self/070S|Lemma 070S]] the morphism of ringed sites $\\text{id}_{small,\\etale,Zar} : S_\\etale \\to S_{Zar}$ is flat.",
  "proof": "Recall that étale morphisms are open, see [[@self/03WT|Lemma 03WT]].[^1]\n\n[^1]: Pick an affine open covering...",
  "notes": "Reference: EGA IV.",
  "scope_id": "root",
  "locator": "Tag 0GNA · Descent › Quasi-coherent sheaves and topologies, II",
  "aliases": ["descent-lemma-compare-etale-zariski-flat"],
  "state": "corpus"
}
```

Use `item_patch` or `scope_patch` with `--allow-overrides` to fix individual items in a small overlay stream without repeating unchanged fields:

```json
{"record": "item_patch", "id": "0GNA", "statement": "Corrected statement text..."}
{"record": "scope_patch", "scope_id": "root", "symbols": [{"stem": "Spec", "tex": "\\mathop{\\mathrm{Spec}}", "definition": "Prime spectrum"}]}
```

Inside item prose, `[[@self/<id>|label]]` resolves to whatever mount alias the workspace uses and opens inline peeks in the Spools reader. Fenced ```` ```xymatrix ```` or ```` ```tikzcd ```` blocks outside math mode render offline to SVG plus KaTeX with a `TeX` source toggle, and standard CommonMark footnotes (`[^1]` / `[^1]: ...`) are supported.

### `dep`, `link`, `external_ref`, and `retired`

```json
{"record": "dep", "from_id": "01W6", "to_id": "01W5"}
{"record": "link", "from_id": "01W6", "to_id": "01W5", "relation": "proof_ref", "anchor_text": "Lemma 01W5"}
{"record": "external_ref", "item_id": "01W6", "authority": "stacks_label", "ref_key": "morphisms-lemma-image-proper-scheme-closed"}
{"record": "retired", "old_id": "0000", "reason": "split", "targets": ["01W6"], "note": "Split into two lemmas."}
```

By default `autocrank spool import` drops edges pointing to absent IDs and reports counts separately. Pass `--strict-edges` to fail on dangling edges, `--dry-run` to validate without writing a `.spool` file, or `--allow-overrides` to apply overlay streams.

## Static linting (`spool lint`)

```bash
autocrank spool lint corpus.spool --strict
```

Checks statements, proofs, notes, titles, scope assumptions, and scope symbols for self-recursive KaTeX macros, broken accented math scripts, leaked raw TeX/HTML/Maruku syntax, code fences inside `$$...$$`, unclosed fences, unbalanced `$` delimiters, malformed diagrams, dangling `[[@self/<id>]]` links, and security scan flags across the full corpus.
