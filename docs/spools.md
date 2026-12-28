[Home](./index.md) · [Getting started](./getting-started.md) · [Cards & sources](./cards.md) · [Spools](./spools.md) · [Workflows](./workflows.md) · [Agents](./agents.md) · [Web app](./workbench.md) · [Sharing](./sharing.md) · [CLI reference](./cli-reference.md)

# Spools: Using, Building, and Converting Reference Packs

Spools are read-only reference packs stored outside Git (in `~/.local/share/autocrank/spools/`) and mounted into a workspace through `spools.toml`. Workspaces cite items as `@<mount>/<id>`, pin cited item hashes in `.evidence/_spools/`, and query tens of thousands of results in milliseconds without bloating the repository.

## Using spools in a workspace

- **Mount a `.spool` file:** run `autocrank spool add ./stacks.spool` (an HTTPS URL, or `sha256:<hex>` for a pack already cached on your machine) in the terminal, or open **Library -> Spools -> + Add spool** in the browser to pick from **Cached on this machine**, drop a local `.spool` file, or paste a path/URL. Mounting writes metadata into `spools.toml` and caches the `.spool` pack in `~/.local/share/autocrank/spools/`.
- **Inspect or clean the local store:** run `autocrank spool store list` from any directory to see all cached `.spool` packs and disk usage, or `autocrank spool store prune [<sha256>...] [--unused-in-workspace]` (dry-run by default; pass `--apply` in an interactive terminal to delete blobs).
- **Cite items and adopt symbols:** type `@` in prose (Card modal, Lab, or Manuscript) to search mounted spools and insert `[[@<mount>/<id>]]` (also wired automatically into frontmatter `sources` for `corpus` spools or `deps` for `cards` spools). Inside math mode (`$...$`), type `$@` to search local conventions and spool scope symbols and adopt a macro into `conventions.toml` with one keystroke (resolving collisions via an inline alias chooser).
- **Trust levels (`adopted`, `trusted`, `corpus`):** newly mounted spools default to `adopted`, which adds a non-blocking caveat (`1 cav`) on citing cards until a human promotes the pack via `autocrank spool trust <mount>`. You can also copy an item into an editable Thread card with `autocrank card adopt <thread> @<mount>/<id>` (or **Fork into thread** in Library -> Spools).
- **Update or hydrate across machines:** run `autocrank spool update <mount> --from <new.spool>` (human-only) to upgrade a pack and flag changed pinned hashes, or `autocrank spool fetch` after `git clone` to restore missing spools (or pick a local `.spool` file directly inside Library -> Spools).

![Library Spools view showing mounted pack search and filters, rendered KaTeX with an offline commutative diagram, standing setup, and symbol adoption controls](./images/library-spools.png)

## Two ways to build a spool

1. **Pack your own settled autocrank threads:**
   ```bash
   autocrank thread settle schemes
   autocrank spool pack schemes morphisms -o algebra.spool --name algebra --version 1.0.0
   ```
   `spool pack` exports cards from the selected threads (refusing cards with blocking structural or suspect-source taints, such as broken links, open referee gaps, suspect sources, or dependencies on unrefereed upstream claims even if settled with `--allow-unrefereed`; standalone unrefereed claims pack with state `unverified`), rewrites internal `[[slug]]` links to `[[@self/<id>]]`, strips unhashed `## Notes` unless `--include-notes` is passed, bundles transitive supporting stubs, copies standing assumptions, defaults, and symbols, and writes a deterministic `.spool` file.

2. **Convert an external corpus or textbook via JSONL:**
   ```bash
   python3 scripts/convert-stacks-spool.py /path/to/stacks-project \
     | autocrank spool import - -o stacks.spool
   autocrank spool lint stacks.spool --strict
   autocrank spool inspect stacks.spool --sample 10 --strategy stratified
   ```
   `autocrank spool import`, `spool lint`, and `spool inspect` all run outside any workspace.

## What `autocrank` owns vs. what stays external

External math corpora (Stacks Project, nLab, Kerodon, Mathlib, lecture notes, textbooks) each have their own LaTeX or Markdown dialect, numbering schemes, and macro quirks. Splitting conversion at the JSONL boundary keeps both sides simple:

