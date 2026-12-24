[Home](./index.md) · [Getting started](./getting-started.md) · [Cards & sources](./cards.md) · [Spools](./spools.md) · [Workflows](./workflows.md) · [Agents](./agents.md) · [Web app](./workbench.md) · [Sharing](./sharing.md) · [CLI reference](./cli-reference.md)

# The web app

Start the local web app with `autocrank serve` (default `http://127.0.0.1:8765`). It works completely offline: KaTeX, fonts, and icons are compiled into the binary.

## Card modal and view modes

Clicking any card from **Board**, **Lab**, **Manuscript**, **Library**, **Conventions**, or **Sync** opens the **Card** modal over your active view without losing your scroll position or graph camera. Direct `/t/{thread}/c/{card}` links redirect to `/t/{thread}/graph?card={card}` and open the modal automatically.

- **Left document column (Read & Edit):** renders the full card (`## Statement` / `## Definition` / `## Example` / `## Approach` + `## Obstruction`, `## Proof`, `## Notes`) with KaTeX using every macro from both workspace-root and thread `conventions.toml`, plus offline SVG commutative diagrams (`tikzcd`/`xymatrix`) with dynamic arrow widening. Use the **Compact / Expanded** toggle in the modal header (or press `Shift+E`) to switch between shorthand macros and their full `expanded_tex` expressions inline, or hover (and click to pin) any dotted shorthand symbol to inspect its 1-step and full expansions with breadcrumb drill-down. Resolves nLab-style `[[slug]]` wiki-links (`[[card]]`, `[[thread/card]]`, `[[slug|label]]`, `[[source#excerpt]]`) while skipping math spans like `$\mathbb{Z}_p[[T]]$`, and includes an inline PDF preview drawer when `pdf_file` or `proof_file` is bound.
- **Quick notes vs full card editing:** click **Edit note** for quick unhashed `## Notes` edits without touching the Merkle hash, or click **Edit card** for the structured editor (`Sections` + `Raw .md` toggle). The editor includes Markdown/TOML/KaTeX syntax highlighting, caret-anchored autocomplete (`[[card]]`, `[[source#slug]]`, `@spool/id` citations, `$@` local and spool symbol adoption, `\` convention/KaTeX macros with automatic `$...$` wrapping in prose and argument placeholders for parametric macros, `/` blocks), link and convention chip pickers with staged undo, explicit confirmation before saving hashed changes, and live 409 disk-conflict diff recovery.
- **Right companion column (`Preview`, `Audit`, `Diff`, `Referee`, `Lean`):** separated by a draggable divider (persisted across Read and Edit modes; double-click to reset).
  - **`Preview` (Edit mode):** live-rendered KaTeX preview of your draft statement, proof, notes, and unsaved wiki-links.
  - **`Audit`:** pins **Blockers** (with lead `GAP`/`FAIL`/precheck findings and action cues) beside driver-aware controls (**Run referee**, **Copy card context**, **Copy blind referee prompt**, inline **Lock statement** / **Unlock**). Below sit bound checks (with live streaming output, prior failure history, and Lean axiom/signature summaries), **Prerequisites** & **Dependents** DAG chips, cited **Sources** (with suspect and scan flags), linked **Conventions**, **Verify (human sign-off)** with finding-bound GAP waiver, manual verdict drawer, **Statement fidelity check** subform, and **Kind**, **Lifecycle**, and **Priority** selectors.
  - **`Diff`:** lazy-loaded Git diff against `HEAD` (or live draft-vs-disk conflict diff on HTTP 409), with an **Expand** toggle for wide reading.
  - **`Referee`:** full multi-pass referee reports (including `ABSTAIN`, attempt counts, `single-family`/`cross-family` coverage, and `unanchored quote` flags) plus **Get second opinion**.
  - **`Lean`:** side-by-side read-only Lean 4 source viewer with the card's bound declarations highlighted (shown whenever `lean_file` or a `formal_proof` check is attached).

![Card modal in Edit mode showing structured Sections fields, left-aligned link chip pickers, live KaTeX preview, and sticky save impact footer](./images/workbench-split-conventions.png)

### Navigation and shortcuts

- **In-modal DAG and excerpt traversal:** click any prerequisite, dependent card, wiki-link, or cited `SRC` excerpt inside the Card modal to walk cards and source excerpts in place; press `Alt+Left` (or click **Back**) to step back through your modal history, or click **Show on Board** (when opened from Lab, Library, or Manuscript) to focus the card on the Board.
- **Keyboard shortcuts:** `Cmd/Ctrl+Enter` or `Cmd/Ctrl+S` saves the active card, note, or excerpt form; `Escape` unwinds popovers, save confirmations, unlock prompts, and Edit mode cleanly before closing the modal (never dropping dirty drafts without confirmation).
- Click the monospace `thread/card` slug in the Card modal header to copy it to your clipboard.

### Live disk sync

While you work with an agent in another window, the browser polls `/api/version` every 2 seconds (watching `project.toml`, root `conventions.toml`, `threads/`, `library/`, `manuscripts/`, and `.evidence/`):

- If you have no unsaved edits in the browser, the page reloads automatically and restores your scroll position.
- If you are typing in the Card modal, Lab, or an inline drawer, or have a popover open, the app never clobbers your cursor; it defers the reload and shows a quiet **Reload** banner instead.

---

## Board and Project Map (`/graph`, `/graph/map`, and `/t/{thread}/graph`)

Open the **Board** tab to inspect a single thread (`/t/{thread}/graph`), active workspace threads (`/graph`), or the high-level **Project Map** (`/graph/map`) as a deterministic left-to-right layered DAG computed in pure Rust, working identically live and in static HTML exports.

- **Project Map (`/graph/map`) & thread lifecycle:** in multi-thread workspaces, switch to **Project Map** to see inter-thread dependency edges, boundary export counts, and active/settled/parked states at a glance. Click any thread node to open the bottom **Thread Inspector** drawer to inspect exports and imports, settle or park an active thread, or (human-only) reopen a settled thread. On `/graph`, collapse or filter individual thread swimlanes without losing your camera position.

![Multi-thread Board showing character-sums, spectral-gap, and random-walks swimlanes, red blocker edges, a pinned dependency chain of prerequisites and dependents, and the preview drawer with Run referee controls](./images/crank-board-workspace.png)

What makes the Board practical for auditing real projects:

- **Strict topological flow & thread swimlanes:** roots and definitions sit on the left; dependent lemmas and theorems flow left-to-right by longest-path depth with 3-pass barycenter crossing reduction. In **Active threads** mode, each thread gets its own horizontal swimlane ordered topologically from foundational threads at the top to dependent threads below; cross-thread dependencies appear as dashed edges (and as external portal cards in single-thread mode).
- **Semantic edge colors:** red edges appear **only** on real blockers (`Falsified`, `Referee gap`, `Cycle`, broken statement lock, failed check, broken link, or suspect sources). Cyan/green edges mean verified or clean, violet/amber mean stale, waiting on prerequisites, or waiting on source verification, and muted slate means untested.
- **Pinned dependency chains and preview drawer:** clicking any card pins its exact transitive **prerequisites** and **dependents**, dimming unrelated nodes and loading the card into the **Audit Inspector** footer and full-width KaTeX preview drawer (open by default; toggle with `Space` or the footer chevron; click empty canvas or press `Escape` to unpin). From there you can click **Run referee** in place (lighting up a live progress bar on the card via `/api/referee-status`) or **Open card →** to open the **Card** modal (also triggered by double-click, `Enter`, or the card's `↗` icon). Open the **Cards (N)** drawer on the top left to filter by status, toggle **Show archived**, or create a new card inline.
- **Frontier (`F`), Sources (`S`), Dead ends (`D`), and Jump to card (`/`):** press `F` to highlight your `autocrank next` unblocked leaves without moving the camera; press `S` to reveal the left Library source column (with scrollable 5-card stacks and live-updating arrows for multi-excerpt papers); press `D` to reveal nested `DEAD` cards tucked under the claims they attacked (with thread-wide dead ends in a bottom-left tray); press `/` to jump to any card by slug or title; press `0` to `Fit`.
- **Board Cook & single-card Cook:** click **Cook (N)** in the top-right toolbar (or **Cook card** in the bottom inspector on any cookable claim) to run bounded prove-and-referee passes in isolated Git worktrees with configurable max steps, per-step timeout, concurrency, and cross-family second opinions. Non-frontier claims display an explicit `DEPS` and staleness warning, and overlapping prerequisite/dependent pairs in the same run are blocked. When a worker alters a card's statement, kind, linked conventions, sources, excerpts, bound checks, or helper files, or returns `ABSTAIN`, `autocrank` holds that branch in **Review** or **Abstained** rather than auto-landing. The Cook logs drawer lists every drift reason, shows the branch diff, offers an opt-in **Check statement fidelity** button against the base commit, and lets you click **Land branch** or **Discard branch**.

Even at 56 cards and 72 dependencies across 5 interacting research threads, the Rust layout engine renders `/graph` in ~13 ms with full-board fit and instant dependency-chain/frontier filtering:

![56-card, 5-thread Board stress test showing topological swimlanes across five interacting threads](./images/crank-board-stress.png)

---

## Lab (`/t/{thread}/notes`)

Open the **Lab** tab to work through rough ideas, exploration trails, interactive plots, and computational scripts under `threads/<thread>/notes/` without touching card Merkle hashes or cluttering the Board.

![Lab in dark mode showing the left trails rail, document spine with KaTeX math and an embedded offline interactive figure, staged Crystallize banner, and side panel controls](./images/research-lab.png)

- **Left rail (Inbox, trails, docs, and drafts):** keeps `Scratchpad` (`scratch.md`, with a quick-jot input) at the top, followed by `Active trails` (`explore-*.md` with `?N` open-question badges and clickable `active / succeeded / pruned` status cycling), folded `Completed / Pruned` trails, `Thread docs` (`charter.md`, `triage-*.md`), and `.tex`/`.typ` `Drafts` with split PDF compile and preview (plus a **Macros** button to insert an opt-in `_autocrank_macros.tex` / `_autocrank_macros.typ` include refreshed automatically on compile). Click **+ Trail** (or **Turn into trail** from `Scratchpad`) to spin a rough idea into a structured trail.
- **Document spine and unified rich editor:** Markdown trails open in **Read** mode below `1720px` and **Split** mode on ultrawide monitors (`Auto`, configurable in **Settings -> Default editor layout**), with **Read / Split / Raw** toggles and per-heading inline section editing directly from Read mode. The editor shares syntax highlighting (Markdown, TOML frontmatter, KaTeX, LaTeX, and Typst), caret-anchored autocomplete (`[[` wiki-links, `@` spool references, `$@` spool symbols, `\` convention/KaTeX macros, `/` block inserts), a quick insert toolbar (`[[ Link`, `@ Spool`, `\ Macro`, `/ Block`, `$$ Math`, `? Question`), a **Raw TOML** frontmatter toggle, and a live KaTeX error jump bar.
- **Side panel (`Outline`, `Figures`, `Scripts`, `Links`, toggle with `]`):**
  - **`Figures`:** upload static `.png`/`.svg` images or self-contained offline `.html` interactive plots into `notes/figures/`. HTML figures render in CSP-sandboxed iframes (blocking all network traffic) and track revision history.
  - **`Scripts`:** inspect and run `.py`, `.sage`, `.gp`, and `.sh` probe scripts under `notes/scripts/` directly from the browser with live streaming output, **Stop** cancellation, a stripped non-secret environment, and offline OS process sandboxing (`bwrap` on Linux, Seatbelt on macOS, mounting the workspace read-only while isolating writes to `notes/figures/` and scratch space). Configure extra readable/writable folders, network access, or fallback behavior on machines without OS sandboxing in **Settings -> Sandbox**.
  - **`Links`:** lists every card, dead end, and `SRC` excerpt referenced in the active note; clicking opens the Card modal or Excerpt modal in place.
- **Context export & atomic Crystallize:** use **Copy context** to copy the full context (conventions, referenced cards, dead ends), open `[?]` questions, a short file-anchored brief, or the relative file path for your coding agent. Promote a single finding with **+ Card**, or review staged multi-card crystallize plans (`autocrank crystallize stage|preview|apply`) inside the Lab Crystallize review modal, which shows per-row diffs, blockers (`LOCKED`, settled threads, cycles), and every transitive dependent marked stale before writing atomically into `cards/` and `checks/`.

---

## Conventions (`/t/{thread}/ledger`)

Clicking a linked convention chip inside the **Card** modal opens its full definition on the **Conventions** page, and adding or removing conventions in the card editor asks for confirmation before changing the card's Merkle hash.

The **Conventions** tab (`/t/{thread}/ledger`) presents a full-bleed two-pane notation index alongside workspace and thread **Standing setup** (standing assumptions and typed defaults hashed into every card in scope):

- **Left index:** search symbols, keys, definitions, source mappings, and macros (`/`), filter by **All**, **Overrides**, **Unused**, **KaTeX macros**, **Flagged SRC**, any individual Library paper, or **By spool** for adopted spool macros. Switch between **By scope** (thread vs shared workspace `conventions.toml`) and **By source** views, inspect active assumption or macro collisions in **Conflicts** (with inline `Adopt as \<alias>` actions for spool symbols), and click **+ New convention** or **Edit setup** to update symbols or standing setup.
- **Right inspector (`Details`, `Edit`, `Macros`, `Setup`, `Conflicts`):** inspect rendered KaTeX (compact and `expanded_tex` forms, plus transitive macro dependencies and reverse macro usage), shadowed shared definitions, clickable **Used by** cards and excerpts, KaTeX macro expansions (with syntax-highlighted TeX editing and live compact vs expanded preview), standing assumptions and defaults (`Setup`), and inline **Copy TeX**, **Copy key**, **Copy `\cmd`**, **Promote to shared**, **Revert override**, or **Delete** controls.

![Two-pane Conventions view showing By scope and By paper toggles, filter controls, and Details, Edit, and Macros inspector on the right](./images/conventions-ledger.png)

## Library (`Sources`, `Excerpts`, `Verify`, and `Spools`)

Open the **Library** tab to manage papers, excerpts, and mounted reference packs across four views:

- **Sources:** browse all registered sources (arXiv IDs, DOIs, `.bib` files, `stacks:<TAG>`, `kerodon:<TAG>`, `mathlib:<Decl>`, manual citations, direct PDF URLs, local PDFs, and Markdown transcripts) in a multi-column **Cards** grid or **Table** view grouped into **Needs attention**, **Active threads**, and **Reference shelf**. Click a row to inspect excerpts in the side preview rail, click **PDF** for an inline Quick-View PDF modal, filter by thread, document state, or kind, or select multiple sources to open in **Excerpts** or copy BibTeX in bulk.
- **Excerpts:** inspect one paper's excerpts beside its synced light-paper PDF (with an optional dark-paper toggle and **Hi-res** render mode) or attached Markdown transcript. Navigate between open papers and theorem outlines in the collapsible left rail, expand the paper-to-workspace **Notation** table (with a direct link to **Conventions -> By source**), peek prerequisite excerpts inline, and double-click an excerpt header or note body for inline editing (using the shared syntax-highlighted Markdown/KaTeX editor with caret autocomplete, live display-math preview, and a conventions checklist).
- **Verify:** work through unverified excerpts grouped by source with a synced page viewer on the right, side-by-side arXiv `.tex` diffs, suspect and missing-PDF safety gates, and an atomic pre-commit sign-off modal. Excerpt verification, suspect resolution, and import scan flag dismissal stay human-only.
- **Spools:** mount read-only `.spool` reference packs (such as the Stacks Project or packed settled threads) from **Cached on this machine**, file drag-and-drop, local path, `sha256:<hex>`, or HTTPS URL, search tens of thousands of items instantly by keyword, kind, chapter, or `Cited in workspace`, read statements with offline SVG commutative diagrams (`xymatrix`/`tikzcd`), open inline peeks on internal cross-references, inspect standing setup and symbol conflicts against the active thread, adopt spool macros into `conventions.toml`, or fork any item into an editable Thread card. See [Spools](./spools.md).

![Library Verify view showing the per-paper verification queue on the left, a suspect excerpt notice with Audit as claim and Resolve flag actions in the center, and the synced source PDF page on the right](./images/library-verifier.png)

![Library Spools view showing mounted pack search and filters, rendered KaTeX with an offline commutative diagram, standing setup, and symbol adoption controls](./images/library-spools.png)

## Manuscript editor (`/manuscript`)

Open the **Manuscript** tab to assemble verified cards from any thread into a compilable LaTeX (`paper.tex`) or Typst (`paper.typ`) paper under `manuscripts/<slug>/`, without copying proofs by hand or cluttering active scratch notes.

![Manuscript editor showing Focus section mode, dependency brackets, Lemma 3.1 with an inline missing-prerequisite card, and a floating reference pin](./images/manuscript-editor.png)

- **Full-bleed paper canvas:** write on a single page-width layout sized to the configured LaTeX or Typst text width (with overfull display-math markers) and no permanent sidebars. Drag either edge of the paper column freely (or click **Width** to cycle `Page`, `Wide`, and `Full`; double-click an edge to reset). Switch between **Focus section** (expanding the active section while keeping other sections collapsed) and **All sections**, toggle **Indent §** for nested subsections (promote or demote focused headings with `Alt+Shift+ArrowLeft` / `Alt+Shift+ArrowRight`), toggle **Focus dim** to soften items outside the active dependency chain, press `/` to jump to any section, card, or label, and use multi-step **Undo / Redo** (`Ctrl+Z` / `Ctrl+Shift+Z`) backed by server snapshots across structural, prose, and LaTeX edits.
- **Dependency brackets, Missing cards, and floating Pins:** SVG brackets in the left gutter connect each card to its prerequisites and flag forward references with clickable `↑ Fix` buttons. Open **Missing cards** to project missing prerequisites or unplaced thread cards directly into the draft and place a card (or all of its missing prerequisites) in one click. Click any `USES` chip or **Pin** button to float reference definitions and lemmas along the right margin with zero canvas shift; drag the pin pane's left border to resize it (double-click to reset) while the canvas clears it automatically.
- **Calm reading and inline LaTeX editing:** unfocused cards read like clean typeset prose. Clicking a card locks its vertical position and opens framed controls for moving (drag-and-drop or click-to-move), **Proof** placement (`Included`, `Sketch`, `Defer to §A`, `Omit`), inline card-sync conflict resolution, slot fidelity and proof audit badges, and **Edit LaTeX** (with syntax-highlighted TeX/Typst editing, caret autocomplete, `REFS:` insertion chips, live symbol checks, and an opt-in side-by-side **Split preview**). Open **Section TeX** to edit every fenced block in a section atomically, or switch to **Raw TeX** for whole-file editing guarded by a confirmation modal that leaves `threads/` cards and Merkle hashes untouched.
- **Split PDF with Follow selection:** click **Split PDF** to preview `paper.pdf` beside the manuscript with smooth PDF updates. With **Follow selection** enabled, clicking any card or collapsed section jumps the PDF directly to its compiled destination or page from `paper.aux`.
- **Formatting cascade and Gates drawer:** configure default paper styling globally (`~/.config/autocrank/manuscript.toml`), per project (`project.toml`), or per paper (`Format` modal). Citations in prose resolve both Library papers and mounted spools (`spools.toml`), generating `references.bib` automatically. Open the slide-over **Gates** drawer (`Checks`, `Manuscript audit`, `Export`; press `Escape` to close and restore focus) for bulk card sync, offline `manuscript precheck` blockers and warnings, standalone blind **Manuscript audit** runs (`manuscript verify`, gated by the configurable character cap), local PDF compilation, and one-way **Gerby / Stacks export** (`chapters/*.tex` + append-only 4-character `tags/tags`).

## Team Sync (`/sync`)

Open the **Sync** tab (omitted in `--read-only` mode and static exports) to commit local changes in local-only repositories (**Commit local changes** when no `origin` remote is configured), compare local edits against incoming collaborator commits, verify Git SSH/HTTPS auth via **Check upstream** (auto-checked periodically on open), auto-merge TOML registries and `.evidence/` receipts, read the clickable math changelog, and push without raw Git commands. A subtle dot next to **Sync** turns amber/violet when cached remote refs are behind upstream and red during a merge conflict, where `/sync` shows a full-bleed **Yours** vs. **Theirs** diff with differing lines highlighted (using context-windowed hunks with 1-based line numbers for files over 140 lines) and adapts its completion action to **Finish Sync & Push**, **Finish pull**, or **Finish merge** depending on the active remote and pull mode. See the illustrated walkthrough in [Team workflow & sharing](./sharing.md#3-daily-team-workflow-with-autocrank-sync).

## Stats & Sharing (`/stats`)

Click **Stats** next to **Settings** in the top-right corner (`/stats`, local mode only) to open a clean, screenshot-ready snapshot of workspace progress and token usage with zero local filesystem paths:

- **Scope & detail toggles:** switch between **All threads** and **This thread**, and between **Summary** (compact screenshot frame) and **Detailed** (full verification rigor, per-thread rollup, task latency percentiles `p50`/`p95`, referee verdict/retry signal, top card hotspots, and daily activity).
- **Verification progress:** live active cards, verified rate (with flagged pass counts broken out), open referee gaps, falsified/broken locks, pending queue, passing checks, and a segmented progress bar.
- **Driver & token ledger:** raw token totals (`Input`, `Cache write`, `Cache read` with `% of prompt`, `Output`), run/request counts, `p50`/average wall time, and a per-`(Task, Model, Effort)` breakdown from gitignored `.ledger/runs/`, plus a collapsible **Recent runs** log below the share frame.
- **One-click copy:** **Copy Markdown** and **Copy JSON** always include the full advanced breakdown (check counts by `formal_proof` / `falsification` / `sanity`, multi-pass referee depth, waived gaps, conventions/dead-ends/library provenance, latency percentiles, and per-card hotspots) ready for GitHub, Discord, or notes. Directly below the share card sits the hairline **Audit report** bar with **Copy Audit Markdown** and **Copy Audit JSON** (matching `autocrank audit`).

![Stats pane in dark mode showing All threads vs This thread scope toggle, Summary vs Detailed toggle, Copy Markdown and Copy JSON buttons, verification progress counts, per-model token ledger breakdown, and the Audit report bar](./images/stats-share.png)

## Settings & Themes (`/settings`)

Click **Settings** in the top-right corner to open the floating Settings dialog over your current view (with live `/` search across every section and `/settings` kept as a direct full-page route):

- **Preferences (`Global` vs `This repo`, instant-apply):** two-tier local overrides stored outside the repository in `~/.config/autocrank/settings.toml` and `~/.config/autocrank/repos/<repo-key>/local.toml` (never committed to Git). When viewing **Global** scope, any setting shadowed by the per-repo config displays a clickable `Overridden in this repo` link that switches directly to **This repo** scope.
  - **Appearance & Layout:** theme (`Default`, `Hydrogen Balmer`, or `Custom (Hex)`), color scheme (`System`, `Dark`, `Light`), **Default editor layout** (`Auto` opens Read/Preview below `1720px` and Split on ultrawide monitors in Lab, or pin `Preview` / `Split`), preview text width (`Standard 76ch`, `Wide 104ch`, `Full width`), runner model labels, source stack grouping, and Board inline KaTeX preview default. Visual and sizing changes update the live workspace behind the dialog immediately and save automatically.
  - **Drivers & Sync:** default dev and blind-referee drivers, default reasoning effort (`Low`, `Medium`, `High`, `Max`), whole-manuscript audit character cap (`0` = unlimited, default `700k`, displaying an active notice when overridden by `AUTOCRANK_MANUSCRIPT_CHAR_CAP`), unattended Cook worker permissions (off by default; see [CLI permissions](./agents.md#cli-permissions-what-each-mode-needs-and-how-to-manage-them)), sync upstream auto-check interval, and configured drivers (stored in `~/.config/autocrank/drivers.toml` or per-repo `~/.config/autocrank/repos/<repo-key>/drivers.toml`, with inline **Edit** and **Remove** controls plus optional `model_family` overrides for cross-family referee tracking).
  - **Sandbox:** master **Sandbox protection** toggle (`On` / `Off`), **Extra readable folders** outside the repository, and a collapsed **Advanced: per-tool rules & fallback** section for per-surface rules (`Lab scripts`, `PDF & manuscript builds`, `Verification checks`, `PDF import tools`), **Extra writable folders**, and fallback behavior when OS sandboxing is unavailable.
- **Repository (Git-tracked, explicit save):**
  - **Workspace (`project.toml`):** project name, description, fallback theme, fallback dev/referee drivers and effort levels, fallback manuscript audit character cap, PDF compiler command, global and project manuscript formatting defaults, and check runners (custom committed commands require one-time local approval via `autocrank trust approve`, or are recorded automatically when you edit and save them here).
  - **Active thread (`thread.toml`):** thread title, research question, and verification mode.
- **System (`Environment`):** read-only diagnostics of detected CLIs, math runners, PDF tools, host OS sandbox status (`Linux bubblewrap` / `macOS Seatbelt` / `Unavailable`), and `flake.nix` tool keys.

![Floating Settings dialog open over the dark Board showing live search, Global vs This repo scope toggle, Appearance & Layout instant-apply controls, and Repository and System sidebar groups](./images/settings-local.png)

![Settings Sandbox panel showing the master OS sandbox toggle, extra readable folders, and per-tool sandbox controls](./images/settings-sandbox.png)

`autocrank` ships with two built-in themes plus a custom hex palette, all supporting `System`, `Dark`, and `Light` color schemes:

- **`Default`:** neutral slate and paper tones.
- **`Balmer`:** high-contrast dark/light palette built around the four visible Hydrogen Balmer emission lines (`H-α 656.3nm #ff0000`, `H-β 486.1nm #00efff`, `H-γ 434.1nm #2800ff`, `H-δ 410.1nm #7d00db`), with a `2px` diffraction hairline across the top edge.
- **`Custom (Hex)`:** separate dark and light palettes for primary, secondary, and semantic accent hex codes in `/settings`, with live WCAG AA (`4.5:1`) contrast warnings.

![Card modal in Balmer light mode showing KaTeX preview, Audit companion pane, Lean 4 and Python checks, and high-contrast blue, cyan, and violet spectral accents](./images/workbench-balmer-light.png)
