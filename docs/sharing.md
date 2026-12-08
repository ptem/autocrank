[Home](./index.md) · [Getting started](./getting-started.md) · [Workflows](./workflows.md) · [Agents](./agents.md) · [Workbench](./workbench.md) · [Sharing](./sharing.md) · [CLI reference](./cli-reference.md)

# Team workflow & sharing

Each math project lives in its own Git repository; `autocrank` is the tool that manages it. Everything inside a project is plain Markdown, TOML, code, and `.evidence/` receipts.

This page covers:
1. Setting up a shared math repository (project lead)
2. Joining an existing math repository (collaborator quickstart)
3. Daily team workflow, Git hygiene, and CI checks
4. Static offline HTML bundles and `--read-only` hosting

---

## 1. Setting up a shared math repository (project lead)

One person initializes the math repository once and pushes it to GitHub (or any Git host):

```bash
# With Nix (pins autocrank + Python/Lean/Sage/PARI in flake.nix):
nix run github:ptem/autocrank -- init my-math-project --tools python,lean4 --theme balmer
cd my-math-project

# Or without Nix (after `cargo install --git https://github.com/ptem/autocrank`):
autocrank init my-math-project --theme balmer
cd my-math-project
```

### Seed papers, notation, and threads with your agent (recommended)

You do not need to hand-type dozens of `source add` or `convention add` commands. Right after `init`, open `my-math-project/` in **Claude Code**, **OpenAI Codex**, or **Antigravity** (see [Agents](./agents.md)) — the harness files (`AGENTS.md`, `CLAUDE.md`, skills, and hooks) are already scaffolded.

Give the agent your list of arXiv IDs/URLs (or point it at a local folder of PDFs) plus a paragraph describing the project and desired threads:

> *"Import all PDFs in `~/Downloads/project-papers/` plus arXiv `2412.04241` via `autocrank source add`. Inspect the notation sections of the main papers, draft shared workspace conventions in root `conventions.toml` with `--source-notation` mappings, and create threads for `cocycles` and `functoriality`."*

Review the generated `conventions.toml` and `library/index.toml` in the browser workbench (`autocrank serve`), then commit and push.

### Manual CLI equivalents (for scripting or quick one-offs)

```bash
# Bulk-import a whole folder of PDFs (deduplicated by SHA-256) or multiple arXiv IDs / URLs at once:
autocrank source add ./papers/ 2412.04241 https://example.org/notes.pdf

# Add shared workspace notation inherited by every thread (root conventions.toml):
autocrank convention add --shared base_field --symbol '$F$' --def 'Base number field.'

# Create separate threads per sub-problem so collaborators do not collide on the same files:
autocrank new-thread "Cocycle identities" --slug cocycles --mode hybrid --question "..."
autocrank new-thread "Functoriality applications" --slug functoriality --mode hybrid --question "..."

git add .
git commit -m "Initialize autocrank workspace"
git remote add origin git@github.com:<org>/my-math-project.git
git push -u origin main
```

What goes in Git: `README.md`, `project.toml`, root `conventions.toml`, `flake.nix` / `.envrc` (if using Nix), `AGENTS.md`, `CLAUDE.md`, `.claude/`, `.agents/`, `threads/`, `library/index.toml`, `library/excerpts/`, and `.evidence/`.

What stays out of Git (already in `.gitignore`): `.direnv/`, `.autocrank-worktrees/`, `library/blobs/`, `library/cache/`, and `.lake/`.

---

## 2. Joining an existing math repository (collaborator quickstart)

Clone your team's math repository directly (not `ptem/autocrank`).

### Option A: With Nix (Linux / NixOS / macOS)

```bash
git clone git@github.com:<org>/my-math-project.git
cd my-math-project
direnv allow          # or: nix develop
autocrank source fetch
autocrank check
autocrank serve
```

`direnv allow` (with `nix-direnv`) or `nix develop` gives you the exact pinned `autocrank`, Python, Lean 4, Sage, and `poppler-utils` versions from the repo's `flake.nix`.

### Option B: Without Nix (macOS / Linux / WSL)

1. Install `autocrank` once (requires Rust 2024 edition via [rustup.rs](https://rustup.rs)):
   ```bash
   cargo install --git https://github.com/ptem/autocrank
   ```
   Install `poppler-utils` (`brew install poppler` on macOS, `apt install poppler-utils` on Debian/Ubuntu) for PDF page rendering and search, plus whichever math runners the project uses (`python3`, `elan`/`lean`, `sage`, `gp`).
2. Clone the math repo and re-hydrate its sources:
   ```bash
   git clone git@github.com:<org>/my-math-project.git
   cd my-math-project
   autocrank source fetch
   autocrank check
   autocrank serve
   ```

`flake.nix` and `.envrc` sit inertly on non-Nix machines — you can ignore them completely.

### First 2 minutes in a cloned workspace

1. Open `http://127.0.0.1:8765` in your browser (click **Board** for the full workspace DAG at `/graph`).
2. Run `autocrank next` to see which unblocked leaves are ready for work right now.
3. Open the cloned `my-math-project/` folder in **Claude Code**, **OpenAI Codex**, or **Antigravity** (see [Agents](./agents.md) for exact commands). Keep `autocrank serve` open beside it — agent edits and check receipts sync live.

