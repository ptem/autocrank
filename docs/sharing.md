# Team workflow and sharing

Each math project is its own git repository; `autocrank` is the tool that manages it. Everything committed to git is Markdown, TOML, code, and `.evidence/` receipts.

## Setting up a shared repository (project lead)

Initialize the repository once and push it to GitHub or any git host:

```bash
curl -fsSL https://raw.githubusercontent.com/ptem/autocrank/main/install.sh | sh
autocrank init my-math-project --theme balmer
cd my-math-project
```

*(Using Nix? Run `nix run github:ptem/autocrank -- init my-math-project --tools python,lean4 --theme balmer`.)*

Right after `init`, you can open `my-math-project/` in Claude Code, OpenAI Codex, or Antigravity to bulk-import PDFs, draft shared notation in `conventions.toml`, and create threads, or run the CLI directly:

```bash
autocrank source add ./papers/ 2412.04241
autocrank convention add --shared base_field --symbol '$F$' --def 'Base number field.'
autocrank new-thread "Cocycle identities" --slug cocycles --mode hybrid --question "..."

git add .
git commit -m "Initialize autocrank workspace"
git remote add origin git@github.com:<org>/my-math-project.git
git push -u origin main
```

Files tracked in git include `README.md`, `project.toml`, `conventions.toml`, `spools.toml`, `AGENTS.md`, `CLAUDE.md`, `.claude/`, `.agents/`, `threads/`, `manuscripts/`, `library/index.toml`, `library/excerpts/`, `library/transcripts/`, and `.evidence/`.

Machine-local files stay gitignored: `.direnv/`, `.autocrank/`, `.autocrank-worktrees/`, `.ledger/`, `drivers.toml`, `library/blobs/`, `library/cache/`, `.lake/`, and mounted `.spool` blobs under `~/.local/share/autocrank/spools/`.

## Joining an existing repository

Clone your team's math repository directly (not `ptem/autocrank`):

```bash
curl -fsSL https://raw.githubusercontent.com/ptem/autocrank/main/install.sh | sh
git clone git@github.com:<org>/my-math-project.git
cd my-math-project
autocrank doctor         # checks optional PDF/math tools
autocrank source fetch   # downloads arXiv and public PDFs
autocrank spool fetch    # hydrates mounted spools (if spools.toml exists)
autocrank check
autocrank serve
```

On Nix machines, run `direnv allow` (or `nix develop`) right after `cd my-math-project`. On non-Nix machines, `flake.nix` and `.envrc` are ignored.

## Daily team sync (`autocrank sync` and `/sync`)

Collaborators do not need to remember `git pull`, `git rebase`, or `git push`. After one-time GitHub login (`gh auth login` or SSH key), open the **Sync** tab and click **Sync now** (or run `autocrank sync`) before starting work and after finishing a card. In local-only repositories without an `origin` remote, **Sync** offers **Commit local changes** using the same safe allowlist.

![Team Sync page in dark mode after clicking Sync now, showing the status bar, clickable math changelog, missing local PDF fetch button, and Local vs. Upstream split panes](./images/sync-changelog.png)

Before committing anything locally, `autocrank sync` fetches upstream to confirm connectivity. Disjoint keys in `conventions.toml`, `library/index.toml`, `sources.toml`, and `spools.toml` merge cleanly in three ways, and `.evidence/` receipts merge conservatively so `FAIL > GAP > ABSTAIN > PASS` verdicts and append-only histories are never overwritten by weaker runs.

After syncing, `/sync` prints a clickable math changelog covering added or removed cards, newly `STALE` cards needing re-checks, state upgrades, new notation, auto-hydrated papers, and missing private PDFs with a copyable fetch command. Secret and lock guards prevent staging `.env*`, `drivers.toml`, `*.key`, raw PDFs outside `threads/*/notes/`, or files over 5 MB, and block pushes on parse errors, conflict markers, cycles, dangling references, or newly broken statement locks (pre-existing remote broken locks warn without deadlocking unrelated collaborators).

## Handling a proof conflict

When two people edit the same lines of a card or redefine the same convention key differently, `autocrank sync` pauses without pushing and displays a red dot on the **Sync** tab.

![Conflict resolution view on /sync showing the red Sync status dot, Finish sync and push and Cancel sync actions, and full-bleed side-by-side Yours vs Theirs raw LaTeX diff with differing lines highlighted](./images/sync-conflict.png)

You can resolve a conflict in three ways:

1. In the browser (`/sync`), compare **Yours (local)** against **Theirs (origin/main)** side by side, click **Keep mine** or **Keep theirs** on each conflicted file, and click **Finish sync & push** (or **Cancel sync** to unwind cleanly).
2. In your coding agent, ask the agent to reconcile the conflicting proof lines on disk, then click **Finish sync & push** or run `autocrank sync`.
3. From the terminal:
   ```bash
   autocrank sync --resolve threads/cocycles/cards/transfer-twist-commutation.md --keep mine
   autocrank sync          # finishes merge and pushes
   autocrank sync --abort  # cancels cleanly and restores local edits
   ```

Putting independent tracks in separate `threads/<topic>/` directories, using per-person scratch files under `notes/`, and locking settled theorem statements before handing work out keeps conflicts rare.

## Sharing private PDFs and spools

`autocrank source fetch` downloads arXiv papers and public PDF URLs automatically, and lists any missing unpublished PDFs along with their SHA-256 digests.

When a teammate shares a folder of unpublished PDFs, avoid renaming files into `library/blobs/` by hand. Instead run:

```bash
autocrank source fetch --from ~/Downloads/team-pdfs
```

`autocrank` matches every missing PDF by exact SHA-256 hash regardless of filename and rebuilds the offline text index. To replace a private PDF explicitly with a newer revision, run human-only `autocrank source attach <id> ./updated.pdf --force`.

Private `.spool` packs can be bundled with `autocrank spool bundle --out ./spools-bundle` and hydrated on another machine via `autocrank spool fetch --from ./spools-bundle`.

## CI, static HTML bundles, and read-only hosting

See [Hosting, static export, and CI reference](./ref-hosting.md) for a GitHub Actions PR workflow (`autocrank check` plus a static Board artifact), offline static HTML and Gerby exports, hosting privacy caveats for unpublished work (GitHub Pages, Cloudflare Pages, and GitLab Pages), and running a hardened `--read-only` server behind Caddy or Tailscale.
