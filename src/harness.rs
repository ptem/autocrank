use crate::merkle::evaluate_thread;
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

/// Scaffold repo-native instructions, portable skills (Claude Code + Antigravity),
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
    "Read and follow `AGENTS.md` for all `autocrank` rules, CLI commands, and workflows.\n\n\
     Repo skills in `.claude/skills/`:\n\
     - `/autocrank-orient` — cheap orientation dump, active blockers, and next-step recommendation\n\
     - `/autocrank-decompile` — visual PDF page decompilation into conventions, excerpts, atomic cards, and Lean 4/Python checks\n\
     - `/autocrank-referee` — blind fresh-context adversarial proof audit and Merkle-bound verdict recording\n"
        .to_string()
}

pub fn default_agents_md(project_name: &str) -> String {
    format!(
        "# {project_name} — Agent Instructions (`autocrank`)\n\n\
         This repository is managed by `autocrank`. All epistemic claim states are derived from\n\
         SHA-256 Merkle hashes and CLI-owned receipts in `.evidence/`.\n\n\
         ## Hard rules\n\n\
         1. **Never edit `.evidence/` directly.** Only `autocrank run-check`, `autocrank referee run/record`,\n\
            `autocrank manuscript verify`, and `autocrank verify` write receipts.\n\
         2. **Orient cheaply at session start:** run `autocrank context <thread> [claim]` (instead of reading\n\
            every file manually) and `autocrank check` to see active claims, blockers, conventions, and dead ends.\n\
         3. **Never self-referee in the same chat session:** if you drafted or edited a claim in the current\n\
            conversation, do NOT grade your own proof with `autocrank referee record --verdict PASS`. Always\n\
            run `autocrank referee run <thread> <claim> --driver <driver>` (fresh process, zero chat history)\n\
            or pass `autocrank prompt referee <thread> <claim>` to a fresh zero-history subagent.\n\
         4. **Two-stage funnel and clean card titles:** keep rough brainstorming, heuristics, and half-baked\n\
            hunches in `threads/<thread>/notes/scratch.md` or a claim's unhashed `## Notes` section. Promote to\n\
            `claims/` via `autocrank new-claim` only once a statement is concrete enough to falsify. Keep card\n\
            titles in clean prose (put dense formulas and heavy TeX inside `## Statement`, not the title).\n\
         5. **Preserve working intuition before ending a chat:** `## Statement`, `## Proof`, and `proof_file`\n\
            are Merkle-hashed; `## Notes` is excluded. Before closing a long chat, distill key heuristics, source\n\
            errata, or open `?` questions into `## Notes` or `notes/scratch.md` so the next session inherits intuition.\n\
         6. **Use CLI helpers for metadata & links:** follow `threads/<thread>/conventions.toml` and use\n\
            `autocrank link`, `autocrank convention add`, and `autocrank claim set-lifecycle` instead of\n\
            hand-editing TOML frontmatter arrays.\n\
         7. **Honest source provenance & visual reading:** register papers via\n\
            `autocrank source add <arxiv-id|https://...pdf|local.pdf>` (or discover verbatim arXiv theorems with\n\
            `autocrank source find-theorem \"<statement>\"`). For dense PDFs without `.tex`, render pages with\n\
            `autocrank source render-page <source> <pages> --dpi 180` and read the PNGs visually rather than\n\
            trusting `pdftotext`. Capture load-bearing statements with a single-quoted heredoc so TeX backslashes\n\
            are never shell-escaped: `autocrank source add-excerpt <source> \"<title>\" --pages \"...\" --stdin <<'EOF'`.\n\
         8. **Separate check scopes & Lean axiom hygiene:** tag scripts in claim frontmatter as `falsification`\n\
            (actively tries to break the claim on small/boundary/non-abelian cases), `sanity` (auxiliary check),\n\
            or `formal_proof` (Lean 4 target; forbid `sorry`/`admit`/custom axioms and verify `#print axioms`\n\
            stays within `propext`, `Quot.sound`, `Classical.choice`).\n\
         9. **Log dead ends, parked routes, and source typos:** whenever an approach stalls or a paper has a\n\
            printed typo, record the concrete obstruction or counterexample in `routes.toml` via\n\
            `autocrank route add/set` and in the affected claim's `## Notes`.\n\
         10. **Whole-manuscript seam check:** before sharing or submitting a `.tex`/`.typ` writeup, run\n\
             `autocrank manuscript precheck <thread> notes/<paper>.tex` and\n\
             `autocrank manuscript verify <thread> notes/<paper>.tex` to audit the standalone draft with zero\n\
             claim-card side context.\n\n\
         ## Workflows & repo skills\n\n\
         Portable skills are installed in both `.claude/skills/` (Claude Code) and `.agents/skills/` (Antigravity):\n\n\
         - **`autocrank-orient`** (`/autocrank-orient`): Run `autocrank check` and `autocrank context <thread>`,\n\
           surface active blockers and open `?` questions, and recommend the next claim or action.\n\
         - **`autocrank-decompile`** (`/autocrank-decompile`): Paper Decompilation mode — ingest a PDF/arXiv paper,\n\
           render dense pages visually, build a refactored `conventions.toml` Rosetta stone with `--source-notation`,\n\
           save verbatim excerpts via `--stdin`, split into atomic prose-titled cards, and bind Lean 4 + Python checks.\n\
         - **`autocrank-referee`** (`/autocrank-referee`): Blind Adversarial Referee — run prechecks, invoke a fresh\n\
           zero-history reviewer (`autocrank referee run` or `autocrank prompt referee` in a fresh read-only subagent),\n\
           and record the verdict via `autocrank referee record`.\n\n\
         ### Original research loop\n\n\
         - **Scout:** Run `autocrank context <thread>` first so you do not repeat logged dead ends. Map 3 to 5\n\
           candidate routes in `notes/scratch.md` (`autocrank route add`) with cheapest falsification tests.\n\
         - **Falsify:** Try to break the claim on small, boundary, or degenerate cases. Bind a runnable script\n\
           under `threads/<thread>/checks/` with `kind = \"falsification\"` and run `autocrank run-check`.\n\
         - **Develop:** Develop the proof in `## Proof` (or `proof_file` `.tex`, or `formal/*.lean`), then run\n\
           `autocrank check` and `autocrank run-check <thread> <claim>`.\n\
         - **Referee (fresh context ONLY):** Run `autocrank-referee` — bug-report-only review, never rewrite.\n"
    )
}