* **`autocrank` owns:** the `.spool` v1.2 SQLite schema (with contentless full-text indexing and citation-authority ranking), deterministic logical `content_hash`, item hash generation when omitted, security scanning for control characters and prompt injections (including symbol `expanded_tex` fields), static corpus hygiene linting (`spool lint`), offline SVG commutative diagram rendering (`xymatrix` including 2-cells and `tikzcd`), and mount-independent `[[@self/<id>|label]]` link resolution. Converter authors never write SQL or re-implement hashing.
* **External converters own:** parsing the upstream source format, choosing stable item IDs and clean titles, extracting chapter or section context, cleaning dialect-specific macros in prose while preserving math mode, and emitting JSONL records.

## JSONL interchange format

Each non-empty line in the input stream is one JSON object tagged by `"record"`.

### Validation rules for identifiers

* **Mount / pack `name`:** 1 to 64 bytes of lowercase ASCII letters, digits, `_`, or `-`, starting with a letter or digit (`[a-z0-9][a-z0-9_-]*`; `"self"` is reserved).
* **Item `id`:** 1 to 128 bytes of ASCII letters, digits, `.`, `_`, `:`, or `-` (`[A-Za-z0-9._:-]+`, excluding `.` and any `..`).
* **`cite_key`:** 1 to 80 bytes of ASCII letters, digits, `.`, `_`, `:`, or `-`.
* **Chapter facets in `locator`:** format `locator` as `<short-id> · <Chapter> › <Section>` (for example `Tag 01VB · Morphisms of Schemes › Smooth morphisms`). `autocrank` extracts `<Chapter>` automatically for the Library chapter filter and uses `<short-id>` as the concise label in `@` editor autocomplete.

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
* **URL template placeholders:** `url_template` supports `{id}`, `{slug}`, `{slug_url}`, and `{title_url}` (the `*_url` variants encode spaces as `+` and percent-encode non-ASCII bytes, matching wiki URLs like `https://ncatlab.org/nlab/show/{title_url}`).
* **Wiki entries and notes:** items with `kind` set to `entry`, `wiki`, `article`, or `concept` label their body fold `Full entry` and outgoing links `Links in entry`. Populating `notes` renders a separate `References & notes` fold below the body.

### `scope` and `scope_patch` (optional; an empty `"root"` scope is created if omitted)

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

Declare the corpus's math-mode preamble macros in `symbols` rather than expanding them globally (with optional `expanded_tex` for compact shorthands that unpack on hover or in expanded view). `autocrank` loads a spool's scope symbols automatically when rendering its items, Board preview drawers, hover popovers, and commutative diagrams, and lets users adopt individual macros (including `expanded_tex`) into `conventions.toml` with one click or `$@` math autocomplete (resolving collisions with an inline alias chooser).

### `item` and `item_patch`

