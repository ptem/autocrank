[Home](./index.md) · [Getting started](./getting-started.md) · [Workflows](./workflows.md) · [Agents](./agents.md) · [Workbench](./workbench.md) · [Sharing](./sharing.md) · [CLI reference](./cli-reference.md)

# Sharing and collaboration

Because an `autocrank` workspace is plain files in Git, collaborators have three ways to view or contribute without heavy infrastructure.

## 1. Static offline HTML bundle (zero server)

Export the entire workspace (all threads, cards, interactive single-thread and workspace-wide Crank Boards, two-tier conventions, routes, scratch notes, library excerpts, compiled thread PDFs, and bundled offline KaTeX/CSS/fonts) to a static directory:

```bash
autocrank export --out ./site
```

Pass `--include-pdfs` if you also want local PDF blobs from `library/blobs/` embedded in the bundle:

```bash
autocrank export --out ./site --include-pdfs
```

Every internal link uses relative paths, so the bundle works:

- Opened straight from disk (`file:///.../site/index.html`) after zipping and sending to a collaborator.
- Hosted on GitHub Pages, Cloudflare Pages, or any static file server under any URL subpath.

Static exports strip all mutating forms, editor panes, and cook routes.

## 2. Hardened live read-only server (`--read-only`)

If you host a live view of a Git-synced workspace (for example on a VPS behind Caddy or Tailscale), pass `--read-only` and `--allow-host`:

```bash
autocrank serve --host 127.0.0.1 --port 8765 --read-only --allow-host math.example.com
```

What `--read-only` + server middleware enforce:

- Every `POST` route, editor save handler, check runner, and `cook` route is omitted at the Axum router boundary (not merely hidden in HTML).
- Outbound lookup proxies are disabled (`/library/preview-arxiv` returns `403`; `/library?thm=...` skips `leansearch.net` and hides the form).
- Every request checks the `Host` header against the bound localhost addresses plus any `--allow-host` values (rejecting unknown hosts with `403`).
- Every response sets strict headers: `Content-Security-Policy` (`default-src 'self'`, `frame-src 'self'`, `object-src 'self'`), `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`, and `X-Frame-Options: SAMEORIGIN`.

## 3. Shared Git repository

Commit `project.toml`, root `conventions.toml` (if used), `flake.nix` / `.envrc` (if using Nix), `AGENTS.md`, `CLAUDE.md`, `.claude/`, `.agents/`, `threads/`, `library/index.toml`, `library/excerpts/`, and `.evidence/` to Git.

Do **not** commit `.direnv/`, `library/blobs/`, or `library/cache/` (already in `.gitignore`). When a collaborator clones the repository, they re-hydrate arXiv papers and direct PDF URLs in one command:

```bash
autocrank source fetch
autocrank check
```

- On Nix machines, `direnv allow` (with `direnv` + `nix-direnv`) or `nix develop` loads the exact pinned `autocrank`, Python, Sage, and Lean 4 versions from `flake.nix`.
- On non-Nix machines, `flake.nix` and `.envrc` sit inertly and collaborators run their local `autocrank` and native math tools directly.
