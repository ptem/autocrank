[Home](./index.md) · [Getting started](./getting-started.md) · [Workflows](./workflows.md) · [Agents](./agents.md) · [Workbench](./workbench.md) · [Sharing](./sharing.md) · [CLI reference](./cli-reference.md)

# Team workflow & sharing

Keep `ptem/autocrank` strictly for the tool itself. Your actual math project lives in its **own Git repository** (private or public) containing plain Markdown cards, TOML configs, check scripts, and `.evidence/` receipts.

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

Before inviting collaborators, set up the shared foundation:

1. **Register core papers** in `library/`:
   ```bash
   autocrank source add 2412.04241
   autocrank source add https://example.org/paper.pdf --id paper-key --citation "Author, Title (Year)"
   ```
2. **Add shared workspace notation** in root `conventions.toml` so every thread inherits the same base symbols:
   ```bash
   autocrank convention add --shared base_field \
     --symbol '$F$' \
     --def 'Base number field.'
   ```
3. **Create separate threads per sub-problem** so collaborators do not collide on the same files:
   ```bash
   autocrank new-thread "Cocycle identities" --slug cocycles --mode hybrid --question "..."
   autocrank new-thread "Functoriality applications" --slug functoriality --mode hybrid --question "..."
   ```
4. **Commit and push** to your math repository's remote:
   ```bash
   git add .
   git commit -m "Initialize autocrank workspace"
   git remote add origin git@github.com:<org>/my-math-project.git
   git push -u origin main
   ```

What goes in Git: `README.md`, `project.toml`, root `conventions.toml`, `flake.nix` / `.envrc` (if using Nix), `AGENTS.md`, `CLAUDE.md`, `.claude/`, `.agents/`, `threads/`, `library/index.toml`, `library/excerpts/`, and `.evidence/`.

What stays out of Git (already in `.gitignore`): `.direnv/`, `.autocrank-worktrees/`, `library/blobs/`, `library/cache/`, and `.lake/`.

---

## 2. Joining an existing math repository (collaborator quickstart)

You do **not** clone `ptem/autocrank`. Clone your team's math repository directly.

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

### Divide by thread and branch
- Put distinct sub-problems or tracks in separate `threads/<topic>/` directories and link them across threads with `deps = ["other-thread/card"]`.
- Work on short-lived branches (`sasha/lemma-8-2`, `alex/d4-example`) and open pull requests into `main`.
- Before handing a settled theorem statement to an agent (or another collaborator) to prove, lock it so nobody silently weakens a hypothesis:
  ```bash
  autocrank lock-statement <thread> <card>
  ```

### How `.evidence/` behaves across collaborators
- Receipts are stored **one JSON file per card** (`.evidence/<thread>/<card>.json`), not in one giant file. Two people editing different cards will not hit `.evidence/` merge conflicts.
- Never hand-edit `.evidence/`. If a pull updates an upstream premise and marks your card `Stale`, simply re-run `autocrank run-check <thread> <card>` and a fresh blind referee pass; `autocrank` overwrites the receipt cleanly.

### Private or unpublished local PDFs
- `autocrank source fetch` automatically re-downloads **arXiv papers** and **public `https://...pdf` URLs** listed in `library/index.toml`.
- Because `library/blobs/` is git-ignored, PDFs added from a local file (`autocrank source add ./preprint.pdf`) cannot be fetched automatically by collaborators. Share private PDFs out of band (and drop them into `library/blobs/<id>.pdf`), or save verified verbatim theorem text into `library/excerpts/<id>/`, which **is** committed to Git and visible to everyone.

### Gate pull requests with GitHub Actions CI (and optional static Crank Board)

Drop this workflow into `.github/workflows/autocrank.yml` inside your **math repository** to run `autocrank check` on every PR (blocking cycles, broken statement locks, missing deps, and malformed frontmatter) and optionally publish an always-current static HTML workbench + Crank Board to GitHub Pages on pushes to `main`:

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
