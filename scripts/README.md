# Development and QA scripts

This directory holds local development checks, visual QA runners, and screenshot generators for `autocrank`.

## Spool corpus converters

External corpus converters (Stacks Project, nLab, DLMF, Kerodon, LMFDB, Symmetric Functions, `qseries-modern`, and `theorem-search`) are maintained in [autocrank-spools](https://github.com/ptem/autocrank-spools). Each emits a JSONL v1.2 stream for `autocrank spool import` (documented in [docs/ref-spools.md](../docs/ref-spools.md)).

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