pub fn skill_orient_md() -> &'static str {
    "---\n\
     name: autocrank-orient\n\
     description: >-\n\
       Orient cheaply in an autocrank mathematics repository using autocrank check,\n\
       autocrank status, and autocrank context; summarize active blockers, open questions,\n\
       and recommend the next concrete step.\n\
     ---\n\n\
     # Orient in an `autocrank` workspace\n\n\
     Use this skill at the start of a session or before switching threads/claims.\n\
     Stay read-only during orientation unless the user asks for an edit.\n\n\
     ## Steps\n\n\
     1. Run `autocrank check` and `autocrank status` from the repository root.\n\
     2. For the active thread (or a specific claim), run `autocrank context <thread> [claim]`\n\
        instead of reading every claim file by hand.\n\
     3. Check `threads/<thread>/routes.toml` and any open `?` questions in `threads/<thread>/notes/scratch.md`.\n\
     4. Report concisely:\n\
        - Current epistemic state of active claims and any structural/taint blockers.\n\
        - Logged dead ends or source errata so we do not repeat refuted work.\n\
        - The single highest-leverage next action (e.g. falsify, formal check, blind referee, or decompile next section).\n"
}

pub fn skill_decompile_md() -> &'static str {
    "---\n\
     name: autocrank-decompile\n\
     description: >-\n\
       Decompile a dense mathematics paper (PDF or arXiv source) into autocrank conventions\n\
       with source_notation mappings, verbatim excerpts, atomic prose-titled claim cards,\n\
       and runnable Lean 4 or Python falsification checks.\n\
     ---\n\n\
     # Paper Decompilation (`autocrank`)\n\n\
     Use this skill when unpacking a dense theorem/lemma chain from a PDF or arXiv paper into\n\
     atomic, Merkle-tracked claim cards with refactored notation and machine-checked evidence.\n\n\
     ## Steps\n\n\
     1. **Ingest the source:**\n\
        - Register the paper with `autocrank source add <arxiv-id|https://...pdf|local.pdf> --id <slug> --citation \"...\"`.\n\
        - If the paper only has a PDF (no arXiv `.tex`), render target pages to PNG:\n\
          `autocrank source render-page <slug> <page-or-range> --dpi 180`\n\
        - Visually inspect the rendered PNGs directly. Never trust `pdftotext` alone for subscripts, accents, or commutative diagrams.\n\
     2. **Build the notation Rosetta stone (`conventions.toml`):**\n\
        - If the paper's notation is overloaded or hard to read, introduce clean canonical symbols in `conventions.toml`\n\
          and record the paper's original symbol via `--source-notation`:\n\
          `autocrank convention add <thread> <key> --symbol '$...$' --definition '...' --source-notation '<paper symbol and section>'`\n\
        - Keep definitions crisp and verify KaTeX syntax (avoid invalid brace-less superscripts like `\\,^{(x)}`; use `\\,{}^{(x)}`).\n\
     3. **Capture verbatim load-bearing excerpts:**\n\
        - Always use `--stdin` with a single-quoted heredoc so TeX escapes (`\\beta`, `\\tau`, `\\rho`) are never mangled:\n\
          ```bash\n\
          autocrank source add-excerpt <slug> \"<Section & lemma title>\" --pages \"77-83\" --stdin <<'EOF'\n\
          ...\n\
          EOF\n\
          ```\n\
        - Once visually checked against the rendered PNGs, mark it verified: `autocrank source verify-excerpt <slug> <excerpt-slug>`.\n\
     4. **Split into atomic, prose-titled claim cards:**\n\
        - Create one card per logical lemma or sub-step: `autocrank new-claim <thread> \"<clean prose title>\"`.\n\
        - Keep titles readable in plain prose (no raw ASCII TeX clutter in titles); put exact formulas in `## Statement` and `## Proof`.\n\
        - Wire dependencies, excerpts, and conventions using `autocrank link <thread> <claim> --dep ... --source <slug>#<excerpt> --conv ...`.\n\
     5. **Bind computational falsification and/or formal Lean 4 checks:**\n\
        - Write a fast Python script under `threads/<thread>/checks/` (`kind = \"falsification\"`) that tests the exact formula on\n\
          non-trivial finite/non-abelian cases and explicitly checks any suspected paper typo.\n\
        - Where an algebraic/cohomological identity can be isolated cleanly, write a standalone Lean 4 file (`checks/*.lean`,\n\
          `kind = \"formal_proof\"`) with zero `sorry`/`admit`/custom axioms.\n\
        - Run `autocrank run-check <thread> <claim>` and `autocrank check` to record receipts and verify DAG integrity.\n\
     6. **Log paper errata explicitly:**\n\
        - If a formula in the printed paper has a typo or silent re-indexing, prove the discrepancy via counterexample or Lean witness\n\
          and document the exact page/line discrepancy in the claim's `## Notes` (unhashed) and `routes.toml` if relevant.\n"
}

