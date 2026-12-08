[Home](./index.md) · [Getting started](./getting-started.md) · [Workflows](./workflows.md) · [Agents](./agents.md) · [Workbench](./workbench.md) · [Sharing](./sharing.md) · [CLI reference](./cli-reference.md)

# The web workbench

Start the local workbench with `autocrank serve` (default `http://127.0.0.1:8765`). It works completely offline: HTMX, KaTeX, fonts, and icons are compiled into the binary.

## Three-column layout and view modes

The workbench splits into three columns:

- **Left rail (`Cards` and `Notes & scratch`):** filter cards by `All`, `Todo`, `Clean`, or `Taint`, toggle `Show archived`, see subtle `DEF` / `EX` role tags and `LOCK` / `LOCK!` indicators alongside each card's short Merkle hash, add a new `claim` / `def` / `ex` card inline, or open free-form Markdown / LaTeX notes.
- **Center pane:** renders the full card (`## Statement` / `## Definition` / `## Example`, `## Proof`, `## Notes`) or scratch note with KaTeX using every macro from both workspace-root and thread `conventions.toml`, plus full-file Markdown editing and an inline Git `Diff` view against `HEAD`.
- **Right rail (`Inspector`):** surfaces **Blockers** first (including broken statement locks, cross-thread upstream links, and post-referee check-script edits), then driver-aware **Actions** (with **Lock statement** / **Unlock statement** and one-click **Copy blind referee prompt**), **Bound checks** (with live output and Lean axioms/type signatures), **Referee & sign-off** (including a collapsible **Lifecycle** control), and **Premises & impact** (local and cross-thread upstream cards, cross-thread **Used by**, cited excerpts, expandable **Conventions** glossary with `shared` indicators, and the `+ Link premise` picker).

![Wide 16:9 Split view showing raw Markdown editor, live KaTeX preview, and expanded Conventions glossary with source_notation mappings](./images/workbench-split-conventions.png)

### Responsive defaults

- On wide monitors (`>= 1720px`), cards and Markdown notes open in **Split** mode (editor + live preview side by side).
- On half-screen or laptop windows (`< 1720px`), they open in **Preview** mode so proofs stay easy to read beside a sidecar terminal or editor. Clicking **Split**, **Preview**, **Edit**, or **Diff** overrides auto-switching for the rest of the page view.
- On half-screen windows (`821px`–`1200px`), the left `Cards` rail starts collapsed so the proof and right inspector stay side by side.

### Keyboard shortcuts and sidebar handles

- `[` — toggle the left **Cards** rail (or hover the subtle handle along the left edge of the center pane).
- `]` — toggle the right **Inspector** rail (or hover the subtle handle along the right edge of the center pane).
- `Ctrl+S` / `Cmd+S` — save the active card, note, or excerpt form.
- Click the monospace `thread/card` slug under the status badge to copy it to your clipboard.

### Live disk sync

While you work with an agent in another window, the workbench polls `/api/version` every 2 seconds (watching `project.toml`, root `conventions.toml`, `threads/`, `library/`, and `.evidence/`):

- If you have no unsaved edits in the browser, the page reloads automatically and restores your scroll position in both the preview pane and right rail.
- If you are typing in an editor or have a popover open, the workbench never clobbers your cursor — it shows a quiet **Reload** banner at the top of the center pane instead.

---

## Crank Board — deterministic DAG audit view (`/graph` and `/t/{thread}/graph`)

Open the **Board** tab to inspect a single thread (`/t/{thread}/graph`) or the entire multi-thread workspace (`/graph`) as a deterministic left-to-right layered DAG — computed in pure Rust with zero force-directed physics hairballs, working identically live and in static HTML exports.

![Multi-thread Crank Board showing kottwitz-rigidification and shim2-formalism swimlanes, red blocker strings, and a pinned upstream cone + blast radius](./images/crank-board-workspace.png)

What makes the Crank Board practical for auditing real projects:

- **Strict topological flow & thread swimlanes:** roots and definitions sit on the left; dependent lemmas and theorems flow left-to-right by longest-path depth with 3-pass barycenter crossing reduction. In **All threads** mode, each thread gets its own horizontal swimlane ordered topologically from foundational threads at the top to downstream threads below; cross-thread dependencies appear as dashed wires (and as external portal cards in single-thread mode).
- **Semantic string colors:** red strings appear **only** on real blockers (`Falsified`, `Referee gap`, `Cycle`, broken statement lock, failed check, or tainted/missing sources). Cyan/green wires mean verified/clean, violet/amber mean stale/tainted, and muted slate means untested.
- **Click to pin upstream cone & blast radius:** clicking any card highlights its exact transitive **Upstream** premises and **Downstream blast radius** (every card across all threads that will stale if you edit it), dimming unrelated nodes and updating the pinned bottom **Audit Inspector** bar with blocker counts and a direct **Open card →** link. Double-click any card to jump straight to it in the workbench.
- **Frontier auto-framing (`F`), Sources (`S`), and Jump to card (`/`):** click **Frontier** (or press `F`) to highlight and zoom straight onto your `autocrank next` unblocked leaves; click **Sources** (or press `S`) to reveal the Layer `-1` library source/excerpt provenance column; press `/` to jump to any card by slug or title substring; press `0` to `Fit`.

Even at 56 cards and 89 dependencies across 5 interacting research threads, the Rust layout engine renders `/graph` in ~13 ms with clean full-board fit and instant cone/frontier filtering:

![56-card, 5-thread Crank Board stress test showing topological swimlanes across five interacting threads](./images/crank-board-stress.png)

---

## Two-tier Conventions ledger and safe unlinking

- Clicking a symbol in the right-rail **Conventions** list expands its full KaTeX definition, `shared` scope pill (if inherited from root `conventions.toml`), original `Source:` notation mapping, a link to the **Conventions** ledger, and an **Unlink** control. Every **Unlink** opens a confirmation modal first so a stray click never changes a Merkle hash by accident.
- On the **Conventions** tab (`/t/{thread}/ledger`), manage both **Shared workspace conventions** (`conventions.toml`, inherited across all threads) and **Thread conventions** (`threads/<thread>/conventions.toml`, flagging `overrides shared` / `shadowed in thread` on key collisions) directly in the browser.

![Two-tier Conventions ledger showing shared workspace conventions and thread conventions with inline Edit controls](./images/conventions-ledger.png)

## Library and side-by-side excerpt verifier

Open the **Library** tab to add papers by arXiv ID or direct `https://...pdf` URL, run offline full-text search across excerpts / arXiv `.tex` / PDF caches, search arXiv theorem statements (via `leansearch.net`, disabled automatically in `--read-only` mode), or verify an excerpt side by side against its PDF page.

![Library excerpt verifier showing a verified excerpt with live KaTeX preview on the left and the source PDF open to page 77 on the right](./images/library-verifier.png)

## Team Sync (`/sync`)

Open the **Sync** tab (omitted in `--read-only` mode and static exports) to compare local edits against incoming collaborator commits, verify Git SSH/HTTPS auth via **Check upstream** (auto-checked periodically on open), auto-merge TOML registries and `.evidence/` receipts, read the clickable math changelog, and push without raw Git commands. A subtle dot next to **Sync** turns amber/violet when cached remote refs are behind upstream and red during a merge conflict, where `/sync` shows a full-bleed **Yours** vs. **Theirs** diff with differing lines highlighted — see the illustrated walkthrough in [Team workflow & sharing](./sharing.md#3-daily-team-workflow-with-autocrank-sync).

## Themes (`Default` and `Balmer`)

`autocrank` ships with two themes, both supporting automatic light and dark OS color schemes:

- **`Default`** — neutral slate and paper tones.
- **`Balmer`** — high-contrast obsidian/quartz optical bench built around the four visible Hydrogen Balmer emission lines (`H-α 656.3nm #ff0000`, `H-β 486.1nm #00efff`, `H-γ 434.1nm #2800ff`, `H-δ 410.1nm #7d00db`), with a `2px` first-order diffraction hairline across the top edge.

Switch themes anytime using the toggle button in the top-right corner (saved in `localStorage`, works in live, `--read-only`, and static HTML exports). To make `Balmer` the default for a repository, set `theme = "balmer"` in `project.toml` (or pass `--theme balmer` to `autocrank init`).

![Workbench in Balmer light mode on quartz white with high-contrast blue, cyan, and violet spectral badges](./images/workbench-balmer-light.png)
