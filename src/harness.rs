use crate::merkle::evaluate_workspace;
use crate::model::EpistemicState;
use crate::workspace::Workspace;
use anyhow::Result;
use serde_json::Value;
use std::fs;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Default)]
pub struct HarnessWriteReport {
    pub written: Vec<PathBuf>,
    pub skipped: Vec<PathBuf>,
}

/// Scaffold repo-native instructions, portable skills (Claude Code, OpenAI Codex, Antigravity),
/// and fast deterministic hooks inside an `autocrank` workspace.
pub fn write_harness_files(
    root: &Path,
    project_name: &str,
    force: bool,
) -> Result<HarnessWriteReport> {
    let mut report = HarnessWriteReport::default();

    let agents_md = default_agents_md(project_name);
    let claude_md = default_claude_md();
    let files: Vec<(&str, &str)> = vec![
        ("AGENTS.md", agents_md.as_str()),
        ("CLAUDE.md", claude_md.as_str()),
        (
            ".claude/skills/autocrank-orient/SKILL.md",
            skill_orient_md(),
        ),
        (
            ".claude/skills/autocrank-decompile/SKILL.md",
            skill_decompile_md(),
        ),
        (
            ".claude/skills/autocrank-referee/SKILL.md",
            skill_referee_md(),
        ),
        (".claude/settings.json", claude_settings_json()),
        (
            ".agents/skills/autocrank-orient/SKILL.md",
            skill_orient_md(),
        ),
        (
            ".agents/skills/autocrank-decompile/SKILL.md",
            skill_decompile_md(),
        ),
        (
            ".agents/skills/autocrank-referee/SKILL.md",
            skill_referee_md(),
        ),
        (".agents/hooks.json", agy_hooks_json()),
    ];

    for (rel, content) in files {
        let dest = root.join(rel);
        if dest.exists() && !force {
            report.skipped.push(dest);
            continue;
        }
        if let Some(parent) = dest.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::write(&dest, content)?;
        report.written.push(dest);
    }

    Ok(report)
}

pub fn default_claude_md() -> String {
    r#"Read and follow `AGENTS.md` for all `autocrank` rules, CLI commands, and workflows.

Repo skills in `.claude/skills/`:
- `/autocrank-orient` — cheap orientation dump, active blockers, and next-step recommendation
- `/autocrank-decompile` — visual PDF page decompilation into conventions, excerpts, atomic cards, and Lean 4/Python checks
- `/autocrank-referee` — blind fresh-context adversarial proof audit and Merkle-bound verdict recording
"#
    .to_string()
}