pub fn skill_referee_md() -> &'static str {
    "---\n\
     name: autocrank-referee\n\
     description: >-\n\
       Run a strict blind adversarial referee pass on an autocrank claim card using a fresh\n\
       zero-history context and record the Merkle-bound verdict.\n\
     ---\n\n\
     # Blind Adversarial Referee (`autocrank`)\n\n\
     Use this skill to audit a claim card's proof adversarially without confirmation bias.\n\n\
     ## Hard rule\n\n\
     Never grade a proof you drafted or edited in the current conversation history.\n\
     The referee MUST run in a fresh zero-history process or subagent and see ONLY the blind prompt packet.\n\n\
     ## Steps\n\n\
     1. Run `autocrank referee precheck <thread> <claim>` to catch mechanical blockers first\n\
        (missing checks, `sorry` markers, unverified excerpts, or broken links).\n\
     2. Choose the strongest isolated execution path:\n\
        - **Preferred (external CLI/API configured):** check `autocrank doctor`; if a cross-family driver\n\
          is available, run `autocrank referee run <thread> <claim> --driver <driver>`.\n\
        - **Harness-native (Claude Code / Antigravity without separate CLI):**\n\
          a. Generate the blind prompt packet (automatically strips unhashed `## Notes` and route history):\n\
             `autocrank prompt referee <thread> <claim>`\n\
          b. Spawn a **fresh, zero-history, read-only subagent** and pass ONLY that prompt packet.\n\
             Instruct the subagent to return a bug-report-only audit ending with the fenced `autocrank-verdict` block\n\
             (`VERDICT: PASS`, `GAP`, or `FAIL`). Do not give it our scratch notes or chat history.\n\
          c. Pipe the subagent's verdict output directly into:\n\
             `autocrank referee record <thread> <claim> --reviewer \"<model-or-harness>\"`\n\
     3. Never rewrite the proof inside the referee step. If the verdict is `GAP` or `FAIL`, present the\n\
        concrete defects so the author or a separate development turn can address them.\n"
}

pub fn claude_settings_json() -> &'static str {
    "{\n\
       \"hooks\": {\n\
         \"PreToolUse\": [\n\
           {\n\
             \"matcher\": \"Edit|Write|MultiEdit\",\n\
             \"hooks\": [\n\
               {\n\
                 \"type\": \"command\",\n\
                 \"command\": \"sh -c 'command -v autocrank >/dev/null 2>&1 && exec autocrank hook claude-pre-edit || exit 0'\"\n\
               }\n\
             ]\n\
           }\n\
         ],\n\
         \"PostToolUse\": [\n\
           {\n\
             \"matcher\": \"Edit|Write|MultiEdit\",\n\
             \"hooks\": [\n\
               {\n\
                 \"type\": \"command\",\n\
                 \"command\": \"sh -c 'command -v autocrank >/dev/null 2>&1 && exec autocrank hook claude-post-edit || exit 0'\"\n\
               }\n\
             ]\n\
           }\n\
         ]\n\
       }\n\
     }\n"
}