---

## 3. Daily team workflow & Git hygiene

### Divide by thread; match Git ceremony to team size
- Put distinct sub-problems or tracks in separate `threads/<topic>/` directories and wire them together via cross-thread `deps = ["other-thread/card"]`.
- **Small trusted group (2–4 people on separate threads):** you do not need PR ceremony for every lemma. Pull before starting (`git pull --rebase`), run `autocrank check`, and push directly to `main` when editing your own thread. Open a short branch/PR only when changing shared root `conventions.toml`, `library/`, or someone else's thread.
- **Larger group or stricter review:** work on short-lived branches (`sasha/lemma-8-2`, `alex/d4-example`) and gate merges with the GitHub Actions check below.
- Let your agent handle the Git mechanics (*"pull latest from `main`, run `autocrank next`, and show me what changed since yesterday"*).
- Before handing a settled theorem statement to an agent or collaborator to prove, lock it so nobody silently weakens a hypothesis:
  ```bash
  autocrank lock-statement <thread> <card>
  ```

### How `.evidence/` behaves across collaborators
- Receipts are stored **one JSON file per card** (`.evidence/<thread>/<card>.json`), not in one giant file. Two people editing different cards will not hit `.evidence/` merge conflicts.
- Never hand-edit `.evidence/`. If a pull updates an upstream premise and marks your card `Stale`, simply re-run `autocrank run-check <thread> <card>` and a fresh blind referee pass; `autocrank` overwrites the receipt cleanly.

### Private or unpublished local PDFs (automated for humans and bots)
- `autocrank source fetch` automatically re-downloads **arXiv papers** and **public `https://...pdf` URLs** listed in `library/index.toml`, and prints any missing **local-only PDFs** with their source slug, citation, and recorded SHA-256 hash.
- Do **not** manually rename files into `library/blobs/`. When a collaborator shares a folder or zip of unpublished PDFs (via Drive, Slack, Dropbox, etc.), point `source fetch --from` at that folder (or tell your agent to run it):
  ```bash
  autocrank source fetch --from ~/Downloads/team-pdfs
  ```
  `autocrank` scans the folder, matches every missing local PDF by **exact SHA-256 hash** regardless of filename, copies (or `--symlink`s) it into `library/blobs/<id>.pdf`, and rebuilds the page text cache automatically.
- To attach a single PDF to an existing source ID explicitly (for example, a newer revision of a private preprint), run:
  ```bash
  autocrank source attach <id> ./updated-preprint.pdf          # verifies SHA-256 matches library/index.toml
  autocrank source attach <id> ./updated-preprint.pdf --force  # accepts a changed hash and updates index.toml
  ```
- Load-bearing verbatim theorems saved under `library/excerpts/<id>/` are plain Markdown committed directly to Git, so collaborators and agents can read and verify cards against them even before attaching the raw PDF.

### Gate pull requests with GitHub Actions CI (and optional static Crank Board)

Drop this workflow into `.github/workflows/autocrank.yml` inside your **math repository** to run `autocrank check` on every PR (blocking cycles, broken statement locks, missing deps, and malformed frontmatter) and export a browsable static HTML workbench + Crank Board:

```yaml
name: autocrank check

on:
  pull_request:
  push:
    branches: [main]

jobs:
  check:
    runs-on: ubuntu-latest
    steps:
      - uses: actions/checkout@v4
      - uses: dtolnay/rust-toolchain@stable
      - uses: Swatinem/rust-cache@v2
      - name: Install autocrank
        run: cargo install --git https://github.com/ptem/autocrank --locked
      - name: Verify DAG, links, and statement locks
        run: autocrank check
      - name: Export static workbench & Crank Board
        run: autocrank export --out ./site
      - uses: actions/upload-artifact@v4
        with:
          name: autocrank-site
          path: ./site
```

*(If your math repository has `flake.nix`, you can swap the Rust install steps for `DeterminateSystems/nix-installer-action` + `nix develop --command autocrank check` so CI uses the exact pinned version from `flake.lock`.)*

---

## 4. Static offline HTML bundle (zero server)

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

---

## 5. Hardened live read-only server (`--read-only`)

If you host a live view of a Git-synced workspace (for example on a VPS behind Caddy or Tailscale), pass `--read-only` and `--allow-host`:

```bash
autocrank serve --host 127.0.0.1 --port 8765 --read-only --allow-host math.example.com
```

What `--read-only` + server middleware enforce:

- Every `POST` route, editor save handler, check runner, and `cook` route is omitted at the Axum router boundary (not merely hidden in HTML).
- Outbound lookup proxies are disabled (`/library/preview-arxiv` returns `403`; `/library?thm=...` skips `leansearch.net` and hides the form).
- Every request checks the `Host` header against the bound localhost addresses plus any `--allow-host` values (rejecting unknown hosts with `403`).
- Every response sets strict headers: `Content-Security-Policy` (`default-src 'self'`, `frame-src 'self'`, `object-src 'self'`), `X-Content-Type-Options: nosniff`, `Referrer-Policy: no-referrer`, and `X-Frame-Options: SAMEORIGIN`.
