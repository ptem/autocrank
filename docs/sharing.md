[Home](./index.md) · [Getting started](./getting-started.md) · [Cards & sources](./cards.md) · [Spools](./spools.md) · [Workflows](./workflows.md) · [Agents](./agents.md) · [Web app](./workbench.md) · [Sharing](./sharing.md) · [CLI reference](./cli-reference.md)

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
# Prebuilt binary (macOS / Linux / WSL):
curl -fsSL https://raw.githubusercontent.com/ptem/autocrank/main/install.sh | sh
autocrank init my-math-project --theme balmer
cd my-math-project

# Or with Nix (pins autocrank + Python/Lean/Sage/PARI in flake.nix):
nix run github:ptem/autocrank -- init my-math-project --tools python,lean4 --theme balmer
cd my-math-project
```

### Seed papers, notation, and threads with your agent (recommended)

You do not need to hand-type dozens of `source add` or `convention add` commands. Right after `init`, open `my-math-project/` in **Claude Code**, **OpenAI Codex**, or **Antigravity** (see [Agents](./agents.md)); the harness files (`AGENTS.md`, `CLAUDE.md`, skills, and hooks) are already created.

Give the agent your list of arXiv IDs/URLs (or point it at a local folder of PDFs) plus a paragraph describing the project and desired threads:

> *"Import all PDFs in `~/Downloads/project-papers/` plus arXiv `2412.04241` via `autocrank source add`. Inspect the notation sections of the main papers, draft shared workspace conventions in root `conventions.toml` with `--source-notation` mappings, and create threads for `cocycles` and `functoriality`."*

Review the generated `conventions.toml` and `library/index.toml` in the web app (`autocrank serve`), then commit and push.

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

What goes in Git: `README.md`, `project.toml`, root `conventions.toml`, `spools.toml`, `flake.nix` / `.envrc` (if using Nix), `AGENTS.md`, `CLAUDE.md`, `.claude/`, `.agents/`, `threads/`, `manuscripts/`, `library/index.toml`, `library/excerpts/`, `library/transcripts/`, and `.evidence/` (including `.evidence/_spools/` pinned item hashes).

What stays out of Git (already in `.gitignore` or machine-local): `.direnv/`, `.autocrank/`, `.autocrank-worktrees/`, `.ledger/`, `drivers.toml`, `library/blobs/`, `library/cache/`, `.lake/`, and installed `.spool` packs in `~/.local/share/autocrank/spools/`.

---

## 2. Joining an existing math repository (collaborator quickstart)

Clone your team's math repository directly (not `ptem/autocrank`).

### Prebuilt binary (macOS, Linux, WSL; fastest)

1. Install `autocrank` once (verifies `SHA256SUMS` and installs into `~/.local/bin`; Windows users run inside WSL2):
   ```bash
   curl -fsSL https://raw.githubusercontent.com/ptem/autocrank/main/install.sh | sh
   ```
   *(To build from source instead, run `cargo install --git https://github.com/ptem/autocrank --locked` with Rust 1.88+.)*
2. Clone the math repo, check optional tools, and fetch its sources:
   ```bash
   git clone git@github.com:<org>/my-math-project.git
   cd my-math-project
   autocrank doctor         # prints OS-specific install commands for missing PDF/math tools
   autocrank source fetch
   autocrank spool fetch    # hydrates any spools listed in spools.toml (if present)
   autocrank check
   autocrank serve
   ```

`flake.nix` and `.envrc` sit inertly on non-Nix machines; you can ignore them completely.

### With Nix (Linux, NixOS, macOS)

```bash
git clone git@github.com:<org>/my-math-project.git
cd my-math-project
direnv allow          # or: nix develop
autocrank source fetch
autocrank spool fetch    # hydrates any spools listed in spools.toml (if present)
autocrank check
autocrank serve
```

`direnv allow` (with `nix-direnv`) or `nix develop` gives you the exact pinned `autocrank`, Python, Lean 4, Sage, and `poppler-utils` versions from the repo's `flake.nix`.

