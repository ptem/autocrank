[Home](./index.md) · [Getting started](./getting-started.md) · [Cards & sources](./cards.md) · [Workflows](./workflows.md) · [Agents](./agents.md) · [Workbench](./workbench.md) · [Sharing](./sharing.md) · [CLI reference](./cli-reference.md)

# The web workbench

Start the local workbench with `autocrank serve` (default `http://127.0.0.1:8765`). It works completely offline: KaTeX, fonts, and icons are compiled into the binary.

## Card Studio modal and view modes

Clicking any card from **Board**, **Lab**, **Manuscript**, **Library**, **Conventions**, or **Sync** opens the **Card Studio** modal over your active view without losing your scroll position or graph camera (direct `/t/{thread}/c/{card}` links redirect to `/t/{thread}/graph?card={card}` and open Card Studio automatically):

- **Left document column (Read & Edit):** renders the full card (`## Statement` / `## Definition` / `## Example` / `## Approach` + `## Obstruction`, `## Proof`, `## Notes`) with KaTeX using every macro from both workspace-root and thread `conventions.toml`, resolves nLab-style `[[slug]]` wiki-links (`[[card]]`, `[[thread/card]]`, `[[slug|label]]`, `[[source#excerpt]]`) while skipping math spans like `$\mathbb{Z}_p[[T]]$`, and includes an inline PDF preview drawer when `pdf_file` or `proof_file` is bound. Click **Edit note** for quick unhashed `## Notes` edits without touching the Merkle hash, or click **Edit card** for the full structured editor (`Sections` + `Raw .md` toggle, strict-metric Markdown/TOML/KaTeX backdrop syntax highlighting, caret-anchored autocomplete for `[[card]]`/`[[source#slug]]`, `\` macros, and `/` blocks, left-aligned `+` premise/source/convention chip rows with staged undo, explicit confirmation before saving any hashed change, and live 409 disk-conflict diff recovery).
- **Right companion column (`Preview`, `Audit`, `Diff`, `Referee`, `Lean`):** separated by a draggable vertical sash (persisted across Read and Edit modes; double-click to reset).
  - **`Preview` (Edit mode):** live-rendered KaTeX preview of your draft statement, proof, notes, and unsaved wiki-links.
  - **`Audit`:** pins **Blockers** (with extracted lead `GAP`/`FAIL`/pre-check findings and action cues) and driver-aware controls (**Run referee**, **Copy card context**, **Copy blind referee prompt**, inline **Lock statement** / **Unlock**), bound checks (with live streaming output, prior failure history, and Lean axiom/signature summaries), upstream **Premises** & **Used by** DAG chips, cited **Sources** (with suspect and scan flags), linked **Conventions**, **Verify (human sign-off)** with finding-bound GAP waiver, manual verdict drawer, **Statement fidelity check** subform, and **Kind**, **Lifecycle**, and **Priority** selectors.
  - **`Diff`:** lazy-loaded Git diff against `HEAD` (or live draft-vs-disk conflict diff on HTTP 409), with an **Expand** toggle for wide reading.
  - **`Referee`:** full multi-pass referee reports (including `ABSTAIN`, attempt counts, `single-family`/`cross-family` coverage, and `unanchored quote` flags) plus **Get second opinion**.
  - **`Lean`:** side-by-side read-only Lean 4 source viewer with the card's bound declarations highlighted (shown whenever `lean_file` or a `formal_proof` check is attached).

![Card Studio modal in Edit mode showing structured Sections fields, left-aligned link chip pickers, live KaTeX preview, and sticky save impact footer](./images/workbench-split-conventions.png)

### Navigation and shortcuts

- **In-modal DAG and excerpt traversal:** click any premise, downstream card, wiki-link, or cited `SRC` excerpt inside Card Studio to walk cards and source excerpts in place; press `Alt+Left` (or click **Back**) to step back through your modal history, or click **Show on Board** (when opened from Lab, Library, or Manuscript) to focus the card on the Crank Board.
- **Keyboard shortcuts:** `Cmd/Ctrl+Enter` or `Cmd/Ctrl+S` saves the active card, note, or excerpt form; `Escape` unwinds popovers, save confirmations, unlock prompts, and Edit mode cleanly before closing the modal (never dropping dirty drafts without confirmation).
- Click the monospace `thread/card` slug in the Card Studio header to copy it to your clipboard.

### Live disk sync

While you work with an agent in another window, the browser polls `/api/version` every 2 seconds (watching `project.toml`, root `conventions.toml`, `threads/`, `library/`, `manuscripts/`, and `.evidence/`):

- If you have no unsaved edits in the browser, the page reloads automatically and restores your scroll position.
- If you are typing in Card Studio, Lab, or an inline drawer, or have a popover open, the workbench never clobbers your cursor; it defers the reload and shows a quiet **Reload** banner instead.

---

## Crank Board and Project Map (`/graph`, `/graph/map`, and `/t/{thread}/graph`)

Open the **Board** tab to inspect a single thread (`/t/{thread}/graph`), active workspace threads (`/graph`), or the high-level **Project Map** (`/graph/map`) as a deterministic left-to-right layered DAG computed in pure Rust with zero force-directed physics hairballs, working identically live and in static HTML exports.

- **Project Map (`/graph/map`) & thread lifecycle:** in multi-thread workspaces, switch to **Project Map** to see inter-thread dependency edges, boundary export counts, and active/settled/parked states at a glance. Click any thread node to open the bottom **Thread Inspector** drawer to inspect exports and imports, settle or park an active thread, or (human-only) reopen a settled thread. On `/graph`, collapse or filter individual thread swimlanes without losing your camera position.

![Multi-thread Crank Board showing character-sums, spectral-gap, and random-walks swimlanes, red blocker strings, a pinned dependency chain of prerequisites and dependents, and the preview drawer with Run referee controls](./images/crank-board-workspace.png)

What makes the Crank Board practical for auditing real projects:

- **Strict topological flow & thread swimlanes:** roots and definitions sit on the left; dependent lemmas and theorems flow left-to-right by longest-path depth with 3-pass barycenter crossing reduction. In **Active threads** mode, each thread gets its own horizontal swimlane ordered topologically from foundational threads at the top to downstream threads below; cross-thread dependencies appear as dashed wires (and as external portal cards in single-thread mode).
- **Semantic string colors:** red strings appear **only** on real blockers (`Falsified`, `Referee gap`, `Cycle`, broken statement lock, failed check, broken link, or suspect sources). Cyan/green wires mean verified/clean, violet/amber mean stale, waiting on upstream deps, or waiting on source verification, and muted slate means untested.
- **Pinned cones, Card Studio modal, and inline KaTeX preview drawer:** clicking any card pins its exact transitive **Upstream** premises and **Downstream blast radius**, dimming unrelated nodes and populating the **Audit Inspector** footer and full-width KaTeX preview drawer (open by default; toggle with `Space` or the centered chevron in the footer bar; click empty canvas or press `Escape` to unpin) with blocker summary, **Run referee** (dispatched in-place without leaving the board, lighting up a live top-rule sweep on the card via `/api/referee-status`), and **Open card →** (which opens the full **Card Studio** modal in place, as do double-clicking a card, pressing `Enter`, or clicking a card's top-right `↗` icon). Open the **Cards (N)** drawer on the top left to filter by status, toggle **Show archived**, or create a new card inline.
- **Frontier (`F`), Sources (`S`), Dead ends (`D`), and Jump to card (`/`):** click **Frontier** (or press `F`) to highlight your `autocrank next` unblocked leaves in place without moving the camera; click **Sources** (or press `S`) to reveal the left Library source column (with scrollable 5-card containers and live-bending arrows for multi-excerpt papers); click **Dead ends** (or press `D`) to reveal flush-nested `DEAD` cards tucked under the claims they attacked (with thread-wide dead ends in a bottom-left tray and full KaTeX preview on click); press `/` to jump to any card by slug or title substring; press `0` to `Fit`.
- **Board Cook & single-card Cook:** click **Cook (N)** in the top-right toolbar (primary when frontier claims are ready, or **Cook card** in the bottom inspector on any cookable claim) to run bounded cook + blind referee passes in isolated git worktrees with configurable max steps, per-step timeout, concurrency, and cross-family second opinions. Non-frontier claims display an explicit `DEPS` and staleness warning (and same-wave ancestor/descendant pairs are blocked). When a worker changes a card's statement, kind, linked conventions, sources, excerpts, bound checks, or helper files, or returns `ABSTAIN`, autocrank holds that branch in **Review** (`ReviewRequired`) or **Abstained** rather than auto-landing. The Cook logs drawer lists every drift reason, shows the branch diff, offers an opt-in **Check statement fidelity** button against the pre-run base commit, and lets you click **Land branch** or **Discard branch**.

Even at 56 cards and 72 dependencies across 5 interacting research threads, the Rust layout engine renders `/graph` in ~13 ms with clean full-board fit and instant dependency-chain/frontier filtering:

![56-card, 5-thread Crank Board stress test showing topological swimlanes across five interacting threads](./images/crank-board-stress.png)

---

## Research Lab (`/t/{thread}/notes`)

Open the **Lab** tab to work through rough ideas, exploration trails, interactive plots, and computational scripts under `threads/<thread>/notes/` without touching card Merkle hashes or cluttering the Crank Board.

![Research Lab in dark mode showing the left trails rail, Read-first document spine with KaTeX math and an embedded offline interactive figure, staged Crystallize banner, and Side Bench controls](./images/research-lab.png)

- **Left rail (Inbox, trails, docs, and drafts):** keeps `Scratchpad` (`scratch.md`, with a quick-jot input) at the top, followed by `Active trails` (`explore-*.md` with `?N` open-question badges and clickable `active / succeeded / pruned` status cycling), folded `Completed / Pruned` trails, `Thread docs` (`charter.md`, `triage-*.md`), and `.tex`/`.typ` `Drafts` with split PDF compile and preview. Click **+ Trail** (or **Turn into trail** from `Scratchpad`) to spin a rough idea into a structured trail.
- **Read-first spine, inline section edits, and unified rich editor:** Markdown trails open in **Read** mode below `1720px` and **Split** mode on ultrawide monitors (`Auto`, configurable in **Settings -> Default editor layout**), with **Read / Split / Raw** toggles and per-heading inline section editing directly from Read mode. The editor shares strict-metric backdrop syntax highlighting (Markdown, TOML frontmatter, KaTeX, LaTeX, and Typst), caret-anchored autocomplete (`[[` wiki-links, `\` convention/KaTeX macros, `/` block inserts), a quick insert toolbar (`[[ Link`, `\ Macro`, `/ Block`, `$$ Math`, `- [?]`), a **Raw TOML** frontmatter toggle, and a live KaTeX error jump bar.
- **Side Bench (`Outline`, `Figures`, `Scripts`, `Links`, toggle with `]`):**
  - **`Figures`:** upload static `.png`/`.svg` images or self-contained offline `.html` interactive plots into `notes/figures/`. HTML figures render in CSP-sandboxed iframes (blocking all network traffic) and track revision history.
  - **`Scripts`:** inspect and run `.py`, `.sage`, `.gp`, and `.sh` probe scripts under `notes/scripts/` directly from the browser with live streaming output, **Stop** cancellation, a stripped non-secret environment, and Linux `bwrap` isolation (mounting the workspace read-only while isolating temporary writes). Hosts without working `bwrap` (such as macOS) fail closed by default unless **Unsandboxed Research Lab scripts** is enabled in **Settings -> Drivers & Sync** (or `allow_unsandboxed_lab_scripts = true` in machine config).
  - **`Links`:** lists every card, dead end, and `SRC` excerpt referenced in the active note; clicking opens Card Studio or the Excerpt modal in place.
- **Context export & atomic Crystallize:** use **Copy context** to copy the full mathematical closure (conventions, referenced cards, dead ends), open `[?]` questions, a short file-anchored brief, or the relative file path for your coding agent. Promote a single finding with **+ Card**, or review staged multi-card `CrystallizePlan` batches (`autocrank crystallize stage|preview|apply`) inside the Lab Crystallize review modal, which displays per-row diffs, blockers (`LOCKED`, settled threads, cycles), and exact transitive `will stale` blast radius before writing atomically into `cards/` and `checks/`.

---

## Two-pane Conventions Index of Notation (`/t/{thread}/ledger`)

- Clicking a linked convention chip inside **Card Studio** opens its full definition on the **Conventions** page, and removing or adding conventions in Card Studio's editor uses explicit confirmation before changing the card's Merkle hash.
- The **Conventions** tab (`/t/{thread}/ledger`) presents a full-bleed two-pane **Index of notation**:
  - **Left index:** search symbols, keys, definitions, source mappings, and macros (`/`), slice by **All effective**, **Overrides**, **Unused**, **KaTeX macros**, **Flagged SRC**, or any individual Library paper, switch between **By scope** (thread vs shared workspace `conventions.toml`) and **By paper** views, and click **+ New convention** to add a symbol.
  - **Right inspector (`Details`, `Edit`, `Macros`):** inspect rendered KaTeX, shadowed shared definitions, clickable **Used by** cards and excerpts, KaTeX macro expansions (with syntax-highlighted TeX editing), and inline **Copy TeX**, **Copy key**, **Promote to shared**, **Revert override**, or **Delete** controls.

![Two-pane Conventions Index of notation showing By scope and By paper toggles, Slice filter, and Details, Edit, and Macros inspector on the right](./images/conventions-ledger.png)

## Library (`Sources`, `Excerpts`, and `Verify`)

Open the **Library** tab to manage papers and excerpts across three views:

- **Sources:** browse all registered sources (arXiv IDs, DOIs, `.bib` files, `stacks:<TAG>`, `kerodon:<TAG>`, `mathlib:<Decl>`, manual citations, direct PDF URLs, local PDFs, and Markdown transcripts) in a multi-column **Cards** grid or **Table** view grouped into **Needs attention**, **Active threads**, and **Reference shelf**. Click a row to inspect excerpts in the side preview rail, click **PDF** for an inline Quick-View PDF modal, filter by thread, document state, or kind, or select multiple sources to open in **Excerpts** or copy BibTeX in bulk.
- **Excerpts:** inspect one paper's excerpts beside its synced light-paper PDF (with an optional dark-paper toggle and **Hi-res** render mode) or attached Markdown transcript, navigate between open papers and theorem outlines in the collapsible left rail, expand the paper-to-workspace **Notation** table (with a direct link to **Conventions -> By paper**), peek prerequisite excerpts inline, and double-click an excerpt header or note body for inline editing (using the shared syntax-highlighted Markdown/KaTeX editor with caret autocomplete, live display-math preview, and a two-column conventions checklist).
- **Verify:** work through unverified excerpts grouped by source with a synced page viewer on the right, side-by-side arXiv `.tex` diffs, suspect and missing-PDF safety gates, and an atomic pre-commit sign-off modal. Excerpt verification, suspect resolution, and import scan flag dismissal stay human-only.

![Library Verify view showing the per-paper verification queue on the left, a suspect excerpt notice with Audit as claim and Resolve flag actions in the center, and the synced source PDF page on the right](./images/library-verifier.png)

## Manuscript workbench (`/manuscript`)

Open the **Manuscript** tab to assemble verified cards from any thread into a compilable LaTeX (`paper.tex`) or Typst (`paper.typ`) paper under `manuscripts/<slug>/`, without copying proofs by hand or cluttering active scratch notes.

![Manuscript editor showing Fisheye section ribs, orthogonal dependency brackets, Lemma 3.1 with an inline missing-prerequisite ghost card, and a floating reference pin](./images/manuscript-editor.png)

- **Full-bleed paper canvas:** write on a single page-proportioned paper stream sized to the configured LaTeX or Typst text width (with overfull display-math markers) and no permanent sidebars. Drag either edge of the paper column freely (or click **Width** to cycle `Page`, `Wide`, and `Full`, double-clicking an edge to reset), toggle **Fisheye** (expanding the active section while folding other sections into clickable hairline ribs) or **Full Stream**, toggle **Indent §** for nested subsections and subsubsections (promote or demote focused headings with `Alt+Shift+ArrowLeft` / `Alt+Shift+ArrowRight`), toggle **Focus dim** to soften beats outside the active dependency chain, press `/` to jump straight to any section, card, or label, and use multi-step **Undo / Redo** (`Ctrl+Z` / `Ctrl+Shift+Z`) backed by server snapshots across structural, prose, and LaTeX edits.
- **Orthogonal dependency brackets, inline Ghosts, and floating Pins:** viewport-windowed orthogonal SVG brackets in the left gutter connect each card flush to its prerequisites and flag forward references with clickable `↑ Fix` knots. Open **Ghosts ▾** to project missing prerequisites or unplaced thread cards directly into the paper stream and place a card or all of its missing prerequisites in one click. Click any `USES` chip or **Pin** button to float reference definitions and lemmas along the right margin with zero canvas shift; drag the pin pane's left border to make it as wide as needed (double-click to reset) while the canvas automatically clears it without overlap.
- **Calm reading, focused controls, and inline LaTeX editing:** unfocused cards read like clean typeset prose; clicking a card locks its vertical position and opens framed controls for moving (pointer drag with a live floating ghost or click-to-move), **Proof** placement (`Included`, `Sketch`, `Defer to §A`, `Omit`), inline upstream conflict resolution, slot fidelity and proof audit badges, and **Edit LaTeX** (with syntax-highlighted TeX/Typst editing, caret autocomplete, auto-growing textareas, `REFS:` insertion chips, live symbol checks, and an opt-in side-by-side **Split preview**). Unfurl **Section TeX** to edit every fenced block in a section atomically, or switch to **Raw TeX** for whole-file source editing guarded by a local-override confirmation modal that leaves `threads/` cards and Merkle hashes untouched.
- **Split PDF with Follow selection:** click **Split PDF** to preview `paper.pdf` beside the loom using flicker-free iframe swaps. With **Follow selection** enabled, clicking any card or section rib jumps the PDF directly to its compiled destination or page from `paper.aux`.
- **Formatting cascade and Publication Gates drawer:** configure default paper styling globally (`~/.config/autocrank/manuscript.toml`), per project (`project.toml`), or per paper (`Format` modal). Open the modal slide-over **Gates** drawer (`Checks`, `Seam audit`, `Export`; closes cleanly with `Escape` and restores focus to its trigger) for bulk upstream card sync, offline `manuscript precheck` blockers and warnings, standalone blind **Seam audit** runs (`manuscript verify`, gated by the configurable whole-manuscript character cap), local PDF compilation, and one-way **Gerby / Stacks export** (`chapters/*.tex` + append-only 4-character `tags/tags`).

## Team Sync (`/sync`)

Open the **Sync** tab (omitted in `--read-only` mode and static exports) to commit local changes in local-only repositories (**Commit local changes** when no `origin` remote is configured), compare local edits against incoming collaborator commits, verify Git SSH/HTTPS auth via **Check upstream** (auto-checked periodically on open), auto-merge TOML registries and `.evidence/` receipts, read the clickable math changelog, and push without raw Git commands. A subtle dot next to **Sync** turns amber/violet when cached remote refs are behind upstream and red during a merge conflict, where `/sync` shows a full-bleed **Yours** vs. **Theirs** diff with differing lines highlighted (using context-windowed hunks with 1-based line numbers for files over 140 lines) and adapts its completion action to **Finish Sync & Push**, **Finish pull**, or **Finish merge** depending on the active remote and pull mode. See the illustrated walkthrough in [Team workflow & sharing](./sharing.md#3-daily-team-workflow-with-autocrank-sync).

## Stats & Sharing (`/stats`)

Click **Stats** next to **Settings** in the top-right corner (`/stats`, local mode only) to open a clean, screenshot-ready snapshot of workspace progress and token usage with zero local filesystem paths:

- **Scope & detail toggles:** switch between **All threads** and **This thread**, and between **Summary** (compact screenshot frame) and **Detailed** (full verification rigor, per-thread rollup, task latency percentiles `p50`/`p95`, referee verdict/retry signal, top card hotspots, and daily activity).
- **Epistemic progress:** live active cards, clean-green rate (with flagged pass counts broken out), open referee gaps, falsified/broken locks, pending queue, passing checks, and a segmented progress bar.
- **Driver & token ledger:** raw token totals (`Input`, `Cache write`, `Cache read` with `% of prompt`, `Output`), run/request counts, `p50`/average wall time, and a per-`(Task, Model, Effort)` breakdown from gitignored `.ledger/runs/`, plus a collapsible **Recent runs** log below the share frame.
- **One-click copy:** **Copy Markdown** and **Copy JSON** always include the full advanced breakdown (check counts by `formal_proof` / `falsification` / `sanity`, multi-pass referee depth, waived gaps, conventions/dead-ends/library provenance, latency percentiles, and per-card hotspots) ready for GitHub, Discord, or notes. Directly below the share card sits the hairline **Hand-off audit** bar with **Copy Audit Markdown** and **Copy Audit JSON** (matching `autocrank audit`).

![Stats pane in dark mode showing All threads vs This thread scope toggle, Summary vs Detailed toggle, Copy Markdown and Copy JSON buttons, epistemic progress KPIs, per-model token ledger breakdown, and the Hand-off audit bar](./images/stats-share.png)

## Settings & Themes (`/settings`)

Click **Settings** in the top-right corner to open the floating Settings dialog over your current view (with live `/` search across every section and `/settings` kept as a direct full-page route):

- **Preferences (`Global` vs `This repo`, instant-apply):** two-tier local overrides stored outside the repository in `~/.config/autocrank/settings.toml` and `~/.config/autocrank/repos/<repo-key>/local.toml` (never committed to Git). When viewing **Global** scope, any setting shadowed by the per-repo config displays a clickable `Overridden in this repo` link that switches directly to **This repo** scope.
  - **Appearance & Layout:** theme (`Default`, `Hydrogen Balmer`, or `Custom (Hex)`), color scheme (`System`, `Dark`, `Light`), **Default editor layout** (`Auto` opens Read/Preview below `1720px` and Split on ultrawide monitors in Lab, or pin `Preview` / `Split`), preview text width (`Standard 76ch`, `Wide 104ch`, `Full width`), runner model labels, Crank Board source grouping, and Board inline KaTeX preview default. Visual and sizing changes update the live workspace behind the dialog immediately and save automatically.
  - **Drivers & Sync:** default dev and blind-referee drivers, default reasoning effort (`Low`, `Medium`, `High`, `Max`), whole-manuscript Seam Audit character cap (`0` = unlimited, default `700k`, displaying an active notice when overridden by `AUTOCRANK_MANUSCRIPT_CHAR_CAP`), unattended Cook worker permissions (off by default; see [CLI permissions](./agents.md#cli-permissions-what-each-mode-needs-and-how-to-manage-them)), unsandboxed Research Lab scripts (fail-closed without Linux `bwrap` by default), sync upstream auto-check interval, and configured drivers (stored in `~/.config/autocrank/drivers.toml` or per-repo `~/.config/autocrank/repos/<repo-key>/drivers.toml`, with inline **Edit** and **Remove** controls plus optional `model_family` overrides for cross-family referee tracking).
- **Repository (Git-tracked, explicit save):**
  - **Workspace (`project.toml`):** project name, description, fallback theme, fallback dev/referee drivers and effort levels, fallback Seam Audit character cap, PDF compiler command, global and project manuscript formatting defaults, and check runners (custom committed commands require one-time local approval via `autocrank trust approve`, or are recorded automatically when you edit and save them here).
  - **Active thread (`thread.toml`):** thread title, research question, and verification mode.
- **System (`Environment`):** read-only diagnostics of detected CLIs, math runners, PDF tools, and `flake.nix` tool keys.

![Floating Settings dialog open over the dark Crank Board showing live search, Global vs This repo scope toggle, Appearance & Layout instant-apply controls, and Repository and System sidebar groups](./images/settings-local.png)

`autocrank` ships with two built-in themes plus a custom hex palette, all supporting `System`, `Dark`, and `Light` color schemes:

- **`Default`:** neutral slate and paper tones.
- **`Balmer`:** high-contrast obsidian/quartz optical bench built around the four visible Hydrogen Balmer emission lines (`H-α 656.3nm #ff0000`, `H-β 486.1nm #00efff`, `H-γ 434.1nm #2800ff`, `H-δ 410.1nm #7d00db`), with a `2px` first-order diffraction hairline across the top edge.
- **`Custom (Hex)`:** separate dark and light palettes for primary, secondary, and semantic accent hex codes in `/settings`, with live WCAG AA (`4.5:1`) contrast warnings.

![Card Studio modal in Balmer light mode on quartz white with KaTeX preview, Audit companion pane, Lean 4 and Python checks, and high-contrast blue, cyan, and violet spectral accents](./images/workbench-balmer-light.png)