pub fn default_agents_md(project_name: &str) -> String {
    format!(
        r#"# {project_name} — Agent Instructions (`autocrank`)

This repository is managed by `autocrank`. All epistemic claim states are derived from
SHA-256 Merkle hashes and CLI-owned receipts in `.evidence/`.

## Environment & workspace navigation

- **Running `autocrank` and math tools (Nix + non-Nix safe):**
  1. If `autocrank` and the needed math/PDF tools (`python3`, `lean`, `sage`, `gp`, `pdftoppm`, `pdftotext`, `pdflatex`, `typst`) are already on `PATH`, run `autocrank ...` directly.
  2. Otherwise, if `flake.nix` is present **and `nix` is installed**:
     - If `.direnv/` exists and `direnv` is on `PATH`, prefer `direnv exec . autocrank ...` (fast cached project shell).
     - Otherwise run `nix develop --command autocrank ...` (or `nix develop --command bash -c '...'` for pipelines/heredocs).
     - Always run `run-check`, `source add`, `source render-page`, and `compile-pdf` through the project shell whenever those runners live in `flake.nix`. Do not install packages globally.
  3. On non-Nix machines (`nix` not installed), ignore `flake.nix`/`.envrc` and use native `autocrank` and local runners directly.
- **Directory map:**
  - `project.toml` — project config, runners, optional `theme = "balmer"`
  - `conventions.toml` — optional workspace-wide shared notation inherited by all threads
  - `threads/<thread>/cards/*.md` — atomic cards (`kind = "claim" | "definition" | "example" | "reference"`; `## Statement`/`## Definition`/`## Example` + `## Proof` hashed; `## Notes` unhashed)
  - `threads/<thread>/conventions.toml` — thread-local notation additions or overrides, KaTeX macros, and `source_notation` mappings
  - `threads/<thread>/routes.toml` — active strategies and logged dead ends
  - `threads/<thread>/checks/` & `formal/` — Python/Sage/PARI/Lean 4 checks bound in card frontmatter
  - `threads/<thread>/notes/` — `scratch.md` and full `.tex`/`.typ` manuscripts
  - `library/index.toml` & `library/excerpts/` — registered papers and verified theorem excerpts
  - `.evidence/` — CLI-owned JSON receipts and statement locks (read-only for agents)
- **Live browser sync:** The user may already have `autocrank serve` open beside you. Your file edits
  and CLI receipt updates sync to the browser automatically; do not start another server unless asked.

## Hard rules

1. **Never edit `.evidence/` directly.** Only `autocrank run-check`, `autocrank referee run/record`,
   `autocrank lock-statement`, `autocrank manuscript verify`, and `autocrank verify` write receipts.
2. **Orient cheaply at session start:** run `autocrank next` (deterministic bottom-up frontier of
   unblocked cards) plus `autocrank context <thread> [card]` and `autocrank check` instead of reading
   every file manually.
3. **Never self-referee in the same chat session:** if you drafted or edited a card in the current
   conversation, do NOT grade your own proof with `autocrank referee record --verdict PASS`. Always
   run `autocrank referee run <thread> <card> --driver <driver>` (fresh process, zero chat history)
   or pass `autocrank prompt referee <thread> <card>` to a fresh zero-history subagent.
4. **Respect statement locks:** if a card is statement-locked (`LOCKED`), do NOT alter `## Statement`
   (or `## Definition`) without explicit user approval and `autocrank lock-statement --unlock`.
   Breaking a lock fails `autocrank check` and blocks verification.
5. **Two-stage funnel, card kinds, and clean titles:** keep rough brainstorming and hunches in
   `threads/<thread>/notes/scratch.md` or a card's unhashed `## Notes` section. Promote to `cards/`
   via `autocrank new-card <thread> "<title>" [--kind claim|definition|example|reference]` once concrete:
   - `claim` (default) — theorems, lemmas, propositions **this project proves** (requires checks + blind referee).
   - `definition` — multi-paragraph setups/constructions hashed into downstream `deps` (no proof/referee required).
   - `example` — worked examples, toy models, or computational experiments with bound scripts.
   - `reference` — adopted external theorems/lemmas **taken as given from cited literature** (hashed into downstream `deps` so referees check hypothesis matching, never enters `Needs referee` or `autocrank next`). Use `autocrank suspect <thread> <card>` if you later question a reference — never mutate external theorems into project `claim` cards unless you are explicitly proving/formalizing them yourself.
   Keep card titles in clean prose (put dense formulas and heavy TeX inside `## Statement`, not the title).
6. **Preserve working intuition before ending a chat:** `## Statement`/`## Definition`/`## Example`,
   `## Proof`, and `proof_file` are Merkle-hashed; `## Notes` is excluded. Before closing a long chat,
   distill key heuristics, source errata, or open `?` questions into `## Notes` or `notes/scratch.md`.
7. **Use CLI helpers for metadata, shared conventions, and cross-thread links:** put shared workspace
   notation in root `conventions.toml` (`autocrank convention add --shared ...`), thread-specific
   overrides in `threads/<thread>/conventions.toml`, and wire local or cross-thread dependencies via
   `autocrank link <thread> <card> --dep <card-or-other-thread/card> --source ... --conv ...`.
8. **Honest source provenance, bulk import & visual reading:** register papers via
   `autocrank source add <arxiv-id|https://...pdf|local.pdf|dir/>...` (accepts multiple targets or a whole folder of PDFs; discover verbatim arXiv theorems with
   `autocrank source find-theorem "<statement>"`). To hydrate missing PDFs after `git clone`, run `autocrank source fetch` (or `autocrank source fetch --from <dir>` to match private local PDFs by SHA-256 regardless of filename, or `autocrank source attach <id> <file.pdf>` — never hand-copy into `library/blobs/`). For dense PDFs without `.tex`, render pages with
   `autocrank source render-page <source> <pages> --dpi 180` and read the PNGs visually rather than
   trusting `pdftotext`. Capture load-bearing statements with a single-quoted heredoc so TeX backslashes
   are never shell-escaped: `autocrank source add-excerpt <source> "<title>" --pages "..." --stdin <<'EOF'`.
   **Excerpt verification is human-only:** leave newly transcribed excerpts in `draft`/`ocr_unverified` status and pause for the repository owner to verify them in an interactive terminal (`autocrank source verify-excerpt`) or `autocrank serve`. Never run `source verify-excerpt` or flip `status = "verified"` yourself.
9. **Separate check scopes & Lean axiom hygiene:** tag scripts in card frontmatter as `falsification`
   (actively tries to break the claim on small/boundary/non-abelian cases with non-trivial actions),
   `sanity` (auxiliary check or example computation), or `formal_proof` (Lean 4 target; forbid
   `sorry`/`admit`/custom axioms and verify `#print axioms` stays within `propext`, `Quot.sound`,
   `Classical.choice`). Bound check script sources are inlined into blind referee prompts for audit.
10. **Log dead ends, parked routes, and source typos:** whenever an approach stalls or a paper has a
    printed typo, record the concrete obstruction or counterexample in `routes.toml` via
    `autocrank route add/set` and in the affected card's `## Notes`.
11. **Whole-manuscript seam check & team sync:** before sharing or submitting a `.tex`/`.typ` writeup, run
    `autocrank manuscript precheck <thread> notes/<paper>.tex` and
    `autocrank manuscript verify <thread> notes/<paper>.tex` to audit the standalone draft with zero
    card side context. To sync with collaborators over Git without `.evidence/` or TOML registry
    conflicts, use `autocrank sync` (never force-push or hand-edit `.evidence/` during a merge).

## Workflows & repo skills

Portable skills are installed in both `.claude/skills/` (Claude Code) and `.agents/skills/` (OpenAI Codex & Antigravity):

- **`autocrank-orient`** (`/autocrank-orient`): Run `autocrank check` and `autocrank context <thread>`,
  surface active blockers and open `?` questions, and recommend the next claim or action.
- **`autocrank-decompile`** (`/autocrank-decompile`): Paper Decompilation mode — ingest a PDF/arXiv paper,
  render dense pages visually, build a refactored `conventions.toml` Rosetta stone with `--source-notation`,
  save verbatim excerpts via `--stdin`, split into atomic prose-titled cards, and bind Lean 4 + Python checks.
- **`autocrank-referee`** (`/autocrank-referee`): Blind Adversarial Referee — run prechecks, invoke a fresh
  zero-history reviewer (`autocrank referee run` or `autocrank prompt referee` in a fresh read-only subagent),
  and record the verdict via `autocrank referee record`.

### Original research loop

- **Scout:** Run `autocrank context <thread>` first so you do not repeat logged dead ends. Map 3 to 5
  candidate routes in `notes/scratch.md` (`autocrank route add`) with cheapest falsification tests.
- **Falsify:** Try to break the claim on small, boundary, or degenerate cases. Bind a runnable script
  under `threads/<thread>/checks/` with `kind = "falsification"` and run `autocrank run-check`.
- **Develop:** Develop the proof in `## Proof` (or `proof_file` `.tex`, or `formal/*.lean`), then run
  `autocrank check` and `autocrank run-check <thread> <claim>`.
- **Referee (fresh context ONLY):** Run `autocrank-referee` — bug-report-only review, never rewrite.
"#
    )
}