### First 2 minutes in a cloned workspace

1. Open `http://127.0.0.1:8765` in your browser (click **Board** for the full workspace DAG at `/graph`).
2. Run `autocrank next` to see which unblocked leaves are ready for work right now.
3. Open the cloned `my-math-project/` folder in **Claude Code**, **OpenAI Codex**, or **Antigravity** (see [Agents](./agents.md) for exact commands). Keep `autocrank serve` open beside it so agent edits and check receipts sync live.

---

## 3. Daily team workflow with `autocrank sync`

Collaborators do **not** need to memorize `git add`, `git pull`, `git rebase`, or `git push`. After one-time GitHub login (`gh auth login` or SSH key), open the **Sync** tab (`/sync`) in the web app and click **Sync now** (or run `autocrank sync` in the terminal) before starting work and after finishing a card or check. In local-only repositories with no `origin` remote configured, `/sync` offers a **Commit local changes** action using the same allowlist and readable math commit summaries.

![Team Sync page in dark mode after clicking Sync now, showing the flush status bar, clickable math changelog with new cards, Stale transitions, referee pass upgrades, missing local PDF fetch button, and Local vs. Upstream split panes](./images/sync-changelog.png)

### Reading the `/sync` page

1. **Header bar & Git preflight:** shows your branch, remote URL, transport/auth check (`SSH ready`, `HTTPS ready`, or exact auth error with one-line `ssh-add` / `gh auth login` fix), and last check age. Opening `/sync` renders immediately from cached Git refs and automatically runs a read-only background check (`POST /sync/check`, 60-second cooldown) to refresh upstream status; click **Check upstream** anytime to re-check manually.
2. **Local vs. Upstream split:**
   - **Local** lists unpushed commits and working-tree changes grouped by role (`card`, `notation`, collapsed `evidence` receipts), warns if `git config user.name`/`email` is unset, tucks skipped secrets/PDFs into a collapsible line, and shows the broken-lock override checkbox only when a lock is actually broken.
   - **Upstream (`origin/<branch>`)** previews incoming commits from collaborators (plus `origin/<default>` on feature branches) and flags **file overlap** before you click **Sync now** if both you and a teammate edited the same card. When a repository has no `origin` remote yet, this pane displays copyable setup commands.
3. **Auto-commit and bookkeeping auto-merge:** `autocrank sync` fetches first (`GIT_TERMINAL_PROMPT=0`, 30s timeout) so offline or auth errors never leave stray commits. It auto-commits allowlisted workspace changes with a readable math summary (`sync: update cocycles/d4-faithful-example, conventions`) and runs key-level 3-way TOML merges on `conventions.toml`, `library/index.toml`, `sources.toml`, and `spools.toml` (disjoint keys never conflict, even when adjacent). It also merges `.evidence/` receipts conservatively after Git merges: `Falsified` and `Fail > Gap > Abstain > Pass` verdicts are never overwritten by stale or weaker runs, concurrent `referee_passes` on the same hash union conservatively, append-only `referee_history` and `statement_history` entries union commutatively, and `.evidence/_spools/` pins and `.evidence/_manuscripts/<t>/*.json` receipts merge cleanly alongside legacy `.evidence/<t>/manuscript-*.json` files.
4. **Incoming math changelog:** appears as a flush band right under the header bar with clickable links to every affected card:
   - **`+ card` / `- card`:** cards added or removed by collaborators.
   - **`! stale`:** cards whose prerequisite or statement changed and need checks plus a fresh blind referee pass.
   - **`~ state`:** state upgrades (for example `Untested -> Refereed pass`).
   - **`+ conv` / `+ source` / `fetched`:** newly synced notation and auto-hydrated arXiv/URL papers (downloaded read-only without touching `library/index.toml`).
   - **`pdf`:** unpublished PDFs registered by a teammate with their exact SHA-256 hash and a one-click **Copy fetch command** button (`autocrank source fetch --from <dir>`).
