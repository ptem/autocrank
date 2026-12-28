[Home](./index.md) · [Getting started](./getting-started.md) · [Cards & sources](./cards.md) · [Spools](./spools.md) · [Workflows](./workflows.md) · [Agents](./agents.md) · [Web app](./workbench.md) · [Sharing](./sharing.md) · [CLI reference](./cli-reference.md)

# Working with agents

Open your **math repository folder itself** (e.g. `my-math-project`, not `ptem/autocrank`) directly in **Claude Code**, **OpenAI Codex**, or **Antigravity**, and keep `autocrank serve` open in a browser beside it. `autocrank` works alongside your coding agent rather than replacing it with an in-browser chat window.

As your agent edits cards, runs Lean 4 or Python checks, and records verdicts on disk, the browser app polls `/api/version` and refreshes automatically.

## 1. Pointing each harness at your math repo

`autocrank init` (and `autocrank setup-harness`) commits all agent instructions, skills, and hooks directly inside the math repo so every collaborator gets the same setup on `git clone`.

| Harness | How to launch | Files loaded automatically | Edit hooks |
| --- | --- | --- | --- |
| **Claude Code** | `cd my-math-project && claude` | `CLAUDE.md` → `AGENTS.md`, `.claude/skills/autocrank-*/SKILL.md`, `.claude/settings.json` | Yes (`PreToolUse` `.evidence/` + `verify-excerpt` blocks, `PostToolUse` `autocrank check`) |
| **OpenAI Codex** (CLI / app) | `cd my-math-project && codex` (or open folder in Codex app) | `AGENTS.md`, `.agents/skills/autocrank-*/SKILL.md` | No native hooks (relies on `AGENTS.md` + `autocrank check` / PR CI) |
| **Antigravity** | Open `my-math-project/` workspace | `AGENTS.md`, `.agents/skills/autocrank-*/SKILL.md`, `.agents/hooks.json` | Yes (`PostToolUse` `.evidence/` guard + `autocrank check`) |

### Claude Code quickstart
1. Activate the project shell if using Nix (`direnv allow` once, or run inside `nix develop`), then start Claude inside the math repo:
   ```bash
   cd my-math-project
   claude
   ```
2. Run `/autocrank-orient` at the start of a session to get the bottom-up frontier (`autocrank next`), blockers, and logged dead ends without burning tokens reading every file.
3. Use `/autocrank-ingest` to register background papers as `SRC` excerpts taken as given, `/autocrank-decompile` to unpack and audit a paper's proofs into `CLAIM` cards and checks, `/autocrank-explore` to explore open directions in `notes/` without premature cards, `/autocrank-triage` to audit exploration trails, cards, or external drafts into `S / A / B / C / D / F` tiers, `/autocrank-referee` to run a fresh-context blind proof audit, and `/autocrank-manuscript` to assemble and audit cross-thread manuscripts.
4. Direct edits to `.evidence/`, edits flipping `status = "verified"` in `library/excerpts/`, and shell calls to `source verify-excerpt` are blocked automatically by `.claude/settings.json` (`exit 2`), and every card/convention edit automatically triggers `autocrank check`.

### OpenAI Codex (CLI / desktop app) quickstart
1. Activate the project shell if using Nix (`direnv allow` or `nix develop`), then launch Codex inside the math repo (or open the folder in the Codex desktop app):
   ```bash
   cd my-math-project
   codex
   ```
2. Codex automatically reads `AGENTS.md` (directory map, Nix/non-Nix shell rules, hard rules, CLI recipes) and the seven skills under `.agents/skills/autocrank-{orient,ingest,decompile,explore,triage,referee,manuscript}/SKILL.md`.
3. Good opening prompts in Codex:
   - *"Use `autocrank-orient` to inspect this workspace and tell me the most impactful unblocked card."*
   - *"Use `autocrank-ingest` on arXiv `2412.04241` to capture the main theorem as an `SRC` excerpt."*
   - *"Use `autocrank-decompile` on `kott5` pages 76-83 and add checks."*
   - *"Use `autocrank-explore` in full-cycle sweep mode on open questions from `anible-keith-2018` and bring back a clean tiered report."*
   - *"Use `autocrank-triage` to audit this draft preprint and grade every claim on S/A/B/C/D/F."*
   - *"Use `autocrank-referee` to run a blind audit on `cocycles/transfer-twist-commutation`."*
   - *"Use `autocrank-manuscript` to seed a cross-thread draft from `main/main-theorem` and run per-slot fidelity checks."*