pub fn skill_orient_md() -> &'static str {
    r#"---
name: autocrank-orient
description: "Orient cheaply in an autocrank mathematics repository using autocrank check, autocrank status, and autocrank context; summarize active blockers, open questions, and recommend the next concrete step."
---

# Orient in an `autocrank` workspace

Use this skill at the start of a session or before switching threads/cards.
Stay read-only during orientation unless the user asks for an edit.

## Steps

1. **Shell check:** If `autocrank` is not on `PATH` and both `flake.nix` and `nix` are present, prefix
   `autocrank` commands with `direnv exec .` (when `.direnv/` exists and `direnv` is installed) or
   `nix develop --command` (e.g. `nix develop --command autocrank check`). On non-Nix machines, run `autocrank` directly.
2. Run `autocrank check`, `autocrank next`, and `autocrank status` from the repository root.
3. For the active thread (or a specific card), run `autocrank context <thread> [card]`
   instead of reading every card file by hand.
4. Check `threads/<thread>/routes.toml` and any open `?` questions in `threads/<thread>/notes/scratch.md`.
5. Report concisely:
   - Current epistemic state of active cards and any structural/taint blockers.
   - Logged dead ends or source errata so we do not repeat refuted work.
   - The single highest-leverage next action (e.g. falsify, formal check, blind referee, or decompile next section).
"#
}

pub fn skill_decompile_md() -> &'static str {
    r#"---
name: autocrank-decompile
description: "Decompile a dense mathematics paper (PDF or arXiv source) into autocrank conventions with source_notation mappings, verbatim excerpts, atomic prose-titled claim cards, and runnable Lean 4 or Python falsification checks."
---

# Paper Decompilation (`autocrank`)

Use this skill when unpacking a dense theorem/lemma chain from a PDF or arXiv paper into
atomic, Merkle-tracked claim cards with refactored notation and machine-checked evidence.

## Steps

0. **Shell check:** If `flake.nix` and `nix` are present and `autocrank`, `pdftoppm`, `python3`, or `lean` are not on `PATH`,
   run commands inside the project shell (`direnv exec . autocrank ...` if `.direnv/` + `direnv` exist, else
   `nix develop --command autocrank ...` or `nix develop --command bash -c '...'` for heredocs). On non-Nix machines, run natively.
1. **Ingest the source:**
   - Register the paper with `autocrank source add <arxiv-id|https://...pdf|local.pdf> --id <slug> --citation "..."`.
   - If the paper only has a PDF (no arXiv `.tex`), render target pages to PNG:
     `autocrank source render-page <slug> <page-or-range> --dpi 180`
   - Visually inspect the rendered PNGs directly. Never trust `pdftotext` alone for subscripts, accents, or commutative diagrams.
2. **Build the notation Rosetta stone (`conventions.toml`):**
   - If the paper's notation is overloaded or hard to read, introduce clean canonical symbols in `conventions.toml`
     and record the paper's original symbol via `--source-notation`:
     `autocrank convention add <thread> <key> --symbol '$...$' --def '...' --source-notation '<paper symbol and section>'`
   - Keep definitions crisp and verify KaTeX syntax (avoid invalid brace-less superscripts like `\,^{(x)}`; use `\,{}^{(x)}`).
3. **Capture verbatim load-bearing excerpts:**
   - Always use `--stdin` with a single-quoted heredoc so TeX escapes (`\beta`, `\tau`, `\rho`) are never mangled:
     ```bash
     autocrank source add-excerpt <slug> "<Section & lemma title>" --pages "77-83" --stdin <<'EOF'
     ...
     EOF
     ```
   - Leave new or edited excerpts in `draft` / `ocr_unverified` status and pause for the repository owner to confirm them against the source PDF (via `autocrank serve` or an interactive terminal). Never run `autocrank source verify-excerpt` or set `status = "verified"` yourself.