5. **Skipped files & branch policy:** secrets, local configs, and stray artifacts (`.autocrank/`, `.ledger/`, `.env*`, `drivers.toml`, `*.key`, `site/`, raw PDFs outside `threads/*/notes/`, files over 5 MB) are never staged or pushed. On `main`, sync merges and pushes `origin/main`; on a feature branch `foo`, sync stays on `foo`, pulls `origin/foo` and `origin/main` (disable pulling `main` with `--no-pull-main`), and pushes `origin/foo`. Parse errors, leftover conflict markers, cycles, dangling refs, and locally broken statement locks block pushing (`--allow-broken-lock` overrides explicitly and notes it in the commit message; pre-existing remote broken locks warn without deadlocking unrelated threads).

### Handling a real proof conflict (two people edited the same lines)

If two people rewrite the same paragraph of the same card (or redefine the same convention key differently), `autocrank sync` pauses cleanly without pushing and shows a red status dot on the **Sync** tab (an amber/violet dot appears whenever cached remote refs are behind upstream).

![Conflict resolution view on /sync showing the red Sync status dot, Finish Sync & Push and Cancel sync actions, and full-bleed side-by-side Yours vs Theirs diff with differing lines highlighted and KaTeX-rendered math](./images/sync-conflict.png)

Other app routes redirect straight to `/sync` while a merge conflict is open, and `/sync` itself renders without needing `project.toml`, `thread.toml`, or card frontmatter to parse. You have three conflict-safe exit paths:

- **In the browser (`/sync`):** inspect **Yours (local)** and **Theirs (remote)** side by side (files over 140 lines collapse into context-windowed hunks with 1-based line numbers). Click **Keep mine** or **Keep theirs** on each conflicted file, then click **Finish Sync & Push** (or **Finish pull** after a `--pull-only` conflict, or **Finish merge** in a local-only merge with no `origin`) to complete the merge (including `.evidence/` re-merge), or click **Cancel sync** to unwind the merge cleanly and restore your local edits.
- **With Claude / Codex / Antigravity:** leave `/sync` open and ask your agent *"reconcile the conflict in `cocycles/transfer-twist-commutation` between my proof and Sasha's"*, then click **Finish Sync & Push** (or run `autocrank sync`).
- **From the CLI:**
  ```bash
  autocrank sync --resolve threads/cocycles/cards/transfer-twist-commutation.md --keep mine   # or --keep theirs
  autocrank sync                                                                            # finishes merge & pushes
  autocrank sync --abort                                                                    # cancels cleanly & restores local edits
  ```

### Small habits that keep conflicts rare
- Put distinct tracks in separate `threads/<topic>/` directories and link them via cross-thread `deps = ["other-thread/card"]`.
- Use per-person or per-topic scratch files (`notes/sasha.md`, `notes/alex.md`, `notes/p83-notes.md`) instead of appending to one shared `notes/scratch.md`; `autocrank` loads every `.md` and `.tex` file in `threads/<t>/notes/`.
- Before handing a settled theorem statement to an agent or collaborator to prove, lock it:
  ```bash
  autocrank lock-statement <thread> <card>
  ```
- Never hand-edit `.evidence/`. If a sync updates a prerequisite and marks your card `Stale`, simply re-run `autocrank run-check <thread> <card>` and a fresh blind referee pass.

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
- For private or offline `.spool` reference packs listed in `spools.toml`, bundle all mounted packs with `autocrank spool bundle --out ./spools-bundle` (or share a single `.spool` file directly). Collaborators hydrate them with `autocrank spool fetch --from ./spools-bundle` or by dropping the `.spool` file into **Library -> Spools** in the web app.

### Gate pull requests with GitHub Actions CI (and optional static Board)

Drop this workflow into `.github/workflows/autocrank.yml` inside your **math repository** to run `autocrank check` on every PR (blocking cycles, broken statement locks, missing deps, and malformed frontmatter) and export a browsable static HTML bundle + Board. Using the pinned prebuilt Linux binary runs in about 10 to 15 seconds instead of compiling Rust from scratch:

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
          AUTOCRANK_VERSION: v0.5.2
          AUTOCRANK_INSTALL_DIR: ${{ runner.temp }}/autocrank-bin
        run: |
          curl -fsSL https://raw.githubusercontent.com/ptem/autocrank/v0.5.2/install.sh | sh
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

