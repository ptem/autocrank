# Working with agents

Open your math repository folder itself (such as `my-research`, not `ptem/autocrank`) in Claude Code, OpenAI Codex, or Antigravity, and keep `autocrank serve` open in a browser beside it. As your agent edits cards, runs scripts or Lean 4, and records verdicts on disk, the browser refreshes automatically.

## Quickstart by agent

`autocrank init` (and `autocrank setup-harness --force` after upgrading) commits `AGENTS.md`, `CLAUDE.md`, the seven portable skills, and edit hooks directly inside the math repository so every collaborator gets the same setup on `git clone`.

| Agent | Launch | Loaded automatically | Edit hooks |
| --- | --- | --- | --- |
| Claude Code | `cd my-research && claude` | `CLAUDE.md`, `AGENTS.md`, `.claude/skills/`, `.claude/settings.json` | Yes (blocks `.evidence/` and human-only commands; runs `check` on edit) |
| OpenAI Codex | `cd my-research && codex` (or Codex app) | `AGENTS.md`, `.agents/skills/` | None (follows `AGENTS.md` + `autocrank check` / PR CI) |
| Antigravity | Open `my-research/` workspace | `AGENTS.md`, `.agents/skills/`, `.agents/hooks.json` | Yes (checks `.evidence/` and runs `autocrank check` on edit) |

On Nix workspaces, run `direnv allow` once (or work inside `nix develop`) before launching your agent. On non-Nix machines, agents ignore `flake.nix` and call native `autocrank` and local math tools directly.

### Example opening prompts

- *"Run `autocrank-orient` and tell me which unblocked card to work on next."*
- *"Use `autocrank-ingest` on arXiv `2412.04241` to capture its main theorem as an `SRC` excerpt."*
- *"Use `autocrank-decompile` on pages 76 to 83 of `kott5` and bind Python falsification checks."*
- *"Use `autocrank-explore` in full-cycle sweep mode on open questions from our baseline and return a tiered report."*
- *"Use `autocrank-triage` on this draft preprint and grade each claim on S/A/B/C/D/F."*
- *"Use `autocrank-referee` to run a fresh blind audit on `cocycles/transfer-twist-commutation`."*
- *"Use `autocrank-manuscript` to seed a cross-thread paper from `main/main-theorem` and check slot fidelity."*

## Built-in skills

In Claude Code invoke these as slash commands (`/autocrank-orient`, etc.). In OpenAI Codex and Antigravity they load automatically from `.agents/skills/`.

| Skill | What it does |
| --- | --- |
| `autocrank-orient` | Runs `check`, `next`, `status`, and `context` to find blockers, dead ends, and the next unblocked card without reading every file. |
| `autocrank-ingest` | Default for background papers taken as fact: registers sources, maps shared `conventions.toml`, and captures `SRC` excerpts with zero `claim` cards. |
| `autocrank-decompile` | Unpacks and audits a paper's proofs into atomic `DEF`, `EX`, and `CLAIM` cards with Python/Sage/Lean checks and locked statements. |
| `autocrank-explore` | Runs computationally backed exploration in `threads/<thread>/notes/` without premature cards (supports full-cycle explore + triage sweeps). |
| `autocrank-triage` | Adversarially grades exploration trails, cards, or external drafts (`S / A / B / C / D / F`) via falsification, blind deflation, and prior-art search. |
| `autocrank-referee` | Runs offline prechecks, invokes a fresh blind referee (never in the authoring chat), and records the hash-bound verdict. |
| `autocrank-manuscript` | Seeds and syncs cross-thread `.tex`/`.typ` manuscripts under `manuscripts/<slug>/` and runs per-slot fidelity, proof, and whole-paper audits. |

## Blind refereeing and trust boundaries

Never ask an agent to grade a proof inside the same chat that drafted it. `autocrank referee run <thread> <card>` spawns a fresh CLI process (`claude-code`, `codex-cli`, `agy-cli`, or `gemini-cli`) with no prior chat history inside an empty directory, with file and tool access locked down and `## Notes` plus dead ends stripped from the prompt. On Codex or inside an agent chat without a secondary CLI driver, spawn a fresh read-only subagent with `autocrank prompt referee <thread> <card>`.

Keep in mind what hooks and human-only checks actually enforce. A coding agent on your machine runs under your OS user account. Installed hooks and human-only CLI gates stop an eager agent from editing `.evidence/`, unlocking statements, downgrading claims, or marking PDF excerpts verified by accident, making them workflow guardrails rather than an OS security boundary. `autocrank serve` in local edit mode shares that same single-user loopback boundary (run `autocrank serve --read-only` when you want a live viewer open alongside autonomous runs). Glance at `.evidence/` and `library/excerpts/` in `git diff` or `/sync` before merging.

## Using plain web chatbots (no CLI or API key)

You do not need an API key or coding-agent CLI to discuss cards or run blind audits. To discuss or draft a card, open it in the Card modal and click **Copy card context** in **Audit** (or run `autocrank prompt --role context <thread> <card>`), then paste the packet into ChatGPT, Claude.ai, or Gemini web.

To run a blind referee in a web chat, open a fresh conversation, click **Copy blind referee prompt** (which strips notes and dead ends), and paste the returned `autocrank-verdict` block into **Record manual referee verdict** or `autocrank referee record <thread> <card>`.

## Unattended batch runner (`Cook`), drivers, and permissions

Once several unblocked frontier cards are ready, `autocrank cook` (and Board **Cook**) runs bounded prove-and-referee loops inside isolated git worktrees under `.autocrank-worktrees/`, with optional cross-family second opinions:

```bash
autocrank cook --thread main --max-steps 4 \
  --dev-driver claude-code --referee-driver codex-cli
autocrank cook diff cook/main/20261211-120000
autocrank cook merge cook/main/20261211-120000
```

Unattended worker edits start off by default (`allow_unattended_workers = false`) and are never read from committed `project.toml`. Runner billing also defaults to `quota_only` (`driver_billing = "quota_only"`), stripping ambient API keys from subscription CLIs and blocking metered HTTP API or BYOK drivers unless you explicitly opt in via **Settings -> Drivers & Sync**, `--allow-api-billing`, or `AUTOCRANK_ALLOW_API_BILLING=1`. When a worker alters a card's statement, conventions, sources, or check scripts, or returns `ABSTAIN`, `autocrank` holds the branch in **Review** instead of auto-landing it.

Full `drivers.toml` defaults, billing-guard rules, exact per-driver Cook permission flags, custom tool allowlists, and `AUTOCRANK_*` environment variables are in [Install, config, and permissions reference](./ref-config.md). You can inspect local per-run token usage anytime with `autocrank stats`.