Minimal required fields on `item` are `id`, `kind`, `title`, and `statement`. Optional fields default cleanly (`scope_id` to `"root"`, `slug` to `id`, `exported` to `true`, `state` to `"corpus"` for corpus packs, and `interface_hash`/`full_hash` computed deterministically from canonical fields).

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
  "aliases": ["descent-lemma-compare-etale-zariski-flat", "lemma-compare-etale-zariski-flat"],
  "state": "corpus"
}
```

When fixing individual items in a small overlay stream (with `--allow-overrides`), use `item_patch` or `scope_patch` so you only specify the fields you want to change without repeating the whole record:

```json
{"record": "item_patch", "id": "0GNA", "statement": "Corrected statement text..."}
{"record": "scope_patch", "scope_id": "root", "symbols": [{"stem": "Spec", "tex": "\\mathop{\\mathrm{Spec}}", "definition": "Prime spectrum"}]}
```

Formatting conventions supported natively by `autocrank`:

* **Mount-independent links:** write `[[@self/<id>|label]]` in item prose or proofs. `autocrank` resolves `@self` to whatever short name the user mounted (`@stacks`, `@sp`, etc.). Clicking prose links in the Library Spools reader opens an inline peek right beneath the paragraph (`Open` navigates in-pane; `Esc` closes peeks), while structured `Prerequisites`, `Cited in proof`, and `Used by` rows open in-pane on click and include a `Peek` button. Forking an item into a thread rewrites `@self` to `@<mount>` automatically.
* **Commutative diagrams:** emit ```` ```xymatrix ```` or ```` ```tikzcd ```` fenced code blocks outside math mode. `autocrank` renders them offline to SVG + KaTeX using the spool's scope macros (including reversed arrows, empty/phantom arrows, double arrows, crossing breaks, and xy-pic 2-cells), with a `TeX` source toggle button on every diagram.
* **Footnotes:** use standard CommonMark footnotes (`[^1]` with `[^1]: ...` at the bottom of the statement or proof).

### `dep`, `link`, `external_ref`, and `retired` (optional graph and lookup records)

```json
{"record": "dep", "from_id": "01W6", "to_id": "01W5"}
{"record": "link", "from_id": "01W6", "to_id": "01W5", "relation": "proof_ref", "anchor_text": "Lemma 01W5"}
{"record": "external_ref", "item_id": "01W6", "authority": "stacks_label", "ref_key": "morphisms-lemma-image-proper-scheme-closed"}
{"record": "retired", "old_id": "0000", "reason": "split", "targets": ["01W6"], "note": "Split into two lemmas."}
```

By default `autocrank spool import` drops edges pointing to IDs not present in the spool and reports dropped `deps`, `links`, and `external_refs` counts separately. Pass `--strict-edges` to fail on any dangling edge, `--dry-run` to validate and run security scans without writing a `.spool` file, or `--allow-overrides` to apply overlay records (`item`, `scope`, `item_patch`, `scope_patch`) on top of a base JSONL stream.

## Fast quality loop: `spool lint` + worker spot-checking

For messy corpora (decades-old wikis like nLab, multi-author lecture notes, or PDF transcriptions), keep the deterministic converter lean and pair it with a two-step verification loop:

1. **Automated mechanical gate (`autocrank spool lint`):**
   ```bash
   autocrank spool lint corpus.spool --strict
   ```
   Checks statements, proofs, notes, titles, scope assumptions, and scope symbols for self-recursive KaTeX macros (`\varinjlim -> \varinjlim`), broken accented math scripts (`S_étale`), leaked raw TeX prose (`\footnote{`, `\emph{`, `{\it `, `\ref{`, `\cite{`, `\begin{itemize}`), leaked Maruku/itex2MML/HTML syntax (`+-- {:`, `=--`, `\array{`, `<a href=`, `\tableofcontents`), code fences nested inside `$$...$$`, unclosed code fences, unbalanced `$` delimiters, malformed commutative diagrams, dangling `[[@self/<id>]]` links, and security scan flags across the entire corpus in under a second.

2. **Live browser KaTeX sweep (`scripts/spool-live-qa.py`):**
   ```bash
   direnv exec . python3 ./scripts/spool-live-qa.py corpus.spool --sample 40 --out /tmp/spool-qa-shots
   ```
   Boots an isolated ephemeral `autocrank serve --read-only` workspace (using `/tmp` `XDG_DATA_HOME`, `XDG_STATE_HOME`, and Chromium user data so your local store stays untouched), verifies all scope symbols and sampled (or `--all`) items in headless Chromium for `.katex-error`, JS console errors, and HTTP `>= 400` responses, and optionally captures `1728x1080` dark/light screenshots.

3. **Worker spot-check + JSONL overlay (`--allow-overrides`):**
   Sample full items across kinds or chapters with `autocrank spool inspect`:
   ```bash
   autocrank spool inspect corpus.spool --sample 15 --strategy stratified --seed 7 --full --json
   autocrank spool inspect corpus.spool --has-diagram --sample 10 --full --json
   ```
   Hand small slices (10 to 20 items each) to fast worker subagents to compare against the upstream source for missing assumptions, garbled diagrams, or mangled macros, and either fix the converter or append a small `patches.jsonl` overlay using `item_patch` / `scope_patch`:
   ```bash
   cat base.jsonl patches.jsonl | autocrank spool import - -o corpus.spool --allow-overrides
   ```
   Re-running `autocrank spool lint corpus.spool --strict` confirms the final pack is clean before mounting or sharing. When handing off a built `.spool` file, report its absolute path, byte size, SHA-256 digest, and ready-to-run `autocrank spool add <file>` command.

## Worked example: converting the Stacks Project

The reference converter [scripts/convert-stacks-spool.py](https://github.com/ptem/autocrank/blob/main/scripts/convert-stacks-spool.py) converts a local checkout of `https://github.com/stacks/stacks-project` using Python's standard library only:

```bash
git clone --depth 1 https://github.com/stacks/stacks-project.git /tmp/stacks-project
python3 scripts/convert-stacks-spool.py /tmp/stacks-project \
  | autocrank spool import - -o /tmp/stacks.spool
autocrank spool lint /tmp/stacks.spool --strict
autocrank spool add /tmp/stacks.spool
```

### Lessons from converting a 16,513-item corpus

1. **Keep prose and math modes separate.** Running text-mode replacements (like `\etale -> étale` or `{\it ...} -> *...*`) globally breaks math-mode expressions like `$S_\etale$` into `$S_étale$` (rendered by KaTeX as `S_{\acute{e}}tale`). Parse math delimiters first, keep math macros in `scope.symbols`, and apply text cleanups only to prose segments.
2. **Unwrap display wrappers around diagrams.** TeX authors frequently wrap `\xymatrix{...}` inside `$$...$$`, `\[...\]`, `\begin{equation*}`, `\begin{align*}`, or `\vcenter{...}`. Unwrap those outer containers before emitting a ```` ```xymatrix ```` block so Markdown parsers never trap a code fence inside math delimiters.
3. **Do not repeat section titles in item titles or `aliases`.** Repeating `"Zariski topology of schemes"` inside every lemma title and alias in that section drowns out landmark results (`Zariski's Main Theorem`, `Zariski topology`) in full-text ranking. Keep `title` focused on the result itself and put `Chapter › Section` in `locator`.
4. **Emit `[[@self/<id>|label]]` instead of dead text or hardcoded mount names.** Cross-references become live inline peeks and navigation links regardless of what short name the workspace uses, and `spool lint` catches any broken target ID automatically.

## Worked example: converting the nLab

The reference converter [scripts/convert-nlab-spool.py](https://github.com/ptem/autocrank/blob/main/scripts/convert-nlab-spool.py) converts a local checkout of `https://github.com/ncatlab/nlab-content` (Maruku Markdown + itex2MML) into a 13,700+ entry spool using Python's standard library only:

```bash
git clone --depth 1 https://github.com/ncatlab/nlab-content.git /tmp/nlab-content
python3 scripts/convert-nlab-spool.py /tmp/nlab-content \
  | autocrank spool import - -o /tmp/nlab.spool
autocrank spool lint /tmp/nlab.spool --strict
autocrank spool add /tmp/nlab.spool
```

### Lessons from converting a messy wiki corpus

1. **Disambiguate `\[...\]` by context.** On nLab, roughly half of `\[...\]` blocks are LaTeX display equations (including `\[ \array{...} \]`) and the other half are Maruku escaped brackets around bibliography links (`\[<a href="...">doi:...</a>\]`). Classify each block before prose/math splitting rather than replacing globally.
2. **Lower itex2MML constructs before KaTeX.** nLab uses `\array{...}` (11,500+ occurrences, with optional `\arrayopts{\rowlines{solid}}`), `\underoverset{below}{above}{base}` (2,300+ occurrences), `\multiscripts`, `rgb,255:...` colors, and HTML numeric entities (`&#8696;`) inside math mode. Lowering these to standard KaTeX inside math spans (and using a unified counter for mixed Maruku `.num_*` and LaTeX `\begin{proposition}` blocks) keeps rendering clean across the whole wiki.
3. **Pair static linting with live browser rendering and visual spot-checks.** Static linting catches broken delimiters and syntax leaks, while a headless Chromium KaTeX/SVG sweep plus visual inspection catches unknown KaTeX macros rendered in red (like `\underoverset`), standalone 1-argument symbol previews (`\check`), and inline `$...$` spacing issues (`$G = $ [[G2]]`).