pub fn agy_hooks_json() -> &'static str {
    "{\n\
       \"autocrank-check\": {\n\
         \"PostToolUse\": [\n\
           {\n\
             \"matcher\": \"edit_file|write_file|replace_file_content|multi_replace_file_content|write_to_file\",\n\
             \"hooks\": [\n\
               {\n\
                 \"type\": \"command\",\n\
                 \"command\": \"sh -c 'if command -v autocrank >/dev/null 2>&1; then exec autocrank hook agy-post-edit; else printf \\\"{}\\n\\\"; fi'\",\n\
                 \"timeout\": 10\n\
               }\n\
             ]\n\
           }\n\
         ]\n\
       }\n\
     }\n"
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditHookEvent {
    ClaudePre,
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

fn is_checked_workspace_path(rel: &Path) -> bool {
    let mut comps = rel.components();
    match comps.next() {
        Some(Component::Normal(first)) => {
            first == "threads" || first == "library" || first == "project.toml"
        }
        _ => false,
    }
}

fn collect_check_errors(ws_root: &Path) -> Vec<String> {
    let ws = match Workspace::load(ws_root) {
        Ok(w) => w,
        Err(e) => return vec![format!("workspace load failed: {e:#}")],
    };
    let mut errs = Vec::new();
    for (slug, td) in &ws.threads {
        let eval = evaluate_thread(td, &ws.library);
        for d in &eval.diagnostics {
            errs.push(d.clone());
        }
        for (cid, st) in &eval.states {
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
        EditHookEvent::ClaudePre | EditHookEvent::ClaudePost => HookOutcome {
            exit_code: 0,
            stdout: String::new(),
            stderr: String::new(),
        },
    };

    let parsed: Value = match serde_json::from_str(stdin_payload) {
        Ok(v) => v,
        Err(_) => return ok_noop(event),
    };

    let Some(raw_path) = extract_hook_path(&parsed) else {
        return ok_noop(event);
    };

    let cwd = parsed
        .get("cwd")
        .and_then(|c| c.as_str())
        .filter(|s| !s.trim().is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| fallback_cwd.to_path_buf());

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
        EditHookEvent::ClaudePre => {
            if is_evidence_path(&rel) {
                HookOutcome {
                    exit_code: 2,
                    stdout: String::new(),
                    stderr: "Blocked by autocrank hook: never edit `.evidence/` directly. Use `autocrank run-check`, `autocrank referee record`, `autocrank manuscript verify`, or `autocrank verify`.\n".to_string(),
                }
            } else {
                ok_noop(event)
            }
        }
        EditHookEvent::ClaudePost => {
            if !is_checked_workspace_path(&rel) {
                return ok_noop(event);
            }
            let errs = collect_check_errors(&ws_root);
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
            let errs = collect_check_errors(&ws_root);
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
            "tool_input": { "file_path": root.join("threads/main/claims/c1.md") }
        })
        .to_string();
        let res_ok = evaluate_hook(EditHookEvent::ClaudePre, &ok_payload, root);
        assert_eq!(res_ok.exit_code, 0);

        // 2. Clean PostToolUse returns exit 0 (Claude) and {} (Antigravity)
        let res_clean_claude = evaluate_hook(EditHookEvent::ClaudePost, &ok_payload, root);
        assert_eq!(res_clean_claude.exit_code, 0);

        let agy_ok = serde_json::json!({
            "cwd": root,
            "toolCall": { "name": "edit_file", "args": { "Path": root.join("threads/main/claims/c1.md") } }
        })
        .to_string();
        let res_clean_agy = evaluate_hook(EditHookEvent::AgyPost, &agy_ok, root);
        assert_eq!(res_clean_agy.exit_code, 0);
        assert_eq!(res_clean_agy.stdout.trim(), "{}");

        // 3. Broken claim causes ClaudePostEdit -> exit 2 and AgyPostEdit -> overwriteResult
        fs::write(
            root.join("threads/main/claims/bad.md"),
            "+++\ntitle = \"Broken\"\ndeps = [\"nonexistent_dep\"]\n+++\n## Statement\nX\n## Proof\nY\n",
        )
        .unwrap();
        let bad_claude = serde_json::json!({
            "cwd": root,
            "tool_input": { "file_path": root.join("threads/main/claims/bad.md") }
        })
        .to_string();
        let r_bad_c = evaluate_hook(EditHookEvent::ClaudePost, &bad_claude, root);
        assert_eq!(r_bad_c.exit_code, 2);
        assert!(r_bad_c.stderr.contains("nonexistent_dep"));

        let bad_agy = serde_json::json!({
            "cwd": root,
            "toolCall": { "name": "write_file", "args": { "Path": root.join("threads/main/claims/bad.md") } }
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
    }
}
