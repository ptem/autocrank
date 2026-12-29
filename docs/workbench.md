# The web app

Start the local web app with `autocrank serve` (`http://127.0.0.1:8765`). KaTeX, fonts, and icons are bundled into the binary so every view works offline.

While you pair with a coding agent in another window, the app polls `/api/version` every 2 seconds. Clean pages reload automatically while keeping your scroll position; pages with unsaved browser edits leave your cursor untouched and show a quiet **Reload** banner instead.

## Three core views

### Board and Project Map

The **Board** lays out your dependency graph left-to-right from roots and definitions to downstream theorems, working identically live and in static HTML exports. You can switch between a single thread, **Active threads** (topological swimlanes with dashed cross-thread edges), and **Project Map** (inter-thread dependencies plus settle, park, and human-only reopen controls).

![Multi-thread Board showing character-sums, spectral-gap, and random-walks swimlanes, red blocker edges, pinned prerequisites and dependents, and rendered KaTeX in the preview drawer](./images/crank-board-workspace.png)

| Action | Control / shortcut |
| --- | --- |
| Pin a card's prerequisites and dependents + open preview | Click card (`Escape` or click canvas to clear) |
| Toggle bottom KaTeX preview drawer | `Space` or footer chevron |
| Open the full Card modal | Double-click, `Enter`, `Open card →`, or corner `↗` |
| Highlight unblocked Frontier / Sources / Dead ends | `F` / `S` / `D` |
| Jump to card / Fit full Board | `/` / `0` |
| Filter cards, show archived, or create a card | **Cards (N)** drawer (top left) |
| Run unattended batch proofs in isolated git worktrees | **Cook (N)** toolbar button or **Cook card** in footer |

Red edges appear only on real blockers (`FAIL`, `GAP`, `CYCLE`, `LOCK!`, failed check, broken link, or `SUSP` source).

### Card modal

Clicking any card from **Board**, **Lab**, **Manuscript**, **Library**, **Conventions**, or **Sync** opens the **Card** modal over your active view without losing scroll position or camera zoom.

