# Spool converters and QA scripts

This directory holds local development checks, visual QA runners, screenshot generators, and external reference-pack converters for `autocrank`.

## Spool corpus converters

External corpora (Stacks Project, nLab, Kerodon, textbooks) emit JSONL v1.2 streams into `autocrank spool import` (see [docs/ref-spools.md](../docs/ref-spools.md)).

### Stacks Project (`convert-stacks-spool.py`)

Converts a local checkout of `https://github.com/stacks/stacks-project` using Python's standard library only:

```bash
git clone --depth 1 https://github.com/stacks/stacks-project.git /tmp/stacks-project
python3 scripts/convert-stacks-spool.py /tmp/stacks-project \
  | autocrank spool import - -o /tmp/stacks.spool
autocrank spool lint /tmp/stacks.spool --strict
autocrank spool add /tmp/stacks.spool
```

Four pitfalls surfaced when converting 16,513 items:

1. Keep prose and math modes separate. Running text-mode replacements (like `\etale -> étale` or `{\it ...} -> *...*`) globally turns math expressions such as `$S_\etale$` into broken `$S_étale$`. Parse math delimiters first, keep math macros in `scope.symbols`, and apply text cleanups only to prose segments.
2. Unwrap display wrappers around diagrams. TeX authors often wrap `\xymatrix{...}` inside `$$...$$`, `\[...\]`, `\begin{equation*}`, `\begin{align*}`, or `\vcenter{...}`. Strip those outer containers before emitting a ```` ```xymatrix ```` block so Markdown parsers do not trap a code fence inside math delimiters.
3. Avoid repeating section titles in item titles or `aliases`. Repeating `"Zariski topology of schemes"` inside every lemma title drowns out landmark results in full-text ranking; keep `title` focused on the result and put `Chapter › Section` in `locator`.
4. Emit `[[@self/<id>|label]]` instead of hardcoded mount names so cross-references work as live inline peeks under any mount alias and `spool lint` catches broken targets automatically.

### nLab (`convert-nlab-spool.py`)

Converts a local checkout of `https://github.com/ncatlab/nlab-content` (Maruku Markdown + itex2MML) using Python's standard library only:

```bash
git clone --depth 1 https://github.com/ncatlab/nlab-content.git /tmp/nlab-content
python3 scripts/convert-nlab-spool.py /tmp/nlab-content \
  | autocrank spool import - -o /tmp/nlab.spool
autocrank spool lint /tmp/nlab.spool --strict
autocrank spool add /tmp/nlab.spool
```

Converting a wiki corpus brings three extra quirks:

1. Disambiguate `\[...\]` by context. Roughly half of `\[...\]` blocks on nLab are LaTeX display equations (including `\[ \array{...} \]`) and the other half are Maruku escaped brackets around bibliography links (`\[<a href="...">doi:...</a>\]`). Classify each block before splitting prose from math.
2. Lower itex2MML constructs before KaTeX: `\array{...}` (with optional `\arrayopts{\rowlines{solid}}`), `\underoverset{below}{above}{base}`, `\multiscripts`, `rgb,255:...` colors, and HTML numeric entities inside math spans.
3. Pair static linting with live browser sweeps. Run `spool lint --strict`, then run `spool-live-qa.py` to catch unknown KaTeX macros rendered in red, standalone 1-argument symbol previews, and inline `$...$` spacing issues.

## Live browser KaTeX sweep (`spool-live-qa.py`)

```bash
direnv exec . python3 ./scripts/spool-live-qa.py corpus.spool --sample 40 --out /tmp/spool-qa-shots
```

Boots an isolated ephemeral `autocrank serve --read-only` workspace (using `/tmp` `XDG_DATA_HOME`, `XDG_STATE_HOME`, and Chromium profile so your local store stays untouched), checks all scope symbols and sampled (or `--all`) items in headless Chromium for `.katex-error`, JS console errors, and HTTP `>= 400` responses, and optionally captures `1728x1080` dark and light screenshots.

To spot-check items against upstream sources and patch small edge cases without rewriting a converter, sample stratified slices with `autocrank spool inspect` and apply a JSONL overlay:

```bash
autocrank spool inspect corpus.spool --sample 15 --strategy stratified --seed 7 --full --json
autocrank spool inspect corpus.spool --has-diagram --sample 10 --full --json
cat base.jsonl patches.jsonl | autocrank spool import - -o corpus.spool --allow-overrides
autocrank spool lint corpus.spool --strict
```
