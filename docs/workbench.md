[Home](./index.md) · [Getting started](./getting-started.md) · [Workflows](./workflows.md) · [Agents](./agents.md) · [Workbench](./workbench.md) · [Sharing](./sharing.md) · [CLI reference](./cli-reference.md)

# The web workbench

Start the local workbench with `autocrank serve` (default `http://127.0.0.1:8765`). It works completely offline: HTMX, KaTeX, fonts, and icons are compiled into the binary.

## Three-column layout and view modes

The workbench splits into three columns:

- **Left rail (`Claims` and `Notes & scratch`):** filter claims by `All`, `Todo`, `Clean`, or `Taint`, toggle `Show archived`, see each card's short Merkle hash, or open free-form Markdown / LaTeX notes.
- **Center pane:** renders the full claim (`## Statement`, `## Proof`, `## Notes`) or scratch note with KaTeX using every macro from `conventions.toml`, plus full-file Markdown editing and an inline Git `Diff` view against `HEAD`.
- **Right rail (`Inspector`):** surfaces **Blockers** first, then driver-aware **Actions** (hiding unconfigured API/CLI dropdowns), **Bound checks** (with live output and Lean axioms/type signatures), **Referee & sign-off** (including a collapsible **Lifecycle** disposition control: `active`, `parked`, `superseded`, `abandoned`), and **Premises & impact** (cited excerpts, expandable **Conventions** glossary, upstream/downstream links).

![Wide 16:9 Split view showing raw Markdown editor, live KaTeX preview, and expanded Conventions glossary with source_notation mappings](./images/workbench-split-conventions.png)

### Responsive defaults

- On wide monitors (`>= 1720px`), claims and Markdown notes open in **Split** mode (editor + live preview side by side).
- On half-screen or laptop windows (`< 1720px`), they open in **Preview** mode so proofs stay easy to read beside a sidecar terminal or editor. Clicking **Split**, **Preview**, **Edit**, or **Diff** overrides auto-switching for the rest of the page view.
- On half-screen windows (`821px`–`1200px`), the left `Claims` rail starts collapsed so the proof and right inspector stay side by side.

### Keyboard shortcuts and sidebar handles

- `[` — toggle the left **Claims** rail (or hover the subtle handle along the left edge of the center pane).
- `]` — toggle the right **Inspector** rail (or hover the subtle handle along the right edge of the center pane).
- `Ctrl+S` / `Cmd+S` — save the active claim, note, or excerpt form.
- Click the monospace `thread/claim` slug under the status badge to copy it to your clipboard.

### Live disk sync

While you work with an agent in another window, the workbench polls `/api/version` every 2 seconds:

- If you have no unsaved edits in the browser, the page reloads automatically and restores your scroll position in both the preview pane and right rail.
- If you are typing in an editor or have a popover open, the workbench never clobbers your cursor — it shows a quiet **Reload** banner at the top of the center pane instead.

### Conventions ledger and safe unlinking

- Clicking a symbol in the right-rail **Conventions** list expands its full KaTeX definition, original `Source:` notation mapping, a link to the **Conventions** ledger, and an **Unlink** control. Every **Unlink** action opens a confirmation modal first so a stray click never edits claim frontmatter or changes a Merkle hash by accident.
- On the **Conventions** tab (`/t/{thread}/ledger`), click **+ Add convention** or inline **Edit** on any row to add or update symbols, `source_notation`, and KaTeX macros directly in the browser.

![Conventions ledger with + Add convention popover and inline Edit controls](./images/conventions-ledger.png)

## Library and side-by-side excerpt verifier

Open the **Library** tab to add papers by arXiv ID or direct `https://...pdf` URL, run offline full-text search across excerpts / arXiv `.tex` / PDF caches, search arXiv theorem statements (via `leansearch.net`, disabled automatically in `--read-only` mode), or verify an excerpt side by side against its PDF page.

![Library excerpt verifier showing a verified excerpt with live KaTeX preview on the left and the source PDF open to page 77 on the right](./images/library-verifier.png)

## Themes (`Default` and `Balmer`)

`autocrank` ships with two themes, both supporting automatic light and dark OS color schemes:

- **`Default`** — neutral slate and paper tones.
- **`Balmer`** — high-contrast obsidian/quartz optical bench built around the four visible Hydrogen Balmer emission lines (`H-α 656.3nm #ff0000`, `H-β 486.1nm #00efff`, `H-γ 434.1nm #2800ff`, `H-δ 410.1nm #7d00db`), with a `2px` first-order diffraction hairline across the top edge.

Switch themes anytime using the toggle button in the top-right corner (saved in `localStorage`, works in live, `--read-only`, and static HTML exports). To make `Balmer` the default for a repository, set `theme = "balmer"` in `project.toml` (or pass `--theme balmer` to `autocrank init`).

![Workbench in Balmer light mode on quartz white with high-contrast blue, cyan, and violet spectral badges](./images/workbench-balmer-light.png)