4. **Split into atomic, prose-titled cards (choose Reference Import vs Decompile to Audit):**
   - **Reference import (default when adopting published/background literature to build new results on top of):**
     - `autocrank new-card <thread> "<clean prose title>" --kind definition` for adopted setups/objects
     - `autocrank new-card <thread> "<clean prose title>" --kind reference` for adopted external theorems/lemmas taken as given (no `## Proof`, never enters `Needs referee` or `autocrank next`, zero referee token burn)
     - Only create `kind = "claim"` cards for the **new** lemmas/theorems this project is proving.
   - **Decompile to audit (when explicitly auditing, verifying, or formalizing a paper's own proofs line by line):**
     - `autocrank new-card <thread> "<clean prose title>" --kind definition` for setups/constructions
     - `autocrank new-card <thread> "<clean prose title>"` (default `claim`) for theorems/lemmas you are auditing/proving
     - `autocrank new-card <thread> "<clean prose title>" --kind example` for worked computations/toy models
   - Keep titles readable in plain prose (no raw ASCII TeX clutter in titles); put exact formulas in `## Statement` / `## Definition` / `## Example` and `## Proof`.
   - Wire local or cross-thread dependencies (`other-thread/card`), excerpts, and conventions using `autocrank link <thread> <card> --dep ... --source <slug>#<excerpt> --conv ...`.
   - Lock fixed theorem statements against silent drift with `autocrank lock-statement <thread> <card>`.
5. **Bind computational falsification and/or formal Lean 4 checks:**
   - Write a fast Python script under `threads/<thread>/checks/` (`kind = "falsification"`) that tests the exact formula on
     non-trivial finite/non-abelian cases and explicitly checks any suspected paper typo.
   - Where an algebraic/cohomological identity can be isolated cleanly, write a standalone Lean 4 file (`checks/*.lean`,
     `kind = "formal_proof"`) with zero `sorry`/`admit`/custom axioms.
   - Run `autocrank run-check <thread> <claim>` and `autocrank check` to record receipts and verify DAG integrity.
6. **Log paper errata explicitly:**
   - If a formula in the printed paper has a typo or silent re-indexing, prove the discrepancy via counterexample or Lean witness
     and document the exact page/line discrepancy in the claim's `## Notes` (unhashed) and `routes.toml` if relevant.
"#
}

pub fn skill_referee_md() -> &'static str {
    r#"---
name: autocrank-referee
description: "Run a strict blind adversarial referee pass on an autocrank claim card using a fresh zero-history context and record the Merkle-bound verdict."
---

# Blind Adversarial Referee (`autocrank`)

Use this skill to audit a claim card's proof adversarially without confirmation bias.

## Hard rule

Never grade a proof you drafted or edited in the current conversation history.
The referee MUST run in a fresh zero-history process or subagent and see ONLY the blind prompt packet.

## Steps

0. **Shell check:** If `autocrank` is not on `PATH` and both `flake.nix` and `nix` are present, prefix commands below with
   `direnv exec .` (if `.direnv/` + `direnv` exist) or `nix develop --command` (use `bash -c '...'` when piping verdicts on stdin).
1. Run `autocrank referee precheck <thread> <claim>` to catch mechanical blockers first
   (missing checks, `sorry` markers, unverified excerpts, or broken links).
2. Choose the strongest isolated execution path:
   - **Preferred (external CLI/API configured):** check `autocrank doctor`; if a separate or cross-family
     driver is available (e.g. `claude-code`, `codex-cli`, `gemini-cli`), run
     `autocrank referee run <thread> <claim> --driver <driver>` (this spawns a fresh zero-history subprocess).
   - **Harness-native (Claude Code / OpenAI Codex / Antigravity without separate CLI):**
     a. Generate the blind prompt packet (automatically strips unhashed `## Notes` and route history,
        and inlines bound check script sources with line numbers plus cross-thread upstream conventions):
        `autocrank prompt referee <thread> <card>`
     b. Spawn a **fresh, zero-history, read-only subagent** and paste the ENTIRE prompt packet inline
        into the subagent's initial prompt. Explicitly forbid tool calls: tell the subagent that all
        relevant statements, proofs, conventions, excerpts, and numbered check scripts are already
        inlined, so it MUST complete the audit in a single turn with zero tool calls and end with the
        fenced `autocrank-verdict` block (including `PROOF_AUDIT`, `CHECK_AUDIT`, `EXCERPT_COVERAGE`,
        `CRITICAL_ERRORS`, `GAPS`, `UNUSED_HYPOTHESES`, and `SUMMARY`). Do not give it our scratch
        notes or chat history.
     c. Pipe the subagent's verdict output directly into:
        `autocrank referee record <thread> <card> --reviewer "<model-or-harness>"`
3. Never rewrite the proof inside the referee step. If the verdict is `GAP` or `FAIL`, present the
   concrete defects so the author or a separate development turn can address them.
"#
}

pub fn claude_settings_json() -> &'static str {
    r#"{
  "hooks": {
    "PreToolUse": [
      {
        "matcher": "Edit|Write|MultiEdit",
        "hooks": [
          {
            "type": "command",
            "command": "sh -c 'PATH=\"$HOME/.nix-profile/bin:$HOME/.cargo/bin:$PATH\"; if command -v autocrank >/dev/null 2>&1; then exec autocrank hook claude-pre-edit; elif [ -d .direnv ] && command -v direnv >/dev/null 2>&1; then exec direnv exec . autocrank hook claude-pre-edit; fi; exit 0'"
          }
        ]
      },
      {
        "matcher": "Bash",
        "hooks": [
          {
            "type": "command",
            "command": "sh -c 'PATH=\"$HOME/.nix-profile/bin:$HOME/.cargo/bin:$PATH\"; if command -v autocrank >/dev/null 2>&1; then exec autocrank hook claude-pre-bash; elif [ -d .direnv ] && command -v direnv >/dev/null 2>&1; then exec direnv exec . autocrank hook claude-pre-bash; fi; exit 0'"
          }
        ]
      }
    ],
    "PostToolUse": [
      {
        "matcher": "Edit|Write|MultiEdit",
        "hooks": [
          {
            "type": "command",
            "command": "sh -c 'PATH=\"$HOME/.nix-profile/bin:$HOME/.cargo/bin:$PATH\"; if command -v autocrank >/dev/null 2>&1; then exec autocrank hook claude-post-edit; elif [ -d .direnv ] && command -v direnv >/dev/null 2>&1; then exec direnv exec . autocrank hook claude-post-edit; fi; exit 0'"
          }
        ]
      }
    ]
  }
}
"#
}