4. **Two Codex-specific notes:**
   - **Hooks:** Codex does not execute `.claude/settings.json` or `.agents/hooks.json`. Have Codex run `autocrank check` after edits (instructed in `AGENTS.md`) and enforce `autocrank check` in PR CI (see [Team workflow & sharing](./sharing.md#gate-pull-requests-with-github-actions-ci-and-optional-static-board)).
   - **Zero-history blind refereeing:** Do not grade a proof in the same Codex session that drafted it. Either run `autocrank referee run <thread> <card> --driver codex-cli` (which invokes a fresh zero-history `codex exec -` subprocess with only the stripped blind prompt), run a cross-family referee (`--driver claude-code` or `--driver gemini-cli`), or spawn a fresh zero-history read-only subagent with `autocrank prompt referee <thread> <card>`.

### Antigravity quickstart
1. Open the cloned `my-math-project/` folder directly in Antigravity (not `ptem/autocrank`).
2. Antigravity automatically loads `AGENTS.md`, discovers `.agents/skills/autocrank-{orient,ingest,decompile,explore,triage,referee,manuscript}/SKILL.md`, and activates `.agents/hooks.json` so file edits automatically run `autocrank hook agy-post-edit`.

---

## 2. Install or refresh the harness pack

`autocrank init` creates the full harness pack automatically. For an existing workspace (or after upgrading `autocrank`), run:

```bash
autocrank setup-harness
# Pass --force to overwrite existing AGENTS.md, CLAUDE.md, skills, and hooks:
autocrank setup-harness --force
```

This writes:

- `AGENTS.md`: environment/shell rules, directory map, hard rules, and CLI recipes read by Claude Code, OpenAI Codex, Antigravity, and any other `AGENTS.md`-aware agent.
- `CLAUDE.md`: short pointer to `AGENTS.md` plus the Claude Code slash-skill index.
- `.claude/skills/autocrank-{orient,ingest,decompile,explore,triage,referee,manuscript}/SKILL.md`: slash skills for **Claude Code**.
- `.agents/skills/autocrank-{orient,ingest,decompile,explore,triage,referee,manuscript}/SKILL.md`: identical skills for **OpenAI Codex** and **Antigravity**.
- `.claude/settings.json`: deterministic `PreToolUse` and `PostToolUse` hooks for Claude Code.
- `.agents/hooks.json`: deterministic `PostToolUse` hook for Antigravity.

---

## 3. Per-project Nix shells and non-Nix safety

`AGENTS.md` and all seven skills instruct agents to resolve `autocrank` and math tools cleanly without ever installing global packages:

1. If `autocrank` and the needed runners (`python3`, `lean`, `pdftoppm`, etc.) are already on `PATH`, run `autocrank ...` directly.
2. Otherwise, if `flake.nix` is present **and `nix` is installed**:
   - Prefer `direnv exec . autocrank ...` when `.direnv/` exists and `direnv` is installed (~50 ms cached).
   - Otherwise run `nix develop --command autocrank ...` (or `nix develop --command bash -c '...'` for heredocs and pipes).
3. On non-Nix machines (`nix` not installed), ignore `flake.nix` and `.envrc` and run native `autocrank` and local runners directly.

---

## 4. The seven built-in skills

In Claude Code invoke these as slash commands (`/autocrank-orient`, `/autocrank-ingest`, `/autocrank-decompile`, `/autocrank-explore`, `/autocrank-triage`, `/autocrank-referee`, `/autocrank-manuscript`). In OpenAI Codex and Antigravity they load automatically from `.agents/skills/`.

### `autocrank-orient`
Use at the start of any fresh chat so the agent does not burn context reading every file by hand. Runs `autocrank check`, `autocrank next`, `autocrank status`, `autocrank convention list <thread>` (checking ambient `standing_assumptions` and `[defaults]`), and `autocrank context <thread> [card]` (including transitive prerequisites, bound check failure tails, and linked `DEAD` cards), checks mounted `.spool` packs (`spool list`, `search`, `show`, `neighbors`) and open `?` questions in `notes/scratch.md`, and recommends the next concrete unblocked step without editing files.

### `autocrank-ingest`
Default workflow for background papers taken as fact: mounts existing `.spool` reference packs (`autocrank spool add`) when available, or registers the PDF or arXiv source, adds workspace-root shared `conventions.toml` entries (`--source-notation`, `--expanded-tex`, `--expanded-typst`) and source-level `standing_assumptions`/`[defaults]`, captures verbatim `SRC` excerpts with `--context`, `--conv`, optional inline `--standing-assumptions`/`--default`, and unhashed `## Notes` (leaving them `draft`/`ocr_unverified` for human verification), and optionally adds `EX` sanity checks. Creates zero `claim` cards.

### `autocrank-decompile`
Walks the agent through paper decompilation: ingesting a PDF or arXiv paper (or citing/adopting mounted `.spool` items via `autocrank card adopt` and `link --auto`), rendering dense pages with `source render-page`, reading the PNGs visually, and adding shared or thread `conventions.toml` entries (`--source-notation`, `--expanded-tex`, `standing_assumptions`, `[defaults]`). Verbatim excerpts are saved via single-quoted `--stdin` heredocs (staying `draft` or `ocr_unverified` for human verification; agents never call `source verify-excerpt` or set `status = "verified"`). From there, the agent promotes excerpts via `autocrank card from-excerpt` or creates atomic prose-titled `definition`, `claim`, and `example` cards (`autocrank new-card`), wires local, cross-thread, or `@<mount>/<id>` spool dependencies, locks fixed statements (`autocrank lock-statement`), binds Python falsification and Lean 4 proofs, and logs printed paper typos in `## Notes`.

### `autocrank-explore`
Runs structured, computationally grounded exploration inside `threads/<thread>/notes/` without creating premature `CLAIM` cards. Reads active `standing_assumptions`/`[defaults]`, `library/` baselines, and mounted `.spool` packs (`search`, `show`, `neighbors`), optionally calibrates a short `threads/<thread>/notes/charter.md` (goal shape, notation, taste priors, anti-goals, neighboring fields, and databases), fans out 2 to 4 complementary exploration lenses with probe scripts under `notes/scripts/`, and writes a readable report with minimal inline diagrams (`notes/explore-<topic>.md`). Supports an optional **full-cycle sweep** mode that pipes stripped candidate claims straight into a fresh zero-history `/autocrank-triage` pass and returns one clean report with surviving `S`/`A` findings on top and filtered `C`/`D`/`F` items archived at the end.

### `autocrank-triage`
Standalone adversarial audit for `autocrank-explore` trails, existing `threads/<thread>/cards/`, or external preprints and drafts without mutating `cards/`, `library/`, or `.evidence/`. Runs in cheap-to-expensive order on an `S / A / B / C / D / F` scale:

1. **Fast falsification (`F`):** atomizes claims and runs small-case and vacuity checks.
2. **Blind deflation (`D`):** strips framing in a fresh pass, checks ambient `standing_assumptions`/`[defaults]` and `expanded_tex`, attempts a short direct proof from standard baselines, and filters out tautologies, trivial parameter tweaks, bloated definitions, and overstated headlines.
3. **Prior-art search (`S`, `A [New]`, `A [Bridge]`, `B`, `C`):** computes notation-independent fingerprints, checks mounted `.spool` corpora (`autocrank search`, `show`, `neighbors`) alongside domain databases (OEIS, LMFDB, FindStat, zbMATH, Stacks, Mathlib, arXiv TeX), and runs separate single-dialect searches across neighboring fields, ending with 2 to 3 plain questions for human folklore vetting.

### `autocrank-referee`
Runs a strict blind adversarial audit without confirmation bias:

1. Runs offline deterministic prechecks (`autocrank referee precheck <thread> <card>`), blocking broken statement locks, stubs, and handwaves, and warning on unverified excerpts or unlinked convention macros.
2. Never grades a proof inside the chat that drafted it. If a CLI or API driver is configured (for example `claude-code`, `codex-cli`, or `gemini-cli`), it runs `autocrank referee run <thread> <card> --driver <driver> [--model <m>] [--effort <e>] [--no-eval]` (with optional sandboxed Python/Sage scratchpad execution via `autocrank-eval` when OS sandboxing is available).
   - For `claude-code`, `autocrank` invokes `claude -p` locked down and single-turn: `--tools "" --strict-mcp-config --disable-slash-commands --setting-sources "" --system-prompt <short> --output-format json --no-session-persistence`, passes `--effort` (default `high`) and optional `--model`, and sets `DISABLE_PROMPT_CACHING=1` (avoiding wasted 1.25× cache writes on 1-turn calls). It never passes `--bare` (which breaks Claude Pro/Max subscription OAuth) and warns if `ANTHROPIC_API_KEY` is exported in the shell.
   - For `codex-cli`, `autocrank` passes `--sandbox read-only --skip-git-repo-check` plus effort/model flags. All blind CLI referees spawn in an isolated empty temporary directory so they cannot read workspace `## Notes`, dead ends, or `.evidence/`. Malformed outputs or unanchored `GAP`/`FAIL` findings share a strict 1-retry budget at low effort (without allowing a retry to soften a prior verdict).
   - The verdict parser enforces structured sub-checks (`PROOF_AUDIT`, `CHECK_AUDIT`, `EXCERPT_COVERAGE`), accepts explicit `ABSTAIN` (requiring a concrete `ABSTAIN_REASON:`), checks anchored `[SECTION:LINE]` quotes against the exact packet corpus, and mechanically demotes `VERDICT: PASS` to `GAP` or `ABSTAIN` when any sub-check fails or abstains.
3. Otherwise (harness-native fallback), it calls `autocrank prompt referee <thread> <card>` (which strips unhashed `## Notes` and dead ends, inlines anchored bound check script sources plus unified `CHECK_MODIFIED` diffs, ambient `standing_assumptions`/`[defaults]`, `expanded_tex` definitions, cross-thread prerequisite conventions, and cited `@<mount>/<id>` spool scopes/statements), pastes the entire packet inline into a fresh zero-history read-only subagent with tool calls forbidden (completing in 1 turn), and pipes the returned fenced `autocrank-verdict` block into `autocrank referee record`.

### `autocrank-manuscript`
Handles cross-thread manuscript assembly, local wording adaptation, and blind per-slot verification under `manuscripts/<slug>/`. Creates and seeds drafts (`manuscript new|seed|inspect|meta|set-prose|set-slot|sync`), emits BibTeX entries for cited `@<mount>/<id>` spool items and `expanded_tex`/`expanded_typst` macros when configured, attaches reference-only `backing` helper cards, runs blind per-slot Statement Fidelity and Proof Audits (`fidelity`, `audit-proof`, or `prompt` + `record-*`), and runs full-manuscript `precheck`, `compile`, and standalone `verify` passes without altering `threads/` Merkle hashes.

---

## 5. Fast deterministic hooks

Both hook configs call the compiled `autocrank hook` subcommand directly (no `jq` or Python required). They check `PATH` first, then fall back to `direnv exec` if `.direnv/` already exists (~50 ms cached; never invokes slow `nix develop` on file edits, and no-ops cleanly otherwise):

- **Claude Code (`PreToolUse` on `Edit|Write|MultiEdit`):** `autocrank hook claude-pre-edit` blocks direct edits under `.evidence/` AND blocks edits setting `status = "verified"` under `library/excerpts/` with exit code `2`.
- **Claude Code (`PreToolUse` on `Bash`):** `autocrank hook claude-pre-bash` blocks `autocrank source verify-excerpt`, `autocrank source suspect --clear`, `autocrank source erratum --clear`, `autocrank source edit --clear-flags`, `autocrank source attach --force`, `autocrank spool trust`, `autocrank spool update`, `autocrank spool store prune --apply`, `autocrank suspect --clear`, `autocrank verify`, `autocrank lock-statement --unlock`, `autocrank thread reopen`, `autocrank card set-kind` downgrades off `claim` (fail-closed allowlist permitting only literal promotions to `claim`), and shell mutations targeting `.evidence/` or `library/excerpts/` with exit code `2`.
- **Claude Code (`PostToolUse` on `Edit|Write|MultiEdit`):** `autocrank hook claude-post-edit` runs `autocrank check` whenever an edit touches `threads/`, `library/`, `manuscripts/`, `spools.toml`, `conventions.toml`, or `project.toml`. Structural errors (including invalid `manuscripts/<slug>/paper.toml` syntax or unbalanced `% autocrank:` / `// autocrank:` fences in `paper.tex`/`paper.typ`) exit `2` on stderr; missing manuscript placed/backing card references, scoped KaTeX syntax lint issues (on `.md` cards/notes and `conventions.toml`), and newly stale receipts on directly affected cards emit non-blocking `PostToolUse` `additionalContext` JSON with exit `0`.
- **Antigravity (`PostToolUse` on file edit/write tools):** `autocrank hook agy-post-edit` preserves native tool errors untouched (returns `{}` immediately if the incoming payload contains an `"error"`), returns `{}` when clean, or returns `overwriteResult` with exact diagnostics if `.evidence/` was edited, `autocrank check` or manuscript fence validation fails, or scoped KaTeX/stale advisory warnings apply.

**What hooks and human-only checks do (and don't do):** A coding agent on your machine runs with your account's file permissions. Hooks and human-only CLI checks stop an eager agent from signing off proofs, unlocking statements, or marking excerpts verified by accident. They are guardrails, not a security sandbox. Still glance at `.evidence/` and `library/excerpts/` changes in `git diff` or `autocrank sync` before committing or merging. In unattended `cook` runs, `autocrank` checks the worktree after every worker step and reverts any changes to `.evidence/`, card-kind downgrades, forged `verified` excerpts, or unrelated tracked files automatically.

---

## 6. Using web chatbots and blind refereeing without API keys

You do not need an Anthropic or OpenAI API key, or a coding-agent CLI, to discuss cards or run blind referee passes:

- **Discuss or draft a card in any web chatbot (ChatGPT, Claude.ai, Gemini web):** open the card in the **Card** modal and click **Copy card context** in the **Audit** tab (backed by `GET /t/{thread}/c/{claim}/context-prompt`, or run `autocrank prompt --role context <thread> <card>`). It is available on every card kind (including `DEF` and `DEAD`) and in live `--read-only` mode, and packs scoped conventions, the full card plus `## Notes`, prerequisites, cited excerpts, bound check results and sources, prior referee reports, and linked dead ends into one clipboard paste.
- **Run a blind referee inside Claude Code, Codex, or Antigravity:** invoke `autocrank-referee` (runs a fresh `codex exec -` / `claude -p` subprocess or spawns a fresh read-only subagent with only the stripped referee packet).
- **Run a blind referee in a plain web chatbot:** click **Copy blind referee prompt** in the Card modal's **Audit** tab (backed by `GET /t/{thread}/c/{claim}/referee-prompt`; strips `## Notes` and dead ends). Paste it into a fresh chat, then paste the returned `autocrank-verdict` block into `autocrank referee record <thread> <claim>` or the **Record manual referee verdict** drawer inside the Card modal.

---

## 7. External drivers, unattended `cook`, and local token stats

On `autocrank init`, installed subscription CLIs (`claude-code`, `codex-cli`, `agy-cli`, `gemini-cli`) are always preferred over metered API keys (choosing a cross-family CLI for the referee when multiple are installed, and falling back to direct HTTP APIs only when no CLI is present). You can customize drivers in `~/.config/autocrank/drivers.toml`, per-repo `~/.config/autocrank/repos/<repo-key>/drivers.toml`, or `/settings`.

Built-in driver defaults:

```toml
[drivers.claude-code]
kind = "cli"
cmd = ["claude", "-p"]
stdin_prompt = true

[drivers.codex-cli]
kind = "cli"
cmd = ["codex", "exec", "-"]
stdin_prompt = true

[drivers.agy-cli]
kind = "cli"
cmd = ["agy", "--input-format", "stream-json", "--output-format", "stream-json"]
stdin_prompt = true

[drivers.gemini-cli]
kind = "cli"
cmd = ["gemini", "-p", ""]
stdin_prompt = true

[drivers.openai-api]
kind = "openai_compat"
base_url = "https://api.openai.com/v1"
model = "gpt-4.1"
api_key_env = "OPENAI_API_KEY"
max_tokens = 4096

[drivers.gemini-api]
kind = "openai_compat"
base_url = "https://generativelanguage.googleapis.com/v1beta/openai"
model = "gemini-2.5-pro"
api_key_env = "GEMINI_API_KEY"
max_tokens = 4096

[drivers.anthropic-api]
kind = "anthropic"
model = "claude-sonnet-4-20250514"
api_key_env = "ANTHROPIC_API_KEY"
max_tokens = 4096

[drivers.ollama-local]
kind = "openai_compat"
base_url = "http://127.0.0.1:11434/v1"
model = "qwen2.5:32b"
max_tokens = 4096
```

Unattended CLI `cook` and Board **Cook** run inside isolated Git worktrees under `.autocrank-worktrees/`, enforce a per-step timeout, and use the scoped `fix` prompt on `RefereeGap` and `Falsified` cards. After each step, `autocrank` runs bound checks and a locked-down fresh-context referee (with optional cross-family `--second-opinion-driver` verification when a card passes after prior `GAP`/`FAIL` attempts). Runs halt on `ABSTAIN` or `A -> B -> A` oscillation, block `.evidence/`, `sources.toml`, and excerpt tampering, revert unrelated tracked edits, and hold branches in **Review** whenever a worker alters a card's statement, kind, conventions, sources, excerpts, bound checks, or helper files (offering an opt-in **Check statement fidelity** button beside **Land branch** and **Discard branch**):

```bash
autocrank cook --thread main --max-steps 4 \
  --dev-driver claude-code --dev-effort high \
  --referee-driver codex-cli --referee-effort high \
  --second-opinion-driver gemini-cli

# Inspect drift, receipts, and unified diff on the finished branch, then merge safely:
autocrank cook diff cook/main/20261211-120000
autocrank cook merge cook/main/20261211-120000
```

`autocrank cook merge` refuses to run inside `AUTOCRANK_COOK_WORKER=1`, refuses dirty linked worktrees, blocks unauthorized `.evidence/` tampering unconditionally, blocks statement/convention/source/check drift unless `--accept-drift` is passed, records accepted statement revision history when statements change, and cleans up the `.autocrank-worktrees/` checkout (pass `--keep-branch` to retain the local branch ref).

### CLI permissions, what each mode needs, and how to manage them

Different `autocrank` operations need very different levels of CLI access:

| Operation | Needs file writes or shell? | Opt-in required? | What `autocrank` passes |
| --- | --- | --- | --- |
| **Interactive chat** (`next`, `context`, `run-check`, `link`, etc.) | Handled by your own CLI session | No | Nothing; your normal interactive CLI permissions apply. |
| **Blind referee** (`referee run`, Board **Run referee**, `cook` referee step) | **No** (read-only audit) | No | `claude`: `-p --tools "" --strict-mcp-config --disable-slash-commands --setting-sources "" --output-format json --no-session-persistence` + `DISABLE_PROMPT_CACHING=1`<br>`codex`: `--sandbox read-only`<br>`agy`: `--input-format stream-json --output-format stream-json --disable-slash-commands --sandbox --settings '{"agentMode":"","toolPermission":"strict","allowNonWorkspaceAccess":false,"permissions":{"allow":[],"ask":[],"deny":["read_file(*)","write_file(*)","command(*)","read_url(*)","execute_url(*)","mcp(*)"]}}'`<br>`gemini`: `--output-format json --approval-mode plan` |
| **Unattended Dev worker** (`autocrank cook`, Board **Cook** dev/fix step) | **Yes** (edits cards/checks and runs verification scripts headless) | **Yes** (local opt-in; off by default) | See table below. |

Headless Dev workers have no interactive terminal to answer approval prompts. Without an explicit permission flag, non-interactive CLIs either deny `Edit`/`Write`/`Bash` or stay read-only. When you opt in for a workspace, `autocrank` injects the permission flag for the chosen built-in CLI:

| Driver | Auto-injected Dev flag | What it allows | Isolation boundary |
| --- | --- | --- | --- |
| `claude-code` | `claude --dangerously-skip-permissions` (plus `-p --strict-mcp-config --output-format stream-json --verbose`) | File edits and shell commands (`python3`, `lean`, `sage`, `gp`, `autocrank run-check`) without interactive prompts | Isolated git worktree protects your main branch and `.evidence/`, **not** the host filesystem or network. Runs shell commands as your local OS user. |
| `agy-cli` | `agy --dangerously-skip-permissions` (plus `--input-format stream-json --output-format stream-json`) | File edits and shell commands without interactive prompts | Isolated git worktree only; shell commands run as your local OS user. |
| `codex-cli` | `codex --sandbox workspace-write` | File edits and commands inside the worktree | OS-enforced workspace-write sandbox (Landlock/Seatbelt) plus isolated git worktree. |
| `gemini-cli` | `gemini --approval-mode yolo` | File edits and shell commands without interactive prompts | Isolated git worktree only (unless you also configure `--sandbox` in `drivers.toml`). |

#### Your options for managing permissions

1. **Per-workspace first-time opt-in (default):** Unattended Dev permissions start **off** (`allow_unattended_workers = false`). The first time you run Cook in a repository, `autocrank` shows the exact flag for the selected driver and asks you to opt in:
   - **Web UI (Board Cook modal):** check the inline consent box; submitting saves `allow_unattended_workers = true` to your out-of-repo machine config (`~/.config/autocrank/repos/<repo-key>/local.toml`).
   - **CLI (`autocrank cook`):** answer `[y/N]` once on an interactive terminal, or pass `--allow-unattended` once in non-interactive shells.
   - Consent is **never** read from committed `project.toml`, so cloning someone else's repository cannot pre-enable unattended shell execution on your machine.
2. **Global opt-in or per-repo revoke in Settings:** Open **Settings** -> **Drivers & Sync** (or `/settings?section=drivers`) and use **Unattended Cook worker permissions**:
   - Under **Global** (`~/.config/autocrank/settings.toml`), switch to **Allow automatically** if you want all workspaces on this machine opted in.
   - Under **This repo** (out-of-repo `~/.config/autocrank/repos/<repo-key>/local.toml`), allow a single repo or set **Require opt-in** to override a global opt-in and block unattended workers for an untrusted repo.
3. **Narrower custom permissions in `drivers.toml`:** If you do not want `--dangerously-skip-permissions` or `--approval-mode yolo`, configure your own permission flags in `~/.config/autocrank/drivers.toml` or per-repo `~/.config/autocrank/repos/<repo-key>/drivers.toml`. When `autocrank` sees an explicit permission flag on a driver (`--permission-mode`, `--allowedTools`/`--allowed-tools`, `--mode`, `--sandbox`/`-s`, `--approval-mode`, `--yolo`/`-y`), it leaves your flags intact, does **not** inject its default flag, and does not prompt for the default override:

```toml
# Example: restrict Claude Code workers to file tools + specific math runners
[drivers.claude-code]
kind = "cli"
cmd = [
  "claude", "-p",
  "--allowedTools", "Read,Edit,Write,Glob,Grep,Bash(python3 *),Bash(lean *),Bash(autocrank *)"
]
stdin_prompt = true

# Example: run Antigravity workers in a specific execution mode
[drivers.agy-cli]
kind = "cli"
cmd = ["agy", "--input-format", "stream-json", "--output-format", "stream-json", "--mode", "accept-edits"]
stdin_prompt = true

# Example: add OS sandboxing alongside Gemini headless approvals
[drivers.gemini-cli]
kind = "cli"
cmd = ["gemini", "-p", "", "--approval-mode", "yolo", "--sandbox"]
stdin_prompt = true
```

4. **Skip unattended workers completely:** You never have to enable `allow_unattended_workers` to use `autocrank`. Running `autocrank next`, `autocrank context`, `autocrank run-check`, and `autocrank referee run` (CLI or Web **Run referee**) works with zero unattended write/shell permissions.

Every driver invocation (`referee run`, web referee, `cook`, `manuscript verify`) writes a compact JSON record under gitignored `.ledger/runs/` containing raw per-request token counts (`input`, `cache_write`, `cache_read`, `output`), latency, model, effort, and outcome. Inspect totals grouped by `(task_type, model, effort)` anytime:

```bash
autocrank stats
autocrank stats --thread main --json
```
