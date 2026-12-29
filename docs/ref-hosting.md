# Hosting, static export, and CI reference

Reference for GitHub Actions PR verification, static offline HTML exports, Gerby export, hosting privacy caveats, and `--read-only` servers. For day-to-day collaborator sync, see [Sharing and sync](./sharing.md).

## GitHub Actions CI for a math repository

Drop this workflow into `.github/workflows/autocrank.yml` inside your math repository to run `autocrank check` on every pull request (blocking cycles, broken statement locks, missing deps, and malformed frontmatter) and export a browsable static HTML bundle plus Board in roughly 10 to 15 seconds:

```yaml
name: autocrank check

on:
  pull_request:
  push:
    branches: [main]

jobs:
  check:
    runs-on: ubuntu-24.04
    steps:
      - uses: actions/checkout@v6
      - name: Install autocrank
        env:
          AUTOCRANK_VERSION: v0.5.4
        run: |
          export AUTOCRANK_INSTALL_DIR="$RUNNER_TEMP/autocrank-bin"
          curl -fsSL https://raw.githubusercontent.com/ptem/autocrank/v0.5.4/install.sh | sh
          echo "$AUTOCRANK_INSTALL_DIR" >> "$GITHUB_PATH"
      - name: Verify DAG, links, and statement locks
        run: autocrank check
      - name: Export static HTML bundle & Board
        run: autocrank export --out ./site
      - uses: actions/upload-artifact@v7
        with:
          name: autocrank-site
          path: ./site
```

To enforce zero open blockers or generate a portable verification summary in CI, run `autocrank audit [--json] [--strict]`. Pinning `AUTOCRANK_VERSION` and the matching `install.sh` tag prevents upstream releases from changing CI behavior unexpectedly. On Nix workspaces, you can instead run `DeterminateSystems/nix-installer-action` followed by `nix develop --command autocrank check`.

## Static offline HTML bundle (zero server)

Export the entire workspace (all threads, cards including `DEAD` cards, interactive Boards and Project Map, resolved wiki-links, Conventions index, Library excerpts, manuscripts, compiled thread PDFs, and bundled offline KaTeX, CSS, and fonts) to a static directory:

```bash
autocrank export --out ./site
```

Optional flags include `--include-pdfs` (embeds local PDF blobs from `library/blobs/`) and `--include-notes` (includes raw Markdown Lab trails and `notes/figures/*`; interactive HTML figures stay CSP-sandboxed, and compiled `.tex`/`.typ` thread PDFs always export):

```bash
autocrank export --out ./site --include-pdfs --include-notes
```

Every internal link uses relative paths, so the bundle opens directly from disk (`file:///.../site/index.html`), as a private GitHub Actions artifact, or on any static host under any URL subpath. Static exports omit all mutating forms, editor panes, and Cook routes.

## Gerby / Stacks Project export

For book-scale projects published as a Stacks Project or Kerodon site, export a one-way Gerby chapter tree and append-only 4-character `tags/tags` ledger:

```bash
autocrank export --gerby ./gerby-out [--manuscript <slug>] [--verified-only]
```

## Hosting privacy caveats for unpublished work

GitHub Pages is always public on Free, Pro, and Team plans. GitHub Free blocks Pages on private repositories, and Pro and Team plans still serve `.github.io` URLs publicly on the open web (private Pages requires GitHub Enterprise Cloud). Do not deploy unpublished private research to GitHub Pages.

Cloudflare Pages with Cloudflare Access hosts private GitHub repositories on the free tier with login gating (up to 50 users), with two caveats: Cloudflare Zero Trust Free requires a payment method on file, and enabling Access Policy inside Pages settings protects preview deployments (`*.<project>.pages.dev`) only. The production `<project>.pages.dev` URL remains public unless you also attach an Access application to it in the Zero Trust dashboard.

GitLab Pages supports private access control ("Only project members") directly in project settings.

## Hardened live read-only server (`--read-only`)

When hosting a live view of a git-synced workspace (for example on a VPS behind Caddy or Tailscale), pass `--read-only` and `--allow-host`:

```bash
autocrank serve --host 127.0.0.1 --port 8765 --read-only --allow-host math.example.com
```

Passing `--read-only` disables every write, edit, check runner, sync, and Cook endpoint before routing. It validates the `Host` header against bound localhost addresses plus `--allow-host` values (rejecting unknown hosts with `403`), and sets `Content-Security-Policy` (`default-src 'self'`, `frame-src 'self'`, `object-src 'self'`), `X-Content-Type-Options: nosniff`, `Referrer-Policy: same-origin`, and `X-Frame-Options: SAMEORIGIN`.