To share a portable verification summary with collaborators or enforce verified claims in CI, run `autocrank audit [--json] [--strict]` (`--strict` exits non-zero if any structural/integrity error or open blocker remains). Pinning `AUTOCRANK_VERSION` (and the matching `install.sh` tag) keeps new upstream releases from silently changing your repository's CI behavior. *(If your math repository has `flake.nix`, you can instead use `DeterminateSystems/nix-installer-action` + `nix develop --command autocrank check` so CI uses the exact version locked in `flake.lock`.)*

---

## 4. Static offline HTML bundle (zero server)

Export the entire workspace (all threads, cards including `DEAD` cards, interactive single-thread, workspace-wide, and Project Map Boards with `Dead ends (D)` overlays, resolved `[[slug]]` wiki-links, two-pane Conventions index, library excerpts, workspace manuscripts, compiled thread PDFs, and bundled offline KaTeX/CSS/fonts) to a static directory:

```bash
autocrank export --out ./site
```

Pass `--include-pdfs` to embed local library PDF blobs from `library/blobs/`, and pass `--include-notes` to include raw Markdown Lab trails and `notes/figures/*` (with CSP-sandboxed interactive HTML figures; compiled `.tex`/`.typ` thread PDFs always export):

```bash
autocrank export --out ./site --include-pdfs --include-notes
```

For book-scale projects better published as a Stacks Project or Kerodon site, export a one-way Gerby chapter tree and append-only 4-character `tags/tags` ledger via `autocrank export --gerby ./gerby-out [--manuscript <slug>] [--verified-only]`.

Every internal link uses relative paths, so the bundle works:

- Opened straight from disk (`file:///.../site/index.html`) after zipping and sending to a collaborator.
- Downloaded as a private **GitHub Actions artifact** from the CI workflow above (gated behind your GitHub repo permissions).
- Hosted on GitHub Pages, Cloudflare Pages, GitLab Pages, or any static file server under any URL subpath.

Static exports strip all mutating forms, editor panes, and Cook/worker routes.

**Hosting privacy caveats for unpublished work:**

- **GitHub Pages is always public on Free, Pro, and Team plans:** GitHub Free blocks Pages on private repositories, and Pro/Team plans still serve `.github.io` URLs publicly on the open web (private Pages access control requires GitHub Enterprise Cloud). Do not deploy unpublished private research to GitHub Pages.
- **Cloudflare Pages + Cloudflare Access** hosts private GitHub repositories on the free tier with login gating (up to 50 users), with two caveats: Cloudflare Zero Trust Free requires a payment method on file, and turning on Access Policy inside Pages settings protects **preview deployments only** (`*.<project>.pages.dev`). Your production `<project>.pages.dev` URL stays public unless you also create an Access application for it in the Zero Trust dashboard.
- **GitLab Pages** supports private access control ("Only project members") directly in project settings.

---

## 5. Hardened live read-only server (`--read-only`)

If you host a live view of a Git-synced workspace (for example on a VPS behind Caddy or Tailscale), pass `--read-only` and `--allow-host`:

```bash
autocrank serve --host 127.0.0.1 --port 8765 --read-only --allow-host math.example.com
```

What `--read-only` + server middleware enforce:

- Every `POST` route, editor save handler, check runner, and Cook/worker route is omitted at the Axum router boundary, leaving no outbound network endpoints exposed.
- Every request checks the `Host` header against the bound localhost addresses plus any `--allow-host` values (rejecting unknown hosts with `403`).
- Every response sets strict headers: `Content-Security-Policy` (`default-src 'self'`, `frame-src 'self'`, `object-src 'self'`), `X-Content-Type-Options: nosniff`, `Referrer-Policy: same-origin`, and `X-Frame-Options: SAMEORIGIN`.