The left column handles reading and editing, rendering KaTeX math, offline SVG commutative diagrams (`tikzcd`/`xymatrix`), and `[[slug]]` wiki-links. You can toggle **Compact / Expanded** (`Shift+E`) or hover a dotted shorthand symbol to inspect full `expanded_tex` definitions. Click **Edit note** for quick unhashed `## Notes` edits, or **Edit card** for the structured editor with autocomplete (`[[`, `@`, `$@`, `\`, `/`), link chip pickers, and disk-conflict diff recovery.

The right column (resized by a draggable divider) switches between **Audit** (blockers, referee and context buttons, **Check scripts**, DAG chips, cited sources, conventions, human sign-off, fidelity check, and kind/lifecycle/priority), **Preview** (live draft math in Edit mode), **Diff** (git diff against `HEAD`, widened automatically to 560px), **Referee** (full multi-pass reports and **Get second opinion**), and **Lean** (read-only Lean 4 viewer with bound declarations highlighted).

![Card modal in Edit mode showing structured section fields, link chip pickers, live KaTeX preview, and save impact footer](./images/workbench-split-conventions.png)

Clicking any prerequisite, dependent, wiki-link, or excerpt inside the modal walks the graph in place (`Alt+Left` steps back, `Cmd/Ctrl+S` or `Cmd/Ctrl+Enter` saves, and `Escape` unwinds popovers and Edit mode safely).

### Library (`Sources`, `Excerpts`, `Verify`, `Spools`)

**Sources** lists registered papers, DOIs, books, PDFs, and transcripts in **Cards** or **Table** view, with Quick-View PDF modals and bulk BibTeX copy. **Excerpts** shows one paper's excerpts beside its synced PDF viewer (light or dark paper, plus **Hi-res** mode) or attached transcript, with inline notation tables and double-click editing.

**Verify** groups unverified excerpts by paper beside their source pages, arXiv `.tex` diffs, and suspect gates, letting you commit human verifications in one atomic sign-off dialog. **Spools** mounts read-only `.spool` reference packs (from local cache, file drop, path, or URL), searches tens of thousands of items in milliseconds, renders offline commutative diagrams, opens inline peeks for internal links, adopts macros into `conventions.toml`, and forks items into editable Thread cards.

![Library Verify view showing the per-paper queue on the left, a suspect excerpt notice in the center, and the synced PDF page on the right](./images/library-verifier.png)

## Supporting workspaces

### Lab (`/t/{thread}/notes`)

**Lab** holds scratchpads (`scratch.md`), exploration trails (`explore-*.md`), research charters, offline figures (`notes/figures/`, including CSP-sandboxed `.html` plots), probe scripts (`notes/scripts/`), and standalone `.tex` or `.typ` drafts outside card hashes.

![Lab in dark mode showing the left trails rail, KaTeX document with an embedded offline plot, staged Crystallize banner, and side panel](./images/research-lab.png)

Trails open in **Read** mode below `1720px` and **Split** mode on ultrawide monitors (configurable in **Settings**). The collapsible right panel (`]`) holds **Outline**, **Figures**, **Scripts** (runs `.py`, `.sage`, `.gp`, and `.sh` inside an offline OS sandbox with live streaming output), and **Links**. Findings can be promoted individually with **+ Card**, or reviewed as multi-card `autocrank crystallize` plans with full diffs before writing to `cards/`.

### Conventions (`/t/{thread}/ledger`)

**Conventions** provides a two-pane index of workspace and thread notation alongside **Standing setup** (standing assumptions and typed defaults hashed into cards in scope). You can search with `/`, switch between **By scope** and **By source**, inspect macro conflicts, preview compact versus expanded KaTeX, and promote, override, or revert symbols in place.

### Manuscript editor (`/manuscript`)

The **Manuscript** tab assembles verified cards from any thread into a compilable LaTeX (`paper.tex`) or Typst (`paper.typ`) draft under `manuscripts/<slug>/`.

![Manuscript editor showing Focus section mode, dependency brackets, an inline missing-prerequisite card, and a floating reference pin](./images/manuscript-editor.png)

The canvas matches your paper geometry and supports **Focus section** versus **All sections**, nested section folding, `/` jump-to-card, and server-backed **Undo / Redo** (`Ctrl+Z` / `Ctrl+Shift+Z`). Left-gutter SVG brackets flag out-of-order prerequisites with `↑ Fix`, **Missing cards** inserts unplaced prerequisites in one click, and **Pin** floats definitions or lemmas along the right margin without shifting body text.

Clicking any card lets you change its proof mode (`Included`, `Sketch`, `Defer`, `Omit`), resolve sync updates, or edit fenced LaTeX or Typst without altering `threads/` hashes. **Split PDF** with **Follow selection** tracks `paper.pdf` beside your draft, and the **Gates** drawer runs bulk sync, `precheck`, blind manuscript audits, PDF builds, and Gerby export.

### Sync, Stats, and Settings

**Sync** (`/sync`) commits local changes, compares local edits against incoming collaborator commits, shows a clickable math changelog, and resolves merge conflicts side by side (see [Sharing and sync](./sharing.md)).

**Stats** (`/stats`) summarizes verified card rates, raw local token counts from `.ledger/runs/`, and latency percentiles, with one-click Markdown or JSON export for Stats and `autocrank audit`.

**Settings** opens a searchable floating dialog (`/`) splitting machine-local **Global** and **This repo** preferences (appearance, Read/Split defaults, drivers, Cook worker opt-in, and OS sandbox rules) from git-tracked `project.toml` and `thread.toml` settings. Appearance includes **Default**, **Hydrogen Balmer**, and **Custom (Hex)** themes (with live WCAG AA contrast warnings) across System, Dark, and Light modes.

![Stats pane in dark mode showing scope and detail toggles, verification counts, per-model token ledger breakdown, and Audit report copy bar](./images/stats-share.png)

![Card modal in Balmer light mode showing rendered KaTeX, Audit pane, passing Lean 4 and Python checks, and high-contrast spectral accents](./images/workbench-balmer-light.png)
