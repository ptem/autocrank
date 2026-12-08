[Home](./index.md) · [Getting started](./getting-started.md) · [Workflows](./workflows.md) · [Agents](./agents.md) · [Workbench](./workbench.md) · [Sharing](./sharing.md) · [CLI reference](./cli-reference.md)

# Working with agents

`autocrank` does not try to replace your coding agent with an in-browser chat window. Open the **math project folder itself** (e.g. `shimura-cards`) directly in **Antigravity** or **Claude Code**, and keep `autocrank serve` open in a browser beside it.

As your agent edits cards, runs Lean 4 or Python checks, and records verdicts on disk, the browser workbench detects the change via `/api/version` and refreshes automatically.

## 1. Scaffold or refresh the harness pack

`autocrank init` creates the full harness pack automatically. For an existing workspace, run:

```bash
autocrank setup-harness
# Pass --force to overwrite existing AGENTS.md, CLAUDE.md, skills, and hooks:
autocrank setup-harness --force
```

This writes:

- `AGENTS.md` — environment/shell rules, directory map, hard rules, and CLI recipes read by any repo-aware agent.
- `CLAUDE.md` — short pointer to `AGENTS.md` plus the Claude Code slash-skill index.
- `.claude/skills/autocrank-{orient,decompile,referee}/SKILL.md` — slash skills for **Claude Code**.
- `.agents/skills/autocrank-{orient,decompile,referee}/SKILL.md` — identical skills for **Antigravity**.
- `.claude/settings.json` — deterministic `PreToolUse` and `PostToolUse` hooks for Claude Code.
- `.agents/hooks.json` — deterministic `PostToolUse` hook for Antigravity.

## 2. Per-project Nix shells and non-Nix safety

`AGENTS.md` and all three skills instruct agents to resolve `autocrank` and math tools cleanly without ever installing global packages:

1. If `autocrank` and the needed runners (`python3`, `lean`, `pdftoppm`, etc.) are already on `PATH`, run `autocrank ...` directly.
2. Otherwise, if `flake.nix` is present **and `nix` is installed**:
   - Prefer `direnv exec . autocrank ...` when `.direnv/` exists and `direnv` is installed (~50 ms cached).
   - Otherwise run `nix develop --command autocrank ...` (or `nix develop --command bash -c '...'` for heredocs and pipes).
3. On non-Nix machines (`nix` not installed), ignore `flake.nix` and `.envrc` and run native `autocrank` and local runners directly.

## 3. The three built-in skills

In Claude Code invoke these as slash commands (`/autocrank-orient`, `/autocrank-decompile`, `/autocrank-referee`). In Antigravity they load automatically from `.agents/skills/`.

### `autocrank-orient`
Use at the start of any fresh chat so the agent does not burn context reading every file by hand. Runs `autocrank check`, `autocrank next`, `autocrank status`, and `autocrank context <thread> [card]`, checks `routes.toml` and open `?` questions in `notes/scratch.md`, and recommends the next concrete unblocked step without editing files.

### `autocrank-decompile`
Walks the agent through paper decompilation: ingesting a PDF or arXiv paper, rendering dense pages with `source render-page`, reading the PNGs visually, adding shared or thread `conventions.toml` entries with `--source-notation`, saving verbatim excerpts via single-quoted `--stdin` heredocs, creating atomic prose-titled `definition`, `claim`, and `example` cards (`autocrank new-card`), wiring local or cross-thread dependencies, locking fixed statements (`autocrank lock-statement`), binding Python falsification + Lean 4 proofs, and logging printed paper typos in `## Notes`.

### `autocrank-referee`
Runs a strict blind adversarial audit without confirmation bias:

1. Runs zero-token deterministic pre-checks (`autocrank referee precheck <thread> <card>`), blocking broken statement locks, stubs, and handwaves.
2. Never grades a proof inside the chat that drafted it. If a separate CLI or API driver is configured, it runs `autocrank referee run <thread> <card> --driver <driver>`.
3. Otherwise it calls `autocrank prompt referee <thread> <card>` — which automatically strips unhashed `## Notes` and route history, **inlines the actual bound check script source code with line numbers** (including `UNRUN` and `STALE` checks), and inlines cross-thread upstream conventions — passes **only** that prompt packet to a fresh zero-history read-only subagent, and pipes the returned fenced `autocrank-verdict` block into `autocrank referee record`.

## 4. Fast deterministic hooks

Both hook configs call the compiled `autocrank hook` subcommand directly (no `jq` or Python required). They check `PATH` first, then fall back to `direnv exec` if `.direnv/` already exists (~50 ms cached; never invokes slow `nix develop` on file edits, and no-ops cleanly otherwise):

- **Claude Code (`PreToolUse` on `Edit|Write|MultiEdit`):** `autocrank hook claude-pre-edit` blocks direct edits under `.evidence/` with exit code `2` (protecting receipts and statement locks).
- **Claude Code (`PostToolUse` on `Edit|Write|MultiEdit`):** `autocrank hook claude-post-edit` runs `autocrank check` whenever an edit touches `threads/`, `library/`, `conventions.toml`, or `project.toml`, surfacing schema, link, cycle, or broken statement-lock errors immediately.
- **Antigravity (`PostToolUse` on file edit/write tools):** `autocrank hook agy-post-edit` returns `{}` when clean, or returns `overwriteResult` with exact diagnostics if `.evidence/` was edited or `autocrank check` fails.

## 5. Blind refereeing without external API keys

You do not need an Anthropic or OpenAI API key to run blind referee passes:

- **Inside Claude Code or Antigravity:** run `/autocrank-referee` (spawns a fresh read-only subagent with only the stripped referee packet).
- **From the browser workbench:** when no external CLI binary or API key is runnable, the right-rail **Actions** box hides the driver dropdown and shows a single **Copy blind referee prompt** button (backed by `GET /t/{thread}/c/{claim}/referee-prompt`). Paste it into a fresh chat, then paste the `autocrank-verdict` block into `autocrank referee record <thread> <claim>` or the **Record manual referee verdict** drawer in the right rail.

## 6. Optional: external drivers and unattended `cook`

If you want one-click cross-family referee runs or unattended multi-step loops (`autocrank cook`), configure official CLIs, official HTTP APIs, or local OpenAI-compatible endpoints in `~/.config/autocrank/drivers.toml` (or per repo in `drivers.toml`).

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
cmd = ["agy", "-p"]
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

Unattended `cook` runs inside an isolated git worktree under `.autocrank-worktrees/`, enforces a per-step timeout, runs bound checks plus a fresh-context referee after every `develop` step, blocks `.evidence/` tampering, and stops early if consecutive steps make no progress:

```bash
autocrank cook --thread main --max-steps 4 --dev-driver claude-code --referee-driver gemini-cli
```
