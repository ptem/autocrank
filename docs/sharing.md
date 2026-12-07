[Home](./index.md) · [Getting started](./getting-started.md) · [Workflows](./workflows.md) · [Agents](./agents.md) · [Workbench](./workbench.md) · [Sharing](./sharing.md) · [CLI reference](./cli-reference.md)

# Sharing and collaboration

Because an `autocrank` workspace is just plain files in Git, collaborators have three ways to view or contribute without installing anything heavy.

## 1. Static offline HTML bundle (zero server)

Export the entire workspace (all threads, claim cards, conventions, routes, scratch notes, library excerpts, compiled thread PDFs, and bundled offline KaTeX/CSS/fonts) to a static directory:

```bash
autocrank export --out ./site
```

Pass `--include-pdfs` if you also want local PDF blobs from `library/blobs/` embedded in the bundle:

```bash
autocrank export --out ./site --include-pdfs
```

Every internal link in the export uses relative paths, so the bundle works:

- Opened straight from disk (`file:///.../site/index.html`) after zipping and sending to a collaborator.
- Hosted on GitHub Pages, Cloudflare Pages, or any static file server under any URL subpath.

Static exports strip all mutating forms, editor panes, and cook routes.

## 2. Live read-only server (`--read-only`)

If you host a live view of a Git-synced workspace (for example on a VPS or behind Tailscale/Caddy), pass `--read-only`:

```bash
autocrank serve --host 127.0.0.1 --port 8765 --read-only
```

In `--read-only` mode:

- Every `POST` route, editor save handler, check runner, and `cook` route is omitted at the Axum router boundary (not merely hidden in HTML).
- Local `Host`, `Origin`, and per-launch CSRF checks guard normal edit mode when `--read-only` is not set.

## 3. Shared Git repository

Commit `project.toml`, `AGENTS.md`, `CLAUDE.md`, `.claude/`, `.agents/`, `threads/`, `library/index.toml`, `library/excerpts/`, and `.evidence/` to Git.

Do **not** commit `library/blobs/` or `library/cache/` (already in `.gitignore`). When a collaborator clones the repository, they re-hydrate arXiv papers and direct PDF URLs in one command:

```bash
autocrank source fetch
autocrank check
```

If they use Nix, `nix develop` gives them the exact same `autocrank`, Python, Sage, and Lean 4 versions defined in `flake.nix`.