pub fn agy_hooks_json() -> &'static str {
    r#"{
  "autocrank-check": {
    "PostToolUse": [
      {
        "matcher": "edit_file|write_file|replace_file_content|multi_replace_file_content|write_to_file",
        "hooks": [
          {
            "type": "command",
            "command": "sh -c 'PATH=\"$HOME/.nix-profile/bin:$HOME/.cargo/bin:$PATH\"; if command -v autocrank >/dev/null 2>&1; then exec autocrank hook agy-post-edit; elif [ -d ../.direnv ] && command -v direnv >/dev/null 2>&1; then exec direnv exec .. autocrank hook agy-post-edit; elif [ -d .direnv ] && command -v direnv >/dev/null 2>&1; then exec direnv exec . autocrank hook agy-post-edit; else printf \"%s\\n\" \"{}\"; fi'",
            "timeout": 10
          }
        ]
      }
    ]
  }
}
"#
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditHookEvent {
    ClaudePre,
    ClaudePreBash,
    ClaudePost,
    AgyPost,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HookOutcome {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

fn extract_hook_path(v: &Value) -> Option<String> {
    // Claude Code payload: {"tool_input": {"file_path": "..."}}
    if let Some(ti) = v.get("tool_input") {
        for key in ["file_path", "path"] {
            if let Some(s) = ti.get(key).and_then(|x| x.as_str())
                && !s.trim().is_empty()
            {
                return Some(s.to_string());
            }
        }
    }
    // Antigravity payload: {"toolCall": {"args": {"Path": "..." | "TargetFile": "..."}}}
    if let Some(args) = v.get("toolCall").and_then(|tc| tc.get("args")) {
        for key in ["Path", "TargetFile", "path", "file_path"] {
            if let Some(s) = args.get(key).and_then(|x| x.as_str())
                && !s.trim().is_empty()
            {
                return Some(s.to_string());
            }
        }
    }
    None
}

fn find_ws_root_upward(start: &Path) -> Option<PathBuf> {
    let mut cur = if start.is_dir() {
        start.to_path_buf()
    } else {
        start.parent()?.to_path_buf()
    };
    loop {
        if cur.join("project.toml").is_file() {
            return Some(cur);
        }
        if !cur.pop() {
            return None;
        }
    }
}

fn normalize_lexical(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in p.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

fn rel_to_workspace(target: &Path, ws_root: &Path) -> Option<PathBuf> {
    if let Ok(rel) = target.strip_prefix(ws_root) {
        return Some(rel.to_path_buf());
    }
    if let (Ok(tc), Ok(wc)) = (target.canonicalize(), ws_root.canonicalize())
        && let Ok(rel) = tc.strip_prefix(&wc)
    {
        return Some(rel.to_path_buf());
    }
    None
}

fn is_evidence_path(rel: &Path) -> bool {
    rel.components()
        .any(|c| matches!(c, Component::Normal(s) if s == ".evidence"))
}

fn is_excerpt_path(rel: &Path) -> bool {
    let mut comps = rel.components();
    matches!(comps.next(), Some(Component::Normal(a)) if a == "library")
        && matches!(comps.next(), Some(Component::Normal(b)) if b == "excerpts")
}

fn text_sets_verified_status(text: &str) -> bool {
    text.lines().any(|line| {
        if let Some((lhs, rhs)) = line.split_once('=') {
            let key = lhs.trim();
            let val = rhs
                .split('#')
                .next()
                .unwrap_or("")
                .trim()
                .trim_matches(|c: char| matches!(c, '"' | '\''));
            key.eq_ignore_ascii_case("status") && val.eq_ignore_ascii_case("verified")
        } else {
            false
        }
    })
}

fn edit_payload_sets_verified_status(v: &Value) -> bool {
    if let Some(ti) = v.get("tool_input") {
        for key in ["content", "new_string"] {
            if ti
                .get(key)
                .and_then(|x| x.as_str())
                .is_some_and(text_sets_verified_status)
            {
                return true;
            }
        }
        if let Some(edits) = ti.get("edits").and_then(|x| x.as_array())
            && edits.iter().any(|e| {
                e.get("new_string")
                    .and_then(|x| x.as_str())
                    .is_some_and(text_sets_verified_status)
            })
        {
            return true;
        }
    }
    false
}

fn bash_command_block_reason(cmd: &str) -> Option<&'static str> {
    let low = cmd.to_ascii_lowercase();
    if low.contains("verify-excerpt") {
        return Some(
            "Blocked by autocrank hook: `autocrank source verify-excerpt` is human-only. Leave new excerpts as `draft` or `ocr_unverified` and pause for the repository owner to verify them against the source PDF.\n",
        );
    }
    if low.contains("library/excerpts") && low.contains("verified") {
        return Some(
            "Blocked by autocrank hook: do not mark `library/excerpts/` entries as `verified` from a shell command. Excerpt verification is human-only.\n",
        );
    }
    if low.contains(".evidence") {
        let mutates = low.contains('>')
            || low.contains("tee ")
            || low.contains("rm ")
            || low.contains("mv ")
            || low.contains("cp ")
            || low.contains("sed -i")
            || low.contains("perl -i")
            || low.contains("truncate ")
            || low.contains("dd ")
            || low.contains("python");
        if mutates {
            return Some(
                "Blocked by autocrank hook: never mutate `.evidence/` directly via shell commands. Use `autocrank run-check`, `autocrank referee record`, `autocrank manuscript verify`, or `autocrank verify`.\n",
            );
        }
    }
    None
}

fn is_checked_workspace_path(rel: &Path) -> bool {
    let mut comps = rel.components();
    match comps.next() {
        Some(Component::Normal(first)) => {
            first == "threads"
                || first == "library"
                || first == "project.toml"
                || first == "conventions.toml"
        }
        _ => false,
    }
}

fn collect_check_errors(ws_root: &Path, edited_rel: &Path) -> Vec<String> {
    let in_merge = ws_root.join(".git/MERGE_HEAD").is_file();
    if in_merge {
        // While resolving a multi-file merge conflict one file at a time, only validate that
        // the file just edited no longer contains raw Git conflict markers.
        let p = ws_root.join(edited_rel);
        if p.is_file()
            && let Ok(text) = fs::read_to_string(&p)
            && crate::merge::has_conflict_markers(&text)
        {
            return vec![format!(
                "{}: still contains unresolved Git conflict markers (`<<<<<<<`)",
                edited_rel.display()
            )];
        }
        return Vec::new();
    }
    let mut errs: Vec<String> = crate::merge::scan_workspace_conflict_markers(ws_root)
        .into_iter()
        .map(|f| format!("{f}: unresolved Git conflict markers (`<<<<<<<`)"))
        .collect();
    let ws = match Workspace::load(ws_root) {
        Ok(w) => w,
        Err(e) => {
            errs.push(format!("workspace load failed: {e:#}"));
            return errs;
        }
    };
    let ws_eval = evaluate_workspace(&ws);
    errs.extend(ws_eval.diagnostics.clone());
    for (slug, te) in &ws_eval.threads {
        for (cid, st) in &te.states {
            if st.state == EpistemicState::Cycle {
                errs.push(format!("{slug}/{cid}: dependency cycle"));
            }
        }
    }
    errs
}

/// Evaluate a deterministic harness hook payload (pure/testable; never calls `process::exit`).
pub fn evaluate_hook(
    event: EditHookEvent,
    stdin_payload: &str,
    fallback_cwd: &Path,
) -> HookOutcome {
    let ok_noop = |ev: EditHookEvent| match ev {
        EditHookEvent::AgyPost => HookOutcome {
            exit_code: 0,
            stdout: "{}\n".to_string(),
            stderr: String::new(),
        },
        EditHookEvent::ClaudePre | EditHookEvent::ClaudePreBash | EditHookEvent::ClaudePost => {
            HookOutcome {
                exit_code: 0,
                stdout: String::new(),
                stderr: String::new(),
            }
        }
    };

    let parsed: Value = match serde_json::from_str(stdin_payload) {
        Ok(v) => v,
        Err(_) => return ok_noop(event),
    };

    if event == EditHookEvent::ClaudePreBash {
        if let Some(cmd) = parsed
            .get("tool_input")
            .and_then(|ti| ti.get("command"))
            .and_then(|c| c.as_str())
            && let Some(reason) = bash_command_block_reason(cmd)
        {
            return HookOutcome {
                exit_code: 2,
                stdout: String::new(),
                stderr: reason.to_string(),
            };
        }
        return ok_noop(event);
    }

    let Some(raw_path) = extract_hook_path(&parsed) else {
        return ok_noop(event);
    };

    let cwd = parsed
        .get("cwd")
        .and_then(|c| c.as_str())
        .filter(|s| !s.trim().is_empty())
        .map_or_else(|| fallback_cwd.to_path_buf(), PathBuf::from);

    let raw_p = PathBuf::from(&raw_path);
    let abs_target = normalize_lexical(&if raw_p.is_absolute() {
        raw_p
    } else {
        cwd.join(raw_p)
    });

    let ws_root = find_ws_root_upward(&abs_target).or_else(|| find_ws_root_upward(&cwd));
    let Some(ws_root) = ws_root else {
        return ok_noop(event);
    };
    let ws_root = normalize_lexical(&ws_root);
    let Some(rel) = rel_to_workspace(&abs_target, &ws_root) else {
        return ok_noop(event);
    };

    match event {
        EditHookEvent::ClaudePreBash => unreachable!("handled before path extraction"),
        EditHookEvent::ClaudePre => {
            if is_evidence_path(&rel) {
                HookOutcome {
                    exit_code: 2,
                    stdout: String::new(),
                    stderr: "Blocked by autocrank hook: never edit `.evidence/` directly. Use `autocrank run-check`, `autocrank referee record`, `autocrank manuscript verify`, or `autocrank verify`.\n".to_string(),
                }
            } else if is_excerpt_path(&rel) && edit_payload_sets_verified_status(&parsed) {
                HookOutcome {
                    exit_code: 2,
                    stdout: String::new(),
                    stderr: "Blocked by autocrank hook: excerpt verification is human-only. Do not set `status = \"verified\"` in `library/excerpts/`; leave the excerpt as `draft`/`ocr_unverified` and pause for the repository owner.\n".to_string(),
                }
            } else {
                ok_noop(event)
            }
        }
        EditHookEvent::ClaudePost => {
            if !is_checked_workspace_path(&rel) {
                return ok_noop(event);
            }
            let errs = collect_check_errors(&ws_root, &rel);
            if errs.is_empty() {
                ok_noop(event)
            } else {
                let mut msg = format!(
                    "autocrank check failed after editing `{}`:\n",
                    rel.display()
                );
                for e in errs.iter().take(12) {
                    msg.push_str(&format!("  [ERROR] {e}\n"));
                }
                HookOutcome {
                    exit_code: 2,
                    stdout: String::new(),
                    stderr: msg,
                }
            }
        }
        EditHookEvent::AgyPost => {
            if is_evidence_path(&rel) {
                let obj = serde_json::json!({
                    "overwriteResult": "ERROR (autocrank hook): Direct edit to `.evidence/` is forbidden. Revert this file and use `autocrank run-check`, `autocrank referee record`, or `autocrank verify` instead."
                });
                return HookOutcome {
                    exit_code: 0,
                    stdout: format!("{obj}\n"),
                    stderr: String::new(),
                };
            }
            if !is_checked_workspace_path(&rel) {
                return ok_noop(event);
            }
            let errs = collect_check_errors(&ws_root, &rel);
            if errs.is_empty() {
                ok_noop(event)
            } else {
                let body = errs
                    .iter()
                    .take(12)
                    .map(|e| format!("- {e}"))
                    .collect::<Vec<_>>()
                    .join("\n");
                let obj = serde_json::json!({
                    "overwriteResult": format!("Edit to `{}` applied, but `autocrank check` reported errors:\n{}", rel.display(), body)
                });
                HookOutcome {
                    exit_code: 0,
                    stdout: format!("{obj}\n"),
                    stderr: String::new(),
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::VerificationMode;
    use crate::workspace::init_workspace;
    use tempfile::tempdir;

    #[test]
    fn harness_files_are_scaffolded_valid_json_and_idempotent() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "demo-proj", "main", VerificationMode::Hybrid).unwrap();

        // init_workspace already writes all harness files
        for rel in [
            "AGENTS.md",
            "CLAUDE.md",
            ".claude/settings.json",
            ".claude/skills/autocrank-orient/SKILL.md",
            ".claude/skills/autocrank-decompile/SKILL.md",
            ".claude/skills/autocrank-referee/SKILL.md",
            ".agents/hooks.json",
            ".agents/skills/autocrank-orient/SKILL.md",
            ".agents/skills/autocrank-decompile/SKILL.md",
            ".agents/skills/autocrank-referee/SKILL.md",
        ] {
            assert!(dir.path().join(rel).is_file(), "missing {rel}");
        }

        // JSON hook files parse cleanly
        let claude_json: Value = serde_json::from_str(
            &fs::read_to_string(dir.path().join(".claude/settings.json")).unwrap(),
        )
        .unwrap();
        assert!(claude_json["hooks"]["PreToolUse"].is_array());
        assert!(claude_json["hooks"]["PostToolUse"].is_array());

        let agy_json: Value = serde_json::from_str(
            &fs::read_to_string(dir.path().join(".agents/hooks.json")).unwrap(),
        )
        .unwrap();
        assert!(agy_json["autocrank-check"]["PostToolUse"].is_array());
        let agy_cmd = agy_json["autocrank-check"]["PostToolUse"][0]["hooks"][0]["command"]
            .as_str()
            .unwrap();
        assert!(
            !agy_cmd.contains('\n'),
            "hook command must stay single-line"
        );

        // Every SKILL.md has valid single-line YAML frontmatter (`name:` + quoted `description:`)
        for rel in [
            ".claude/skills/autocrank-orient/SKILL.md",
            ".claude/skills/autocrank-decompile/SKILL.md",
            ".claude/skills/autocrank-referee/SKILL.md",
            ".agents/skills/autocrank-orient/SKILL.md",
            ".agents/skills/autocrank-decompile/SKILL.md",
            ".agents/skills/autocrank-referee/SKILL.md",
        ] {
            let txt = fs::read_to_string(dir.path().join(rel)).unwrap();
            let lines: Vec<&str> = txt.lines().collect();
            assert_eq!(lines[0], "---", "{rel} missing opening ---");
            assert!(
                lines[1].starts_with("name: autocrank-"),
                "{rel} bad name line"
            );
            assert!(
                lines[2].starts_with("description: \"") && lines[2].ends_with('"'),
                "{rel} description must be a single quoted YAML string"
            );
            assert_eq!(lines[3], "---", "{rel} missing closing ---");
        }

        // Custom AGENTS.md preserved when force=false, overwritten when force=true
        fs::write(dir.path().join("AGENTS.md"), "custom instructions\n").unwrap();
        let rep1 = write_harness_files(dir.path(), "demo-proj", false).unwrap();
        assert!(rep1.written.is_empty());
        assert_eq!(rep1.skipped.len(), 10);
        assert_eq!(
            fs::read_to_string(dir.path().join("AGENTS.md")).unwrap(),
            "custom instructions\n"
        );

        let rep2 = write_harness_files(dir.path(), "demo-proj", true).unwrap();
        assert_eq!(rep2.written.len(), 10);
        assert!(
            fs::read_to_string(dir.path().join("AGENTS.md"))
                .unwrap()
                .contains("Paper Decompilation")
        );
    }

    #[test]
    fn hooks_block_evidence_edits_and_surface_check_errors() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "hook-demo", "main", VerificationMode::Hybrid).unwrap();
        let root = dir.path();

        // 1. Claude PreToolUse blocks .evidence/ and allows normal claim files
        let ev_payload = serde_json::json!({
            "cwd": root,
            "tool_input": { "file_path": root.join(".evidence/main/c1.json") }
        })
        .to_string();
        let res = evaluate_hook(EditHookEvent::ClaudePre, &ev_payload, root);
        assert_eq!(res.exit_code, 2);
        assert!(res.stderr.contains(".evidence/"));

        let ok_payload = serde_json::json!({
            "cwd": root,
            "tool_input": { "file_path": root.join("threads/main/cards/c1.md") }
        })
        .to_string();
        let res_ok = evaluate_hook(EditHookEvent::ClaudePre, &ok_payload, root);
        assert_eq!(res_ok.exit_code, 0);

        // 2. Clean PostToolUse returns exit 0 (Claude) and {} (Antigravity)
        let res_clean_claude = evaluate_hook(EditHookEvent::ClaudePost, &ok_payload, root);
        assert_eq!(res_clean_claude.exit_code, 0);

        let agy_ok = serde_json::json!({
            "cwd": root,
            "toolCall": { "name": "edit_file", "args": { "Path": root.join("threads/main/cards/c1.md") } }
        })
        .to_string();
        let res_clean_agy = evaluate_hook(EditHookEvent::AgyPost, &agy_ok, root);
        assert_eq!(res_clean_agy.exit_code, 0);
        assert_eq!(res_clean_agy.stdout.trim(), "{}");

        // 3. Broken card causes ClaudePostEdit -> exit 2 and AgyPostEdit -> overwriteResult
        fs::write(
            root.join("threads/main/cards/bad.md"),
            "+++\ntitle = \"Broken\"\ndeps = [\"nonexistent_dep\"]\n+++\n## Statement\nX\n## Proof\nY\n",
        )
        .unwrap();
        let bad_claude = serde_json::json!({
            "cwd": root,
            "tool_input": { "file_path": root.join("threads/main/cards/bad.md") }
        })
        .to_string();
        let r_bad_c = evaluate_hook(EditHookEvent::ClaudePost, &bad_claude, root);
        assert_eq!(r_bad_c.exit_code, 2);
        assert!(r_bad_c.stderr.contains("nonexistent_dep"));

        let bad_agy = serde_json::json!({
            "cwd": root,
            "toolCall": { "name": "write_file", "args": { "Path": root.join("threads/main/cards/bad.md") } }
        })
        .to_string();
        let r_bad_a = evaluate_hook(EditHookEvent::AgyPost, &bad_agy, root);
        assert_eq!(r_bad_a.exit_code, 0);
        let agy_out: Value = serde_json::from_str(&r_bad_a.stdout).unwrap();
        assert!(
            agy_out["overwriteResult"]
                .as_str()
                .unwrap()
                .contains("nonexistent_dep")
        );

        // 4. AgyPostEdit flags direct .evidence/ edit via overwriteResult
        let agy_ev = serde_json::json!({
            "cwd": root,
            "toolCall": { "name": "write_file", "args": { "Path": root.join(".evidence/main/c1.json") } }
        })
        .to_string();
        let r_ev_a = evaluate_hook(EditHookEvent::AgyPost, &agy_ev, root);
        assert_eq!(r_ev_a.exit_code, 0);
        let agy_ev_out: Value = serde_json::from_str(&r_ev_a.stdout).unwrap();
        assert!(
            agy_ev_out["overwriteResult"]
                .as_str()
                .unwrap()
                .contains(".evidence/")
        );

        // 5. ClaudePre blocks flipping status = "verified" in library/excerpts/, but allows draft edits
        let ex_verify_edit = serde_json::json!({
            "cwd": root,
            "tool_input": {
                "file_path": root.join("library/excerpts/kott5/lem-1.md"),
                "old_string": "status = \"draft\"",
                "new_string": "status = \"verified\""
            }
        })
        .to_string();
        let r_ex_block = evaluate_hook(EditHookEvent::ClaudePre, &ex_verify_edit, root);
        assert_eq!(r_ex_block.exit_code, 2);
        assert!(r_ex_block.stderr.contains("human-only"));

        let ex_draft_edit = serde_json::json!({
            "cwd": root,
            "tool_input": {
                "file_path": root.join("library/excerpts/kott5/lem-1.md"),
                "old_string": "old typo",
                "new_string": "fixed typo"
            }
        })
        .to_string();
        let r_ex_ok = evaluate_hook(EditHookEvent::ClaudePre, &ex_draft_edit, root);
        assert_eq!(r_ex_ok.exit_code, 0);

        // 6. ClaudePreBash blocks source verify-excerpt and .evidence/ shell mutations, allows reads
        let bash_verify = serde_json::json!({
            "cwd": root,
            "tool_input": { "command": "autocrank source verify-excerpt kott5 lem-1" }
        })
        .to_string();
        let r_bv = evaluate_hook(EditHookEvent::ClaudePreBash, &bash_verify, root);
        assert_eq!(r_bv.exit_code, 2);
        assert!(r_bv.stderr.contains("verify-excerpt"));

        let bash_ev_write = serde_json::json!({
            "cwd": root,
            "tool_input": { "command": "echo '{}' > .evidence/main/c1.json" }
        })
        .to_string();
        let r_bev = evaluate_hook(EditHookEvent::ClaudePreBash, &bash_ev_write, root);
        assert_eq!(r_bev.exit_code, 2);
        assert!(r_bev.stderr.contains(".evidence/"));

        let bash_read_ok = serde_json::json!({
            "cwd": root,
            "tool_input": { "command": "autocrank check && ls .evidence/main" }
        })
        .to_string();
        let r_brok = evaluate_hook(EditHookEvent::ClaudePreBash, &bash_read_ok, root);
        assert_eq!(r_brok.exit_code, 0);
    }
}
