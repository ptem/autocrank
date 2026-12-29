mod manuscript_hook;
mod skills;
mod templates;

pub use skills::*;
pub use templates::{default_agents_md, default_claude_md};

use crate::merkle::evaluate_workspace;
use crate::model::{CardKind, EpistemicState, ExcerptStatus, LibraryIndex};
use crate::workspace::Workspace;
use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::fs;
use std::path::{Component, Path, PathBuf};

#[derive(Debug, Default)]
pub struct HarnessWriteReport {
    pub written: Vec<PathBuf>,
    pub skipped: Vec<PathBuf>,
}

fn is_autocrank_hook_cmd(entry: &Value) -> bool {
    entry
        .get("command")
        .and_then(|v| v.as_str())
        .is_some_and(|cmd| cmd.contains("autocrank hook "))
}

fn merge_claude_settings_json(existing_raw: &str, template_raw: &str) -> Result<String> {
    let mut existing: Value = serde_json::from_str(existing_raw).map_err(|e| {
        anyhow::anyhow!(
            "cannot merge `.claude/settings.json`: existing file is not valid JSON ({e}); fix or remove it manually before running `setup-harness --force`"
        )
    })?;
    let Some(existing_obj) = existing.as_object_mut() else {
        anyhow::bail!("cannot merge `.claude/settings.json`: existing file must be a JSON object");
    };
    let template: Value = serde_json::from_str(template_raw)?;
    let Some(tmpl_hooks) = template.get("hooks").and_then(|v| v.as_object()) else {
        anyhow::bail!("internal error: claude_settings_json template missing `hooks` object");
    };
    if !existing_obj.contains_key("hooks") {
        existing_obj.insert("hooks".to_string(), Value::Object(serde_json::Map::new()));
    }
    let Some(existing_hooks) = existing_obj
        .get_mut("hooks")
        .and_then(|v| v.as_object_mut())
    else {
        anyhow::bail!(
            "cannot merge `.claude/settings.json`: existing `hooks` field is not a JSON object"
        );
    };

    for (event_name, tmpl_entries_val) in tmpl_hooks {
        let Some(tmpl_entries) = tmpl_entries_val.as_array() else {
            continue;
        };
        if !existing_hooks.contains_key(event_name) {
            existing_hooks.insert(event_name.clone(), Value::Array(Vec::new()));
        }
        let Some(arr) = existing_hooks
            .get_mut(event_name)
            .and_then(|v| v.as_array_mut())
        else {
            anyhow::bail!(
                "cannot merge `.claude/settings.json`: existing `hooks.{event_name}` is not a JSON array"
            );
        };
        let mut kept = Vec::with_capacity(arr.len() + tmpl_entries.len());
        for mut item in arr.drain(..) {
            if let Some(sub_hooks) = item.get_mut("hooks").and_then(|v| v.as_array_mut()) {
                let had_any = !sub_hooks.is_empty();
                sub_hooks.retain(|h| !is_autocrank_hook_cmd(h));
                if had_any && sub_hooks.is_empty() {
                    continue;
                }
            }
            kept.push(item);
        }
        kept.extend(tmpl_entries.iter().cloned());
        *arr = kept;
    }

    Ok(format!("{}\n", serde_json::to_string_pretty(&existing)?))
}

fn merge_agy_hooks_json(existing_raw: &str, template_raw: &str) -> Result<String> {
    let mut existing: Value = serde_json::from_str(existing_raw).map_err(|e| {
        anyhow::anyhow!(
            "cannot merge `.agents/hooks.json`: existing file is not valid JSON ({e}); fix or remove it manually before running `setup-harness --force`"
        )
    })?;
    let Some(existing_obj) = existing.as_object_mut() else {
        anyhow::bail!("cannot merge `.agents/hooks.json`: existing file must be a JSON object");
    };
    let template: Value = serde_json::from_str(template_raw)?;
    let Some(tmpl_obj) = template.as_object() else {
        anyhow::bail!("internal error: agy_hooks_json template is not a JSON object");
    };
    for (k, v) in tmpl_obj {
        existing_obj.insert(k.clone(), v.clone());
    }
    Ok(format!("{}\n", serde_json::to_string_pretty(&existing)?))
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
            ".claude/skills/autocrank-ingest/SKILL.md",
            skill_ingest_md(),
        ),
        (
            ".claude/skills/autocrank-decompile/SKILL.md",
            skill_decompile_md(),
        ),
        (
            ".claude/skills/autocrank-explore/SKILL.md",
            skill_explore_md(),
        ),
        (
            ".claude/skills/autocrank-triage/SKILL.md",
            skill_triage_md(),
        ),
        (
            ".claude/skills/autocrank-referee/SKILL.md",
            skill_referee_md(),
        ),
        (
            ".claude/skills/autocrank-manuscript/SKILL.md",
            skill_manuscript_md(),
        ),
        (".claude/settings.json", claude_settings_json()),
        (
            ".agents/skills/autocrank-orient/SKILL.md",
            skill_orient_md(),
        ),
        (
            ".agents/skills/autocrank-ingest/SKILL.md",
            skill_ingest_md(),
        ),
        (
            ".agents/skills/autocrank-decompile/SKILL.md",
            skill_decompile_md(),
        ),
        (
            ".agents/skills/autocrank-explore/SKILL.md",
            skill_explore_md(),
        ),
        (
            ".agents/skills/autocrank-triage/SKILL.md",
            skill_triage_md(),
        ),
        (
            ".agents/skills/autocrank-referee/SKILL.md",
            skill_referee_md(),
        ),
        (
            ".agents/skills/autocrank-manuscript/SKILL.md",
            skill_manuscript_md(),
        ),
        (".agents/hooks.json", agy_hooks_json()),
    ];

    // Pre-validate anchored parent chains, reject symlinks (including dangling ones), and prepare
    // all target contents in memory before mutating anything via `FsTransaction` so corrupt JSON
    // or filesystem errors leave zero half-upgraded harness state.
    let root_canon = root
        .canonicalize()
        .with_context(|| format!("canonicalize workspace root {}", root.display()))?;
    let mut planned_writes: Vec<(PathBuf, String)> = Vec::new();
    for (rel, content) in files {
        let rel_path = Path::new(rel);
        let dest = if let Some(parent_rel) = rel_path
            .parent()
            .filter(|p| !p.as_os_str().is_empty())
            .and_then(|p| p.to_str())
        {
            let parent_dir = crate::workspace::verify_anchored_dir_chain(&root_canon, parent_rel)?;
            let fname = rel_path
                .file_name()
                .ok_or_else(|| anyhow::anyhow!("invalid harness relative path `{rel}`"))?;
            parent_dir.join(fname)
        } else {
            root_canon.join(rel)
        };
        let existing_file = match fs::symlink_metadata(&dest) {
            Ok(md) => {
                if md.file_type().is_symlink() || !md.is_file() {
                    bail!(
                        "refusing symlink or non-regular harness file {}",
                        dest.display()
                    );
                }
                true
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
            Err(e) => return Err(e).with_context(|| format!("stat {}", dest.display())),
        };
        if existing_file && !force {
            report.skipped.push(dest);
            continue;
        }
        let final_content = if existing_file && force && rel == ".claude/settings.json" {
            let bytes = crate::workspace::read_regular_file_bounded(
                &dest,
                crate::workspace::MAX_WORKSPACE_TEXT_FILE_BYTES,
            )?;
            let existing_raw = String::from_utf8(bytes)
                .with_context(|| format!("decode UTF-8 in {}", dest.display()))?;
            merge_claude_settings_json(&existing_raw, content)?
        } else if existing_file && force && rel == ".agents/hooks.json" {
            let bytes = crate::workspace::read_regular_file_bounded(
                &dest,
                crate::workspace::MAX_WORKSPACE_TEXT_FILE_BYTES,
            )?;
            let existing_raw = String::from_utf8(bytes)
                .with_context(|| format!("decode UTF-8 in {}", dest.display()))?;
            merge_agy_hooks_json(&existing_raw, content)?
        } else {
            content.to_string()
        };
        planned_writes.push((dest, final_content));
    }

    let mut tx = crate::workspace::FsTransaction::new(&root_canon);
    for (dest, final_content) in planned_writes {
        if let Some(parent) = dest.parent() {
            tx.create_dir_all(parent)?;
        }
        tx.overwrite(&dest, final_content.as_bytes())?;
        report.written.push(dest);
    }
    tx.commit();

    Ok(report)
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
            "command": "sh -c 'PATH=\"$HOME/.local/bin:$HOME/.nix-profile/bin:$HOME/.cargo/bin:$PATH\"; if command -v autocrank >/dev/null 2>&1; then exec autocrank hook claude-pre-edit; elif [ -d .direnv ] && command -v direnv >/dev/null 2>&1; then exec direnv exec . autocrank hook claude-pre-edit; fi; exit 0'"
          }
        ]
      },
      {
        "matcher": "Bash",
        "hooks": [
          {
            "type": "command",
            "command": "sh -c 'PATH=\"$HOME/.local/bin:$HOME/.nix-profile/bin:$HOME/.cargo/bin:$PATH\"; if command -v autocrank >/dev/null 2>&1; then exec autocrank hook claude-pre-bash; elif [ -d .direnv ] && command -v direnv >/dev/null 2>&1; then exec direnv exec . autocrank hook claude-pre-bash; fi; exit 0'"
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
            "command": "sh -c 'PATH=\"$HOME/.local/bin:$HOME/.nix-profile/bin:$HOME/.cargo/bin:$PATH\"; if command -v autocrank >/dev/null 2>&1; then exec autocrank hook claude-post-edit; elif [ -d .direnv ] && command -v direnv >/dev/null 2>&1; then exec direnv exec . autocrank hook claude-post-edit; fi; exit 0'"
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
            "command": "sh -c 'PATH=\"$HOME/.local/bin:$HOME/.nix-profile/bin:$HOME/.cargo/bin:$PATH\"; if command -v autocrank >/dev/null 2>&1; then exec autocrank hook agy-post-edit; elif [ -d ../.direnv ] && command -v direnv >/dev/null 2>&1; then exec direnv exec .. autocrank hook agy-post-edit; elif [ -d .direnv ] && command -v direnv >/dev/null 2>&1; then exec direnv exec . autocrank hook agy-post-edit; else printf \"%s\\n\" \"{}\"; fi'",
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

fn canonicalize_nearest_ancestor(p: &Path) -> Option<PathBuf> {
    let mut cur = p;
    let mut tail: Vec<&std::ffi::OsStr> = Vec::new();
    loop {
        if let Ok(canon) = cur.canonicalize() {
            let mut out = canon;
            for seg in tail.into_iter().rev() {
                out.push(seg);
            }
            return Some(out);
        }
        let name = cur.file_name()?;
        tail.push(name);
        cur = cur.parent()?;
    }
}

fn rel_to_workspace(target: &Path, ws_root: &Path) -> Option<PathBuf> {
    if let Ok(wc) = ws_root.canonicalize() {
        if let Some(tc) = canonicalize_nearest_ancestor(target)
            && let Ok(rel) = tc.strip_prefix(&wc)
        {
            return Some(rel.to_path_buf());
        }
        return None;
    }
    target.strip_prefix(ws_root).ok().map(Path::to_path_buf)
}

fn is_evidence_path(rel: &Path) -> bool {
    rel.components().any(|c| {
        matches!(c, Component::Normal(s) if s.to_str().is_some_and(|x| x.eq_ignore_ascii_case(".evidence")))
    })
}

fn is_hook_config_path(rel: &Path) -> bool {
    let comps: Vec<_> = rel
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .collect();
    if comps.len() != 2 {
        return false;
    }
    (comps[0].eq_ignore_ascii_case(".claude")
        && (comps[1].eq_ignore_ascii_case("settings.json")
            || comps[1].eq_ignore_ascii_case("settings.local.json")))
        || (comps[0].eq_ignore_ascii_case(".agents") && comps[1].eq_ignore_ascii_case("hooks.json"))
}

fn targets_hook_config_or_dir(low: &str) -> bool {
    if low.contains(".claude/settings") || low.contains(".agents/hooks.json") {
        return true;
    }
    low.split(|c: char| {
        c.is_ascii_whitespace()
            || matches!(
                c,
                '\'' | '"' | '=' | ';' | '|' | '&' | '<' | '>' | '(' | ')' | ','
            )
    })
    .any(|tok| {
        let norm = tok.trim_start_matches("./").trim_end_matches('/');
        if matches!(norm, ".claude" | ".agents")
            || norm.ends_with("/.claude")
            || norm.ends_with("/.agents")
        {
            return true;
        }
        for marker in [".claude/", ".agents/"] {
            if let Some((_, sub)) = norm.split_once(marker)
                && (!sub.starts_with("skills/")
                    || sub.contains(['*', '?', '['])
                    || Path::new(sub)
                        .extension()
                        .is_some_and(|ext| ext.eq_ignore_ascii_case("json")))
            {
                return true;
            }
        }
        false
    })
}

fn is_excerpt_path(rel: &Path) -> bool {
    let mut comps = rel.components();
    matches!(comps.next(), Some(Component::Normal(a)) if a.to_str().is_some_and(|x| x.eq_ignore_ascii_case("library")))
        && matches!(comps.next(), Some(Component::Normal(b)) if b.to_str().is_some_and(|x| x.eq_ignore_ascii_case("excerpts")))
}

fn is_library_index_path(rel: &Path) -> bool {
    let mut comps = rel.components();
    matches!(comps.next(), Some(Component::Normal(a)) if a.to_str().is_some_and(|x| x.eq_ignore_ascii_case("library")))
        && matches!(comps.next(), Some(Component::Normal(b)) if b.to_str().is_some_and(|x| x.eq_ignore_ascii_case("index.toml")))
        && comps.next().is_none()
}

fn is_card_path(rel: &Path) -> bool {
    let comps: Vec<_> = rel
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .collect();
    comps.len() == 4
        && comps[0].eq_ignore_ascii_case("threads")
        && comps[2].eq_ignore_ascii_case("cards")
        && Path::new(comps[3])
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("md"))
}

/// Simulate applying a Claude `Write` / `Edit` / `MultiEdit` payload onto `existing_disk`
/// so we can inspect the real resulting TOML frontmatter (catching Unicode escapes, multiline
/// TOML strings, and surgical `"draft" -> "verified"` replacements!).
fn simulate_claude_edit(v: &Value, existing_disk: Option<&str>) -> Option<String> {
    let ti = v.get("tool_input")?;
    if let Some(content) = ti.get("content").and_then(|x| x.as_str()) {
        return Some(content.to_string());
    }
    let mut text = existing_disk?.to_string();
    if let (Some(old_s), Some(new_s)) = (
        ti.get("old_string").and_then(|x| x.as_str()),
        ti.get("new_string").and_then(|x| x.as_str()),
    ) {
        let replace_all = ti
            .get("replace_all")
            .and_then(|x| x.as_bool())
            .unwrap_or(false);
        if replace_all {
            text = text.replace(old_s, new_s);
        } else {
            text = text.replacen(old_s, new_s, 1);
        }
        return Some(text);
    }
    if let Some(edits) = ti.get("edits").and_then(|x| x.as_array()) {
        if edits.is_empty() {
            return None;
        }
        for e in edits {
            let (Some(old_s), Some(new_s)) = (
                e.get("old_string").and_then(|x| x.as_str()),
                e.get("new_string").and_then(|x| x.as_str()),
            ) else {
                return None;
            };
            let replace_all = e
                .get("replace_all")
                .and_then(|x| x.as_bool())
                .unwrap_or(false);
            if replace_all {
                text = text.replace(old_s, new_s);
            } else {
                text = text.replacen(old_s, new_s, 1);
            }
        }
        return Some(text);
    }
    None
}

fn text_sets_verified_status_raw(text: &str) -> bool {
    if let Ok(doc) = crate::library::parse_excerpt_doc(text)
        && doc.frontmatter.status == ExcerptStatus::Verified
    {
        return true;
    }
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

fn read_existing_file_strict(abs_target: &Path, label: &str) -> Result<Option<String>, String> {
    match fs::symlink_metadata(abs_target) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(format!(
            "Blocked by autocrank hook: could not inspect existing `{label}` ({e}); failing closed.\n"
        )),
        Ok(md) if md.file_type().is_symlink() || !md.is_file() => Err(format!(
            "Blocked by autocrank hook: `{label}` is a symlink or non-regular file; failing closed.\n"
        )),
        Ok(_) => fs::read_to_string(abs_target).map(Some).map_err(|e| {
            format!(
                "Blocked by autocrank hook: could not read existing `{label}` ({e}); failing closed.\n"
            )
        }),
    }
}

fn check_pre_excerpt_edit_violation(v: &Value, abs_target: &Path) -> Option<String> {
    let existing = match read_existing_file_strict(abs_target, "library/excerpts") {
        Ok(opt) => opt,
        Err(msg) => return Some(msg),
    };
    let before_doc = existing
        .as_deref()
        .and_then(|raw| crate::library::parse_excerpt_doc(raw).ok());
    let Some(simulated) = simulate_claude_edit(v, existing.as_deref()) else {
        return Some(
            "Blocked by autocrank hook: could not simulate edit to `library/excerpts/` safely; failing closed to protect human-only verification and suspect flags.\n"
                .to_string(),
        );
    };
    if let Ok(after_doc) = crate::library::parse_excerpt_doc(&simulated) {
        match crate::library::validate_excerpt_transition(before_doc.as_ref(), &after_doc) {
            Err(reason) => return Some(format!("Blocked by autocrank hook: {reason}.\n")),
            Ok(crate::library::ExcerptTransitionStatus::NewlyVerified) => {
                return Some(
                    "Blocked by autocrank hook: excerpt verification is human-only. Do not set `status = \"verified\"` in `library/excerpts/`; leave the excerpt as `draft`/`ocr_unverified` and pause for the repository owner.\n".to_string(),
                );
            }
            Ok(crate::library::ExcerptTransitionStatus::Allowed) => return None,
        }
    }
    if text_sets_verified_status_raw(&simulated) {
        return Some(
            "Blocked by autocrank hook: excerpt verification is human-only. Do not set `status = \"verified\"` in `library/excerpts/`.\n".to_string(),
        );
    }
    if before_doc
        .as_ref()
        .is_some_and(|d| d.frontmatter.status == ExcerptStatus::Verified || d.frontmatter.suspect)
    {
        return Some(
            "Blocked by autocrank hook: edit would produce an unparseable excerpt file on a verified or suspect excerpt; failing closed.\n".to_string(),
        );
    }
    None
}

fn check_pre_index_provenance_violation(v: &Value, abs_target: &Path) -> Option<String> {
    let existing = match read_existing_file_strict(abs_target, "library/index.toml") {
        Ok(opt) => opt,
        Err(msg) => return Some(msg),
    };
    let old_idx: LibraryIndex = match existing.as_deref() {
        Some(raw) => match toml::from_str(raw) {
            Ok(idx) => idx,
            Err(_) => {
                return Some(
                    "Blocked by autocrank hook: existing `library/index.toml` is invalid TOML; fix it manually or via `autocrank source` instead of editing directly.\n"
                        .to_string(),
                );
            }
        },
        None => LibraryIndex::default(),
    };
    let Some(simulated) = simulate_claude_edit(v, existing.as_deref()) else {
        return Some(
            "Blocked by autocrank hook: could not simulate edit to `library/index.toml` safely; use `autocrank source add` / `attach` / `edit`.\n"
                .to_string(),
        );
    };
    let new_idx: LibraryIndex = match toml::from_str(&simulated) {
        Ok(idx) => idx,
        Err(_) => {
            return Some(
                "Blocked by autocrank hook: edit would produce invalid TOML in `library/index.toml`. Use `autocrank source add` / `attach` / `edit`.\n"
                    .to_string(),
            );
        }
    };
    crate::library::validate_library_index_transition(&old_idx, &new_idx, None)
        .err()
        .map(|reason| {
            format!(
                "Blocked by autocrank hook: do not {reason}. Use `autocrank source add` / `attach` / `edit`.\n"
            )
        })
}

fn is_thread_sources_path(rel: &Path) -> bool {
    let comps: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_string())
        .collect();
    comps.len() == 3
        && comps[0].eq_ignore_ascii_case("threads")
        && comps[2].eq_ignore_ascii_case("sources.toml")
}

fn check_pre_thread_sources_provenance_violation(v: &Value, abs_target: &Path) -> Option<String> {
    let existing = match read_existing_file_strict(abs_target, "sources.toml") {
        Ok(opt) => opt,
        Err(msg) => return Some(msg),
    };
    let old_sf: crate::model::SourcesFile = match existing.as_deref() {
        Some(raw) => match toml::from_str(raw) {
            Ok(sf) => sf,
            Err(_) => {
                return Some(
                    "Blocked by autocrank hook: existing `sources.toml` is invalid TOML; fix it manually instead of editing directly.\n"
                        .to_string(),
                );
            }
        },
        None => crate::model::SourcesFile::default(),
    };
    let Some(simulated) = simulate_claude_edit(v, existing.as_deref()) else {
        return Some(
            "Blocked by autocrank hook: could not simulate edit to `sources.toml` safely; failing closed.\n"
                .to_string(),
        );
    };
    let new_sf: crate::model::SourcesFile = match toml::from_str(&simulated) {
        Ok(sf) => sf,
        Err(_) => {
            return Some(
                "Blocked by autocrank hook: edit would produce invalid TOML in `sources.toml`.\n"
                    .to_string(),
            );
        }
    };
    let old_map = old_sf
        .sources
        .into_iter()
        .map(|(k, v)| (k, v.provenance))
        .collect();
    let new_map = new_sf
        .sources
        .into_iter()
        .map(|(k, v)| (k, v.provenance))
        .collect();
    crate::library::validate_sources_provenance_transition(&old_map, &new_map, "sources.toml")
        .err()
        .map(|reason| format!("Blocked by autocrank hook: do not {reason}.\n"))
}

fn is_thread_toml_path(rel: &Path) -> bool {
    let comps: Vec<String> = rel
        .components()
        .map(|c| c.as_os_str().to_string_lossy().to_string())
        .collect();
    comps.len() == 3
        && comps[0].eq_ignore_ascii_case("threads")
        && comps[2].eq_ignore_ascii_case("thread.toml")
}

fn check_pre_thread_toml_violation(v: &Value, abs_target: &Path) -> Option<String> {
    let existing = match read_existing_file_strict(abs_target, "thread.toml") {
        Ok(Some(raw)) => raw,
        Ok(None) => return None,
        Err(msg) => return Some(msg),
    };
    let old_cfg: crate::model::ThreadConfig = match toml::from_str(&existing) {
        Ok(cfg) => cfg,
        Err(_) => {
            return Some(
                "Blocked by autocrank hook: existing `thread.toml` is invalid TOML; fix it manually instead of editing directly.\n"
                    .to_string(),
            );
        }
    };
    if old_cfg.status != crate::model::ThreadStatus::Settled {
        return None;
    }
    let Some(simulated) = simulate_claude_edit(v, Some(&existing)) else {
        return Some(format!(
            "Blocked by autocrank hook: could not simulate edit to settled thread `{}` (`thread.toml`) safely; ask the user to reopen the thread first.\n",
            old_cfg.title
        ));
    };
    let new_cfg: crate::model::ThreadConfig = match toml::from_str(&simulated) {
        Ok(cfg) => cfg,
        Err(e) => {
            return Some(format!(
                "Blocked by autocrank hook: edit to settled thread `{}` (`thread.toml`) produces invalid TOML ({e}); refusing to bypass settled-thread guards.\n",
                old_cfg.title
            ));
        }
    };
    if new_cfg.status != old_cfg.status {
        return Some(format!(
            "Blocked by autocrank hook: do not change `status` on settled thread `{}` by editing `thread.toml`. Reopening a settled thread (`autocrank thread reopen`) is human-only.\n",
            old_cfg.title
        ));
    }
    if new_cfg.mode != old_cfg.mode {
        return Some(format!(
            "Blocked by autocrank hook: do not change `mode` on settled thread `{}` by editing `thread.toml`. Ask the user to reopen the thread first.\n",
            old_cfg.title
        ));
    }
    None
}

fn is_spools_toml_path(rel: &Path) -> bool {
    let comps: Vec<_> = rel
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .collect();
    comps.len() == 1 && comps[0].eq_ignore_ascii_case("spools.toml")
}

fn check_spool_ref_list(
    spools: &crate::model::SpoolWorkspaceState,
    refs: &[String],
    field: &str,
    forbid_corpus: bool,
) -> Option<String> {
    for raw_ref in refs {
        let Some((mount, item_id)) = crate::identifiers::parse_spool_ref(raw_ref) else {
            continue;
        };
        let Some(m) = spools.get_mount(mount) else {
            return Some(format!(
                "Blocked by autocrank hook: unknown spool mount `@{mount}` in `{field}` (`{raw_ref}`).\n"
            ));
        };
        if forbid_corpus && m.kind.eq_ignore_ascii_case("corpus") {
            return Some(format!(
                "Blocked by autocrank hook: `{raw_ref}` is from a `corpus` spool and must be listed in `sources`, not `deps`.\n"
            ));
        }
        if let Ok(Some(reader)) = crate::spool::open_mounted_spool(spools, mount)
            && reader.get_item(item_id).ok().flatten().is_none()
        {
            if let Ok(Some(ret)) = reader.get_retired(item_id) {
                return Some(format!(
                    "Blocked by autocrank hook: `{raw_ref}` was retired ({}); replacements: [{}].\n",
                    ret.reason,
                    ret.targets.join(", ")
                ));
            }
            let hits = reader.search_fts(mount, item_id, 3).unwrap_or_default();
            let hint = hits
                .iter()
                .map(|h| format!("@{}/{} ({})", h.mount, h.id, h.title))
                .collect::<Vec<_>>()
                .join(", ");
            return Some(format!(
                "Blocked by autocrank hook: unknown spool item `{raw_ref}`.{}\n",
                if hint.is_empty() {
                    String::new()
                } else {
                    format!(" Closest matches: {hint}")
                }
            ));
        }
    }
    None
}

fn check_pre_card_spool_refs(
    ws_root: &Path,
    rel: &Path,
    doc: &crate::model::ClaimDoc,
) -> Option<String> {
    let body_spools =
        crate::workspace_ops::extract_body_spool_refs(&doc.statement_section, &doc.proof_section);
    let has_fm_spools = doc
        .frontmatter
        .deps
        .iter()
        .chain(doc.frontmatter.sources.iter())
        .any(|r| crate::identifiers::parse_spool_ref(r).is_some());
    if body_spools.is_empty() && !has_fm_spools {
        return None;
    }
    let spools = crate::spool::load_spools_workspace_state(ws_root);
    if let Some(msg) = check_spool_ref_list(&spools, &doc.frontmatter.deps, "deps", true) {
        return Some(msg);
    }
    if let Some(msg) = check_spool_ref_list(&spools, &doc.frontmatter.sources, "sources", false) {
        return Some(msg);
    }
    let card_hint = card_slug_from_rel(rel)
        .map(|(th, cid)| format!("{th} {cid}"))
        .unwrap_or_else(|| "<thread> <card>".to_string());
    for (mount, item_id) in &body_spools {
        let linked = doc
            .frontmatter
            .deps
            .iter()
            .chain(doc.frontmatter.sources.iter())
            .any(|x| {
                crate::identifiers::parse_spool_ref(x) == Some((mount.as_str(), item_id.as_str()))
            });
        if !linked {
            return Some(format!(
                "Blocked by autocrank hook: `[[@{mount}/{item_id}]]` appears in `## Statement` or `## Proof` without a matching frontmatter link. Run `autocrank link {card_hint} --auto @{mount}/{item_id}` first (to link and pin it), then retry this edit.\n"
            ));
        }
    }
    None
}

fn conventions_toml_scope(rel: &Path) -> Option<Option<&str>> {
    let comps: Vec<_> = rel
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .collect();
    if comps.len() == 1 && comps[0].eq_ignore_ascii_case("conventions.toml") {
        return Some(None);
    }
    if comps.len() == 3
        && comps[0].eq_ignore_ascii_case("threads")
        && comps[2].eq_ignore_ascii_case("conventions.toml")
    {
        return Some(Some(comps[1]));
    }
    None
}

fn check_pre_conventions_toml_violation(
    v: &Value,
    ws_root: &Path,
    abs_target: &Path,
    scope_thread: Option<&str>,
) -> Option<String> {
    let mut ws = match Workspace::load(ws_root) {
        Ok(w) => w,
        Err(e) => {
            return Some(format!(
                "Blocked by autocrank hook: failed loading workspace while checking statement locks for `conventions.toml` edit ({e}); fix workspace errors first.\n"
            ));
        }
    };
    let mut locked_cards: Vec<(String, String)> = Vec::new();
    // Scan all threads because a locked card in another thread can depend on a Definition in `scope_thread`.
    for (th_slug, td) in &ws.threads {
        for (cid, ev) in &td.evidence {
            if ev.locked_interface_hash.is_some() && td.claims.contains_key(cid) {
                locked_cards.push((th_slug.clone(), cid.clone()));
            }
        }
    }
    if locked_cards.is_empty() {
        return None;
    }

    let existing = match read_existing_file_strict(abs_target, "conventions.toml") {
        Ok(opt) => opt,
        Err(msg) => return Some(msg),
    };
    let simulated = match simulate_claude_edit(v, existing.as_deref()) {
        Some(s) => s,
        None => {
            return Some(format!(
                "Blocked by autocrank hook: could not simulate edit to `{}` safely while {} card(s) in scope are statement-locked (`LOCKED`).\n",
                abs_target.display(),
                locked_cards.len()
            ));
        }
    };
    let new_conv: crate::model::ConventionsFile = match toml::from_str(&simulated) {
        Ok(c) => c,
        Err(e) => {
            return Some(format!(
                "Blocked by autocrank hook: edit to `{}` produces invalid TOML ({e}) while {} card(s) in scope are statement-locked (`LOCKED`).\n",
                abs_target.display(),
                locked_cards.len()
            ));
        }
    };

    let old_eval = evaluate_workspace(&ws);
    if let Some(th) = scope_thread {
        if let Some(td) = ws.threads.get_mut(th) {
            td.conventions = new_conv;
        }
    } else {
        ws.conventions = new_conv;
    }
    let new_eval = evaluate_workspace(&ws);

    let mut broken: Vec<String> = Vec::new();
    for (th, cid) in &locked_cards {
        let old_ih = old_eval.card(th, cid).map(|s| s.interface_hash.as_str());
        let new_ih = new_eval.card(th, cid).map(|s| s.interface_hash.as_str());
        if old_ih != new_ih {
            broken.push(format!("{th}/{cid}"));
        }
    }
    if !broken.is_empty() {
        let sample = broken
            .iter()
            .take(4)
            .cloned()
            .collect::<Vec<_>>()
            .join(", ");
        let extra = if broken.len() > 4 {
            format!(" (+{} more)", broken.len() - 4)
        } else {
            String::new()
        };
        return Some(format!(
            "Blocked by autocrank hook: editing `{}` changes the locked interface hash of {} statement-locked (`LOCKED`) card(s): {sample}{extra}. Ask the repository owner to unlock affected card(s) first.\n",
            scope_thread
                .map(|t| format!("threads/{t}/conventions.toml"))
                .unwrap_or_else(|| "conventions.toml".to_string()),
            broken.len()
        ));
    }
    None
}

fn card_slug_from_rel(rel: &Path) -> Option<(&str, &str)> {
    let comps: Vec<_> = rel
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => s.to_str(),
            _ => None,
        })
        .collect();
    if comps.len() == 4
        && comps[0].eq_ignore_ascii_case("threads")
        && comps[2].eq_ignore_ascii_case("cards")
    {
        let fname = comps[3];
        if fname.len() > 3 && fname.is_char_boundary(fname.len() - 3) {
            let (stem, ext) = fname.split_at(fname.len() - 3);
            if ext.eq_ignore_ascii_case(".md") {
                return Some((comps[1], stem));
            }
        }
    }
    None
}

fn check_pre_card_kind_violation(
    v: &Value,
    ws_root: &Path,
    rel: &Path,
    abs_target: &Path,
) -> Option<String> {
    let (locked_hash, has_any_lock, lock_thread) = if let Some((thread, card)) =
        card_slug_from_rel(rel)
    {
        match crate::workspace::read_evidence_strict(ws_root, thread, card) {
            Ok(ev) => {
                let sh = ev.as_ref().and_then(|e| e.locked_statement_hash.clone());
                let ih_present = ev
                    .as_ref()
                    .is_some_and(|e| e.locked_interface_hash.is_some());
                let locked = sh.is_some() || ih_present;
                (sh, locked, Some(thread))
            }
            Err(_) => {
                return Some(format!(
                    "Blocked by autocrank hook: existing receipt `.evidence/{thread}/{card}.json` is unreadable or corrupt; refusing to bypass statement-lock checks.\n"
                ));
            }
        }
    } else {
        (None, false, None)
    };

    let existing = match read_existing_file_strict(abs_target, &rel.display().to_string()) {
        Ok(Some(raw)) => raw,
        Ok(None) => {
            if has_any_lock {
                return Some(format!(
                    "Blocked by autocrank hook: `{}` has a statement-locked receipt in `.evidence/` but card file is missing; failing closed.\n",
                    rel.display()
                ));
            }
            let Some(simulated) = simulate_claude_edit(v, None) else {
                return Some(format!(
                    "Blocked by autocrank hook: could not simulate edit to `{}` safely; failing closed.\n",
                    rel.display()
                ));
            };
            if let Ok(parsed_doc) = crate::workspace::parse_claim_file(&simulated)
                && let Some(spool_err) = check_pre_card_spool_refs(ws_root, rel, &parsed_doc)
            {
                return Some(spool_err);
            }
            return None;
        }
        Err(msg) => return Some(msg),
    };
    let Ok((old_fm, _)) = crate::workspace::split_frontmatter(&existing) else {
        return Some(format!(
            "Blocked by autocrank hook: existing card `{}` has invalid frontmatter; failing closed rather than bypassing card guards.\n",
            rel.display()
        ));
    };

    let simulated = match simulate_claude_edit(v, Some(&existing)) {
        Some(s) => s,
        None => {
            return Some(format!(
                "Blocked by autocrank hook: could not simulate edit to card `{}` safely; failing closed to protect card kind, lifecycle, spool links, and statement locks.\n",
                old_fm.title
            ));
        }
    };

    if has_any_lock {
        let new_doc = match crate::workspace::parse_claim_file(&simulated) {
            Ok(doc) => doc,
            Err(_) => {
                return Some(format!(
                    "Blocked by autocrank hook: card `{}` is statement-locked (`LOCKED`); edit would produce an unparseable card file.\n",
                    old_fm.title
                ));
            }
        };
        if let Some(ref want_hash) = locked_hash {
            let new_hash = crate::merkle::compute_card_statement_hash(
                new_doc.frontmatter.kind,
                &new_doc.statement_section,
            );
            if new_hash != *want_hash {
                return Some(format!(
                    "Blocked by autocrank hook: card `{}` is statement-locked (`LOCKED`). Do not alter `## Statement` (or `## Definition`/`## Example`) without explicit user approval and `autocrank lock-statement --unlock`.\n",
                    old_fm.title
                ));
            }
        }
        if let Some(thread) = lock_thread
            && let Err(msg) = crate::workspace::check_locked_frontmatter_edit(
                ws_root,
                thread,
                &old_fm,
                &new_doc.frontmatter,
            )
        {
            return Some(format!(
                "Blocked by autocrank hook: card `{}` — {msg}\n",
                old_fm.title
            ));
        }
    }

    if let Ok((new_fm, _)) = crate::workspace::split_frontmatter(&simulated) {
        if old_fm.kind == CardKind::Claim && new_fm.kind != CardKind::Claim {
            return Some(format!(
                "Blocked by autocrank hook: do not downgrade existing `claim` card `{}` to `kind = \"{}\"` (ask the user or archive/supersede it explicitly).\n",
                old_fm.title,
                new_fm.kind.label()
            ));
        }
        if old_fm.lifecycle != new_fm.lifecycle {
            return Some(format!(
                "Blocked by autocrank hook: do not change card `{}` lifecycle from `{}` to `{}` by hand-editing frontmatter (ask the user for explicit lifecycle changes).\n",
                old_fm.title, old_fm.lifecycle, new_fm.lifecycle
            ));
        }
    }
    if let Ok(parsed_doc) = crate::workspace::parse_claim_file(&simulated)
        && let Some(spool_err) = check_pre_card_spool_refs(ws_root, rel, &parsed_doc)
    {
        return Some(spool_err);
    }
    None
}

fn check_post_excerpt_integrity(
    ws_root: &Path,
    rel: &Path,
    loaded_lib: Option<&crate::library::LibraryData>,
) -> Option<String> {
    if !is_excerpt_path(rel) {
        return None;
    }
    let comps: Vec<String> = rel
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().to_string()),
            _ => None,
        })
        .collect();
    if comps.len() != 4 {
        return None;
    }
    let src_id = comps[2].as_str();
    let fname = comps[3].as_str();
    let ex_slug = if fname.len() > 3 && fname.is_char_boundary(fname.len() - 3) {
        let (stem, ext) = fname.split_at(fname.len() - 3);
        ext.eq_ignore_ascii_case(".md").then_some(stem)?
    } else {
        return None;
    };
    let rel_str = rel.to_string_lossy().replace('\\', "/");
    let owned_lib;
    let lib = match loaded_lib {
        Some(l) => l,
        None => {
            owned_lib = crate::library::load_library(ws_root);
            &owned_lib
        }
    };
    let doc = lib.excerpts.get(src_id)?.get(ex_slug)?;
    match lib.effective_excerpt_status(src_id, ex_slug) {
        crate::library::EffectiveExcerptStatus::UnreadableReceipt => Some(format!(
            "ERROR (autocrank hook): `{rel_str}` has an unreadable verification receipt at `.evidence/_excerpts/{src_id}/{ex_slug}.json`. Repair or re-verify it in a human session."
        )),
        crate::library::EffectiveExcerptStatus::ModifiedAfterVerify => Some(format!(
            "ERROR (autocrank hook): `{rel_str}` has `status = \"verified\"`, but its verbatim text no longer matches `.evidence/_excerpts/{src_id}/{ex_slug}.json`. Demote to `draft` for human re-verification or move remarks under `## Notes`."
        )),
        crate::library::EffectiveExcerptStatus::MissingReceipt => {
            if !crate::library::excerpt_matches_source_tex(ws_root, src_id, &doc.verbatim_body) {
                Some(format!(
                    "ERROR (autocrank hook): `{rel_str}` was written with `status = \"verified\"` without a human verification receipt in `.evidence/_excerpts/`. Excerpt verification is human-only: set `status = \"draft\"` or `\"ocr_unverified\"` instead."
                ))
            } else {
                None
            }
        }
        crate::library::EffectiveExcerptStatus::Verified
        | crate::library::EffectiveExcerptStatus::Draft
        | crate::library::EffectiveExcerptStatus::OcrUnverified
        | crate::library::EffectiveExcerptStatus::Missing => None,
    }
}

fn split_shell_segments(cmd: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let bytes = cmd.as_bytes();
    let mut start = 0usize;
    let mut i = 0usize;
    let mut in_single = false;
    let mut in_double = false;
    let mut escaped = false;
    while i < bytes.len() {
        let b = bytes[i];
        if in_single {
            if b == b'\'' {
                in_single = false;
            }
            i += 1;
            continue;
        }
        if escaped {
            escaped = false;
            i += 1;
            continue;
        }
        if in_double {
            if b == b'\\' {
                escaped = true;
            } else if b == b'"' {
                in_double = false;
            }
            i += 1;
            continue;
        }
        match b {
            b'\\' => {
                escaped = true;
                i += 1;
            }
            b'\'' => {
                in_single = true;
                i += 1;
            }
            b'"' => {
                in_double = true;
                i += 1;
            }
            b';' | b'\n' | b'|' | b'&' => {
                out.push(&cmd[start..i]);
                if i + 1 < bytes.len() && bytes[i + 1] == b && matches!(b, b'|' | b'&') {
                    i += 2;
                } else {
                    i += 1;
                }
                start = i;
            }
            _ => i += 1,
        }
    }
    out.push(&cmd[start..]);
    out
}

/// Fail-closed allowlist for `autocrank card|claim set-kind`: permits ONLY plain, unquoted,
/// unexpanded promotions to `claim` (or its claim aliases) and blocks every downgrade, obfuscation,
/// quoting, escaping, variable/command expansion, subshell, or unknown flag.
fn is_allowed_agent_set_kind_segment(seg: &str) -> bool {
    if seg
        .chars()
        .any(|c| matches!(c, '\'' | '"' | '`' | '$' | '\\' | '(' | ')' | '{' | '}'))
    {
        return false;
    }
    let tokens: Vec<String> = seg
        .split_whitespace()
        .map(|t| t.to_ascii_lowercase())
        .collect();
    let Some(ac_idx) = tokens
        .iter()
        .position(|t| t == "autocrank" || t.ends_with("/autocrank"))
    else {
        return false;
    };
    let mut i = ac_idx + 1;
    // Skip optional global `--root <dir>` / `--root=<dir>` before `card|claim`
    while i < tokens.len() {
        if tokens[i] == "--root" {
            i += 2;
        } else if tokens[i].starts_with("--root=") {
            i += 1;
        } else {
            break;
        }
    }
    if i + 1 >= tokens.len()
        || !matches!(tokens[i].as_str(), "card" | "claim")
        || tokens[i + 1] != "set-kind"
    {
        return false;
    }
    i += 2;
    let mut positionals: Vec<&str> = Vec::new();
    while i < tokens.len() {
        let tok = tokens[i].as_str();
        if tok == "--root" {
            if i + 1 >= tokens.len() {
                return false;
            }
            i += 2;
            continue;
        }
        if tok.starts_with("--root=") || tok == "--force" {
            i += 1;
            continue;
        }
        if tok.starts_with('-') {
            return false;
        }
        positionals.push(tok);
        i += 1;
    }
    positionals.len() == 3
        && matches!(
            positionals[2],
            "claim" | "lemma" | "theorem" | "proposition" | "corollary"
        )
}

fn is_safe_git_segment(seg: &str) -> bool {
    if seg.contains("$(")
        || seg.contains('`')
        || seg.contains("<(")
        || seg.contains(">(")
        || seg.contains('>')
    {
        return false;
    }
    let raw_tokens: Vec<&str> = seg.split_whitespace().collect();
    let Some(first_raw) = raw_tokens.first().copied() else {
        return false;
    };
    let first = first_raw.to_ascii_lowercase();
    if first != "git" && !first.ends_with("/git") {
        return false;
    }
    if raw_tokens.iter().any(|t| {
        let low = t.to_ascii_lowercase();
        low == "--output" || low.starts_with("--output=")
    }) {
        return false;
    }
    let mut i = 1usize;
    while i < raw_tokens.len() {
        let raw_tok = raw_tokens[i];
        let tok = raw_tok.to_ascii_lowercase();
        if raw_tok == "-C" {
            i += 2;
            continue;
        }
        if raw_tok == "-c" || raw_tok.starts_with("-c") || tok.starts_with("--config") {
            return false;
        }
        if tok == "--no-pager" || tok.starts_with("--git-dir=") || tok.starts_with("--work-tree=") {
            i += 1;
            continue;
        }
        if tok == "--git-dir" || tok == "--work-tree" {
            i += 2;
            continue;
        }
        if raw_tok.starts_with('-') {
            return false;
        }
        return matches!(
            tok.as_str(),
            "status" | "diff" | "log" | "show" | "commit" | "branch" | "rev-parse" | "add" | "tag"
        );
    }
    false
}

fn contains_word_verified(s: &str) -> bool {
    let bytes = s.as_bytes();
    let needle = b"verified";
    let mut pos = 0usize;
    while let Some(rel) = s[pos..].find("verified") {
        let start = pos + rel;
        let end = start + needle.len();
        let prev_ok =
            start == 0 || !(bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_');
        let next_ok =
            end == bytes.len() || !(bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_');
        if prev_ok && next_ok {
            return true;
        }
        pos = start + 1;
    }
    false
}

fn has_shell_file_mutator(low: &str) -> bool {
    low.contains('>')
        || low.contains("tee ")
        || low.contains("rm ")
        || low.contains("unlink ")
        || low.contains("mv ")
        || low.contains("cp ")
        || low.contains("sed -i")
        || low.contains("sed --in-place")
        || low.contains("perl -i")
        || low.contains("perl -p")
        || low.contains("truncate ")
        || low.contains("dd ")
        || low.contains("python")
        || low.contains("node ")
        || low.contains("ruby ")
        || low.contains("awk ")
        || low.contains("patch ")
        || low.contains("install ")
        || low.contains("ln ")
        || low.contains("checkout ")
        || low.contains("restore ")
}

/// Canonical registry of human-only CLI gates enforced across interactive TTY checks,
/// `AUTOCRANK_COOK_WORKER` command policy, and PreToolUse bash hooks.
#[cfg(test)]
pub(crate) const HUMAN_ONLY_GATES: &[(&str, &[&str])] = &[
    ("verify", &["autocrank", "verify", "main", "c1"]),
    (
        "lock-statement --unlock",
        &["autocrank", "lock-statement", "main", "c1", "--unlock"],
    ),
    ("migrate-hashes", &["autocrank", "migrate-hashes"]),
    ("thread reopen", &["autocrank", "thread", "reopen", "main"]),
    (
        "card set-kind downgrade",
        &["autocrank", "card", "set-kind", "main", "c1", "example"],
    ),
    (
        "source verify-excerpt",
        &["autocrank", "source", "verify-excerpt", "s1", "ex1"],
    ),
    (
        "source suspect --clear",
        &["autocrank", "source", "suspect", "s1", "ex1", "--clear"],
    ),
    (
        "source erratum --clear",
        &["autocrank", "source", "erratum", "s1", "ex1", "--clear"],
    ),
    (
        "source edit --clear-flags",
        &["autocrank", "source", "edit", "s1", "--clear-flags"],
    ),
    (
        "source attach --force",
        &[
            "autocrank",
            "source",
            "attach",
            "s1",
            "paper.pdf",
            "--force",
        ],
    ),
    ("spool trust", &["autocrank", "spool", "trust", "stacks"]),
    (
        "spool update",
        &[
            "autocrank",
            "spool",
            "update",
            "stacks",
            "--from",
            "s.spool",
        ],
    ),
    (
        "spool store prune --apply",
        &[
            "autocrank",
            "spool",
            "store",
            "prune",
            "--unused-in-workspace",
            "--apply",
        ],
    ),
    (
        "suspect --clear",
        &["autocrank", "suspect", "@stacks/01MB", "--clear"],
    ),
    ("trust approve", &["autocrank", "trust", "approve"]),
    ("trust revoke", &["autocrank", "trust", "revoke"]),
    ("upgrade", &["autocrank", "upgrade"]),
];

fn autocrank_subcommand_block_reason(seg_tokens: &[&str]) -> Option<&'static str> {
    let ac_idx = seg_tokens.iter().position(|t| {
        *t == "autocrank" || t.ends_with("/autocrank") || t.ends_with("=autocrank")
    })?;
    let mut j = ac_idx + 1;
    while j < seg_tokens.len() {
        if seg_tokens[j] == "--root" {
            j += 2;
        } else if seg_tokens[j].starts_with("--root=") {
            j += 1;
        } else {
            break;
        }
    }
    match (
        seg_tokens.get(j).copied(),
        seg_tokens.get(j + 1).copied(),
        seg_tokens.get(j + 2).copied(),
    ) {
        (Some("verify"), _, _) => Some(
            "Blocked by autocrank hook: `autocrank verify` (human sign-off) is human-only. Run `autocrank referee run` for blind auditing and leave human sign-off to the repository owner.\n",
        ),
        (Some("migrate-hashes"), _, _) => Some(
            "Blocked by autocrank hook: `autocrank migrate-hashes` can backfill human-only excerpt verification receipts. Run it in an interactive terminal as the repository owner.\n",
        ),
        (Some("thread"), Some("reopen"), _) => Some(
            "Blocked by autocrank hook: `autocrank thread reopen` is human-only. Ask the repository owner to reopen a settled thread in an interactive terminal.\n",
        ),
        (Some("spool"), Some("trust"), _) => Some(
            "Blocked by autocrank hook: `autocrank spool trust` is human-only. Ask the repository owner to review the spool SHA-256 and promote trust in an interactive terminal or `autocrank serve`.\n",
        ),
        (Some("spool"), Some("update"), _) if !seg_tokens.contains(&"--dry-run") => Some(
            "Blocked by autocrank hook: `autocrank spool update` (without `--dry-run`) is human-only. Preview with `--dry-run` and ask the repository owner to apply spool updates.\n",
        ),
        (Some("spool"), Some("store"), Some("prune")) if seg_tokens.contains(&"--apply") => Some(
            "Blocked by autocrank hook: `autocrank spool store prune --apply` is human-only. Preview without `--apply` and ask the repository owner to delete blobs from the shared machine spool store.\n",
        ),
        (Some("trust"), Some("approve"), _) => Some(
            "Blocked by autocrank hook: `autocrank trust approve` is human-only. Ask the repository owner to inspect `autocrank trust show` and approve custom commands in an interactive terminal.\n",
        ),
        (Some("trust"), Some("revoke"), _) => Some(
            "Blocked by autocrank hook: `autocrank trust revoke` is human-only. Ask the repository owner to manage machine-local command trust in an interactive terminal.\n",
        ),
        (Some("upgrade"), _, _) if !seg_tokens.contains(&"--check") => Some(
            "Blocked by autocrank hook: `autocrank upgrade` (without `--check`) is human-only. Ask the repository owner to upgrade the `autocrank` binary in an interactive terminal.\n",
        ),
        _ => None,
    }
}

pub(crate) fn bash_command_block_reason(cmd: &str) -> Option<&'static str> {
    let mut non_exempt = Vec::new();
    for seg in split_shell_segments(cmd) {
        if is_safe_git_segment(seg) {
            continue;
        }
        non_exempt.push(seg);
        let seg_low = seg.to_ascii_lowercase();
        if seg_low.contains("verify-excerpt") {
            return Some(
                "Blocked by autocrank hook: `autocrank source verify-excerpt` is human-only. Leave new excerpts as `draft` or `ocr_unverified` and pause for the repository owner to verify them against the source PDF.\n",
            );
        }
        if seg_low.contains("autocrank")
            && seg_low.contains("suspect")
            && seg_low.contains("--clear")
        {
            return Some(
                "Blocked by autocrank hook: `autocrank source suspect --clear` is human-only. Leave suspect flags for the repository owner to clear in an interactive terminal or `autocrank serve`.\n",
            );
        }
        if seg_low.contains("autocrank")
            && seg_low.contains("erratum")
            && seg_low.contains("--clear")
        {
            return Some(
                "Blocked by autocrank hook: `autocrank source erratum --clear` is human-only. Leave erratum flags for the repository owner to clear in an interactive terminal or `autocrank serve`.\n",
            );
        }
        if seg_low.contains("autocrank") && seg_low.contains("--clear-flags") {
            return Some(
                "Blocked by autocrank hook: `autocrank source edit --clear-flags` is human-only. Leave soft scan flags for the repository owner to review and clear in an interactive terminal or `autocrank serve`.\n",
            );
        }
        if seg_low.contains("autocrank")
            && seg_low.contains("attach")
            && seg_low.contains("--force")
        {
            return Some(
                "Blocked by autocrank hook: `autocrank source attach --force` is human-only. Ask the repository owner to replace an existing PDF attachment in an interactive terminal.\n",
            );
        }
        if seg_low.contains("lock-statement") && seg_low.contains("--unlock") {
            return Some(
                "Blocked by autocrank hook: `autocrank lock-statement --unlock` is human-only. Ask the repository owner to unlock the statement in an interactive terminal or `autocrank serve`.\n",
            );
        }
        if seg_low.contains("--allow-api-billing")
            || seg_low.contains("autocrank_allow_api_billing")
        {
            return Some(
                "Blocked by autocrank hook: overriding Quota-only runner billing (`--allow-api-billing` / `AUTOCRANK_ALLOW_API_BILLING`) is human-only. Ask the repository owner to opt in via Settings or an interactive terminal.\n",
            );
        }
        if seg_low.contains("autocrank_use_env_proxy") {
            return Some(
                "Blocked by autocrank hook: overriding SSRF proxy isolation (`AUTOCRANK_USE_ENV_PROXY`) is human-only. Ask the repository owner to configure it in their shell if an institutional proxy is required.\n",
            );
        }
        if seg_low.contains("autocrank_repo") {
            return Some("Blocked by autocrank hook: overriding `AUTOCRANK_REPO` is disallowed.\n");
        }
        if seg_low.contains("autocrank")
            && seg_low.contains("set-kind")
            && !is_allowed_agent_set_kind_segment(seg)
        {
            return Some(
                "Blocked by autocrank hook: downgrading or obfuscating `autocrank card set-kind` is human-only. Agents may only run plain literal promotions to `claim` (e.g. `autocrank card set-kind <thread> <card> claim`).\n",
            );
        }
        // Block `autocrank [--root <dir>] verify <thread> <claim>` (human-only sign-off), while allowing `manuscript verify`.
        let norm_seg: String = seg_low
            .chars()
            .map(|ch| match ch {
                '\'' | '"' | '!' | '(' | ')' | '`' => ' ',
                other => other,
            })
            .collect();
        let seg_tokens: Vec<&str> = norm_seg.split_whitespace().collect();
        if let Some(reason) = autocrank_subcommand_block_reason(&seg_tokens) {
            return Some(reason);
        }
    }
    let non_exempt_low = non_exempt.join("\n").to_ascii_lowercase();
    if non_exempt_low.contains(".evidence")
        && (has_shell_file_mutator(&non_exempt_low) || non_exempt_low.contains("--output"))
    {
        return Some(
            "Blocked by autocrank hook: never mutate `.evidence/` directly via shell commands. Use `autocrank run-check`, `autocrank referee record`, `autocrank manuscript verify`, or `autocrank verify`.\n",
        );
    }
    if targets_hook_config_or_dir(&non_exempt_low)
        && (has_shell_file_mutator(&non_exempt_low) || non_exempt_low.contains("--output"))
    {
        return Some(
            "Blocked by autocrank hook: never modify or remove `.claude/settings*.json`, `.agents/hooks.json`, or hook directories via shell commands. Hook configuration is managed by the repository owner.\n",
        );
    }
    if non_exempt_low.contains("library/excerpts") {
        if contains_word_verified(&non_exempt_low) {
            return Some(
                "Blocked by autocrank hook: do not mark `library/excerpts/` entries as `verified` from a shell command. Excerpt verification is human-only.\n",
            );
        }
        if has_shell_file_mutator(&non_exempt_low) {
            return Some(
                "Blocked by autocrank hook: do not mutate `library/excerpts/` via shell commands. Use `autocrank source add-excerpt`, `autocrank source suspect`, or Edit tools (verified statements and suspect clearing are human-only).\n",
            );
        }
    }
    if (non_exempt_low.contains("library/index.toml") || non_exempt_low.contains("sources.toml"))
        && has_shell_file_mutator(&non_exempt_low)
    {
        return Some(
            "Blocked by autocrank hook: do not mutate `library/index.toml` or `sources.toml` via shell commands. Use `autocrank source add`, `autocrank source edit`, or `autocrank source attach`.\n",
        );
    }
    if non_exempt_low.contains("/cards/")
        && has_shell_file_mutator(&non_exempt_low)
        && non_exempt_low.contains("kind")
    {
        return Some(
            "Blocked by autocrank hook: do not rewrite card `kind` via shell commands. Use `autocrank card set-kind` (downgrading a `claim` is human-only).\n",
        );
    }
    if non_exempt_low.contains("thread.toml")
        && has_shell_file_mutator(&non_exempt_low)
        && (non_exempt_low.contains("status") || non_exempt_low.contains("mode"))
    {
        return Some(
            "Blocked by autocrank hook: do not rewrite `thread.toml` status or mode via shell commands. Use `autocrank thread edit`, `settle`, `park`, or ask the repository owner to run `autocrank thread reopen`.\n",
        );
    }
    None
}

fn is_checked_workspace_path(rel: &Path) -> bool {
    matches!(
        rel.components().next(),
        Some(Component::Normal(first))
            if matches!(
                first.to_str(),
                Some("threads" | "manuscripts" | "library" | "project.toml" | "conventions.toml")
            )
    )
}

fn format_stale_preview(prefix: &str, cards: &[String], max_show: usize) -> Option<String> {
    if cards.is_empty() {
        return None;
    }
    let preview: Vec<&str> = cards.iter().take(max_show).map(|s| s.as_str()).collect();
    let extra = cards.len().saturating_sub(preview.len());
    let tail = if extra > 0 {
        format!(" (+{extra} more)")
    } else {
        String::new()
    };
    Some(format!("{prefix}: {}{tail}", preview.join(", ")))
}

fn collect_katex_post_warnings(ws_root: &Path, edited_rel: &Path, rel_str: &str) -> Vec<String> {
    let mut warnings = Vec::new();
    let abs_path = ws_root.join(edited_rel);
    if !abs_path.is_file() {
        return warnings;
    }
    if rel_str == "conventions.toml"
        || (rel_str.starts_with("threads/") && rel_str.ends_with("/conventions.toml"))
    {
        if let Ok(raw) = fs::read_to_string(&abs_path)
            && let Ok(conv) = toml::from_str::<crate::model::ConventionsFile>(&raw)
        {
            for w in crate::katex_lint::lint_katex_conventions(&conv) {
                warnings.push(format!("{rel_str}: {w}"));
            }
            for w in crate::conventions::lint_defaults_map(rel_str, &conv.defaults) {
                warnings.push(w);
            }
        }
    } else if is_card_path(edited_rel)
        && let Ok(raw) = fs::read_to_string(&abs_path)
    {
        if let Ok((_, body)) = crate::workspace::split_frontmatter(&raw)
            && let Some((line_no, msg)) = crate::workspace::notes_subheading_warning(&body)
        {
            let file_line = line_no + crate::workspace::card_frontmatter_line_offset(&raw);
            warnings.push(format!(
                "{rel_str}:L{file_line}: [notes_subheading_hashed] {msg}"
            ));
        }
        for w in crate::katex_lint::lint_card_markdown_file(&raw) {
            warnings.push(format!("{rel_str}:L{}: [{}] {}", w.line, w.code, w.message));
        }
    }
    warnings
}

fn collect_stale_post_warnings(
    ws: &Workspace,
    ws_eval: &crate::merkle::WorkspaceEvaluation,
    edited_rel: &Path,
    rel_str: &str,
) -> Vec<String> {
    let mut warnings = Vec::new();
    let comps: Vec<String> = edited_rel
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().to_string()),
            _ => None,
        })
        .collect();

    if comps.len() == 4
        && comps[0] == "threads"
        && comps[2] == "cards"
        && let Some(card_slug) = comps[3].strip_suffix(".md")
    {
        let th_slug = comps[1].as_str();
        if let Some(st) = ws_eval.card(th_slug, card_slug) {
            if st.check_modified_since_referee {
                warnings.push(format!(
                    "{th_slug}/{card_slug}: bound check script modified since last blind referee pass (re-run referee)"
                ));
            }
            if st.state == EpistemicState::Stale {
                warnings.push(format!(
                    "{th_slug}/{card_slug}: receipts are now stale ({}; re-run checks/referee)",
                    st.label
                ));
            }
        }
        // Mention up to 3 directly dependent active cards that became stale
        let mut stale_deps = Vec::new();
        for (other_th, td) in &ws.threads {
            for (other_cid, other_doc) in &td.claims {
                if other_doc.frontmatter.lifecycle != crate::model::Lifecycle::Active {
                    continue;
                }
                let depends_on_edited = other_doc.frontmatter.deps.iter().any(|raw_dep| {
                    let (dt, dc) = crate::merkle::parse_card_ref(other_th, raw_dep);
                    dt == th_slug && dc == card_slug
                });
                if depends_on_edited
                    && let Some(ost) = ws_eval.card(other_th, other_cid)
                    && ost.state == EpistemicState::Stale
                {
                    stale_deps.push(format!("{other_th}/{other_cid}"));
                }
            }
        }
        if let Some(msg) =
            format_stale_preview("direct dependent card(s) now stale", &stale_deps, 3)
        {
            warnings.push(msg);
        }
    } else if comps.len() >= 3 && comps[0] == "threads" {
        let th_slug = comps[1].as_str();
        let rel_in_thread = comps[2..].join("/");
        if let Some(td) = ws.threads.get(th_slug) {
            if rel_in_thread == "conventions.toml" {
                let mut stale_cards = Vec::new();
                for (cid, doc) in &td.claims {
                    if doc.frontmatter.lifecycle == crate::model::Lifecycle::Active
                        && let Some(st) = ws_eval.card(th_slug, cid)
                        && st.state == EpistemicState::Stale
                    {
                        stale_cards.push(format!("{th_slug}/{cid}"));
                    }
                }
                if let Some(msg) = format_stale_preview(
                    "card(s) in thread now stale after convention edit",
                    &stale_cards,
                    4,
                ) {
                    warnings.push(msg);
                }
            } else {
                for (cid, doc) in &td.claims {
                    if doc.frontmatter.lifecycle != crate::model::Lifecycle::Active {
                        continue;
                    }
                    let binds_check = doc
                        .frontmatter
                        .checks
                        .iter()
                        .any(|ch| ch.path.trim_start_matches("./") == rel_in_thread);
                    let binds_pf = doc.frontmatter.proof_file.as_deref().is_some_and(|pf| {
                        let phys = crate::proof_file::proof_file_path_str(Some(&td.dir), pf);
                        phys.trim_start_matches("./") == rel_in_thread
                    });
                    if !binds_check && !binds_pf {
                        continue;
                    }
                    if let Some(st) = ws_eval.card(th_slug, cid) {
                        if st.check_modified_since_referee {
                            warnings.push(format!(
                                "{th_slug}/{cid}: bound check script modified since last blind referee pass (re-run referee)"
                            ));
                        }
                        if st.state == EpistemicState::Stale {
                            warnings.push(format!(
                                "{th_slug}/{cid}: receipts are now stale ({}; re-run checks/referee)",
                                st.label
                            ));
                        }
                    }
                }
            }
        }
    } else if rel_str == "conventions.toml" {
        let mut stale_cards = Vec::new();
        for (th_slug, td) in &ws.threads {
            for (cid, doc) in &td.claims {
                if doc.frontmatter.lifecycle == crate::model::Lifecycle::Active
                    && let Some(st) = ws_eval.card(th_slug, cid)
                    && st.state == EpistemicState::Stale
                {
                    stale_cards.push(format!("{th_slug}/{cid}"));
                }
            }
        }
        if let Some(msg) = format_stale_preview(
            "card(s) now stale after shared convention edit",
            &stale_cards,
            4,
        ) {
            warnings.push(msg);
        }
    }

    warnings
}

fn collect_post_edit_feedback(ws_root: &Path, edited_rel: &Path) -> (Vec<String>, Vec<String>) {
    if crate::git::is_git_merge_in_progress(ws_root) {
        // While resolving a multi-file merge conflict one file at a time, only validate that
        // the file just edited no longer contains raw Git conflict markers (plus excerpt integrity).
        let mut errs = Vec::new();
        let p = ws_root.join(edited_rel);
        if p.is_file()
            && let Ok(text) = fs::read_to_string(&p)
            && crate::merge::has_conflict_markers(&text)
        {
            errs.push(format!(
                "{}: still contains unresolved Git conflict markers (`<<<<<<<`)",
                edited_rel.display()
            ));
        }
        if let Some(ex_err) = check_post_excerpt_integrity(ws_root, edited_rel, None) {
            errs.insert(0, ex_err);
        }
        return (errs, Vec::new());
    }

    let rel_str = edited_rel.to_string_lossy().replace('\\', "/");
    if rel_str.starts_with("threads/")
        && rel_str.contains("/notes/")
        && edited_rel
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("md"))
    {
        let mut errs = Vec::new();
        let mut warnings = Vec::new();
        let abs_path = ws_root.join(edited_rel);
        if abs_path.is_file()
            && let Ok(raw) = fs::read_to_string(&abs_path)
        {
            if crate::merge::has_conflict_markers(&raw) {
                errs.push(format!(
                    "{rel_str}: unresolved Git conflict markers (`<<<<<<<`)"
                ));
            }
            for w in crate::katex_lint::lint_note_markdown_file(&raw) {
                warnings.push(format!("{rel_str}:L{}: [{}] {}", w.line, w.code, w.message));
            }
        }
        return (errs, warnings);
    }

    let mut warnings = collect_katex_post_warnings(ws_root, edited_rel, &rel_str);
    let mut errs: Vec<String> = crate::merge::scan_workspace_conflict_markers(ws_root)
        .into_iter()
        .map(|f| format!("{f}: unresolved Git conflict markers (`<<<<<<<`)"))
        .collect();

    let ws = match Workspace::load(ws_root) {
        Ok(w) => w,
        Err(e) => {
            errs.push(format!("workspace load failed: {e:#}"));
            if let Some(ex_err) = check_post_excerpt_integrity(ws_root, edited_rel, None) {
                errs.insert(0, ex_err);
            }
            return (errs, warnings);
        }
    };

    let ws_eval = evaluate_workspace(&ws);
    errs.extend(ws_eval.diagnostics.clone());
    let (tc_errs, tc_warns) = crate::workspace_ops::validate_thread_configs(&ws, None);
    errs.extend(tc_errs);
    if is_thread_toml_path(edited_rel) {
        warnings.extend(tc_warns);
    }
    for (slug, te) in &ws_eval.threads {
        for (cid, st) in &te.states {
            if st.state == EpistemicState::Cycle {
                errs.push(format!("{slug}/{cid}: dependency cycle"));
            }
        }
    }
    if let Some(ex_err) = check_post_excerpt_integrity(ws_root, edited_rel, Some(&ws.library)) {
        errs.insert(0, ex_err);
    }

    let (ms_errs, ms_warns) = manuscript_hook::collect_manuscript_post_feedback(&ws, edited_rel);
    errs.extend(ms_errs);
    warnings.extend(ms_warns);

    warnings.extend(collect_stale_post_warnings(
        &ws, &ws_eval, edited_rel, &rel_str,
    ));
    (errs, warnings)
}

fn agy_hook_payload_has_error(parsed: &Value) -> bool {
    match parsed.get("error") {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::String(s)) => !s.trim().is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(m)) => !m.is_empty(),
        Some(_) => true,
    }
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
        Err(_) => {
            if matches!(
                event,
                EditHookEvent::ClaudePre | EditHookEvent::ClaudePreBash
            ) {
                return HookOutcome {
                    exit_code: 2,
                    stdout: String::new(),
                    stderr: "Blocked by autocrank hook: malformed JSON payload on PreToolUse stdin (failing closed).\n"
                        .to_string(),
                };
            }
            return ok_noop(event);
        }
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

    let ws_root = find_ws_root_upward(&abs_target)
        .or_else(|| {
            canonicalize_nearest_ancestor(&abs_target).and_then(|c| find_ws_root_upward(&c))
        })
        .or_else(|| find_ws_root_upward(&cwd));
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
            } else if is_hook_config_path(&rel) {
                HookOutcome {
                    exit_code: 2,
                    stdout: String::new(),
                    stderr: "Blocked by autocrank hook: never edit `.claude/settings*.json` or `.agents/hooks.json` directly. Hook configuration is managed by the repository owner.\n".to_string(),
                }
            } else if is_excerpt_path(&rel)
                && let Some(err) = check_pre_excerpt_edit_violation(&parsed, &abs_target)
            {
                HookOutcome {
                    exit_code: 2,
                    stdout: String::new(),
                    stderr: err,
                }
            } else if is_library_index_path(&rel)
                && let Some(err) = check_pre_index_provenance_violation(&parsed, &abs_target)
            {
                HookOutcome {
                    exit_code: 2,
                    stdout: String::new(),
                    stderr: err,
                }
            } else if is_thread_sources_path(&rel)
                && let Some(err) =
                    check_pre_thread_sources_provenance_violation(&parsed, &abs_target)
            {
                HookOutcome {
                    exit_code: 2,
                    stdout: String::new(),
                    stderr: err,
                }
            } else if is_thread_toml_path(&rel)
                && let Some(err) = check_pre_thread_toml_violation(&parsed, &abs_target)
            {
                HookOutcome {
                    exit_code: 2,
                    stdout: String::new(),
                    stderr: err,
                }
            } else if let Some(scope_thread) = conventions_toml_scope(&rel)
                && let Some(err) = check_pre_conventions_toml_violation(
                    &parsed,
                    &ws_root,
                    &abs_target,
                    scope_thread,
                )
            {
                HookOutcome {
                    exit_code: 2,
                    stdout: String::new(),
                    stderr: err,
                }
            } else if is_spools_toml_path(&rel) {
                HookOutcome {
                    exit_code: 2,
                    stdout: String::new(),
                    stderr: "Blocked by autocrank hook: do not hand-edit `spools.toml`. Use `autocrank spool add|fetch|update|remove|trust`.\n".to_string(),
                }
            } else if is_card_path(&rel)
                && let Some(err) =
                    check_pre_card_kind_violation(&parsed, &ws_root, &rel, &abs_target)
            {
                HookOutcome {
                    exit_code: 2,
                    stdout: String::new(),
                    stderr: err,
                }
            } else {
                ok_noop(event)
            }
        }
        EditHookEvent::ClaudePost => {
            if !is_checked_workspace_path(&rel) {
                return ok_noop(event);
            }
            let (errs, warnings) = collect_post_edit_feedback(&ws_root, &rel);
            if !errs.is_empty() {
                let mut msg = format!(
                    "autocrank check failed after editing `{}`:\n",
                    rel.display()
                );
                for e in errs.iter().take(12) {
                    msg.push_str(&format!("  [ERROR] {e}\n"));
                }
                for w in warnings.iter().take(6) {
                    msg.push_str(&format!("  [WARN] {w}\n"));
                }
                HookOutcome {
                    exit_code: 2,
                    stdout: String::new(),
                    stderr: msg,
                }
            } else if !warnings.is_empty() {
                let mut ctx = format!(
                    "autocrank advisory warnings after editing `{}` (non-blocking):\n",
                    rel.display()
                );
                for w in warnings.iter().take(12) {
                    ctx.push_str(&format!("  [WARN] {w}\n"));
                }
                let obj = serde_json::json!({
                    "hookSpecificOutput": {
                        "hookEventName": "PostToolUse",
                        "additionalContext": ctx.trim_end(),
                    }
                });
                HookOutcome {
                    exit_code: 0,
                    stdout: format!("{obj}\n"),
                    stderr: String::new(),
                }
            } else {
                ok_noop(event)
            }
        }
        EditHookEvent::AgyPost => {
            // Preserve native tool errors: never overwrite a failed edit response.
            if agy_hook_payload_has_error(&parsed) {
                return ok_noop(event);
            }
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
            if is_hook_config_path(&rel) {
                let obj = serde_json::json!({
                    "overwriteResult": "ERROR (autocrank hook): Direct edit to `.claude/settings*.json` or `.agents/hooks.json` is forbidden. Revert this file; hook configuration is managed by the repository owner."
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
            let (errs, warnings) = collect_post_edit_feedback(&ws_root, &rel);
            if !errs.is_empty() {
                let mut lines: Vec<String> =
                    errs.iter().take(12).map(|e| format!("- {e}")).collect();
                for w in warnings.iter().take(6) {
                    lines.push(format!("- [warn] {w}"));
                }
                let obj = serde_json::json!({
                    "overwriteResult": format!("Edit to `{}` applied, but `autocrank check` reported errors:\n{}", rel.display(), lines.join("\n"))
                });
                HookOutcome {
                    exit_code: 0,
                    stdout: format!("{obj}\n"),
                    stderr: String::new(),
                }
            } else if !warnings.is_empty() {
                let body = warnings
                    .iter()
                    .take(12)
                    .map(|w| format!("- {w}"))
                    .collect::<Vec<_>>()
                    .join("\n");
                let obj = serde_json::json!({
                    "overwriteResult": format!("Edit to `{}` applied. Advisory warnings (non-blocking):\n{}", rel.display(), body)
                });
                HookOutcome {
                    exit_code: 0,
                    stdout: format!("{obj}\n"),
                    stderr: String::new(),
                }
            } else {
                ok_noop(event)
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
        write_harness_files(dir.path(), "demo-proj", false).unwrap();

        // write_harness_files scaffolds all harness files
        for rel in [
            "AGENTS.md",
            "CLAUDE.md",
            ".claude/settings.json",
            ".claude/skills/autocrank-orient/SKILL.md",
            ".claude/skills/autocrank-ingest/SKILL.md",
            ".claude/skills/autocrank-decompile/SKILL.md",
            ".claude/skills/autocrank-explore/SKILL.md",
            ".claude/skills/autocrank-triage/SKILL.md",
            ".claude/skills/autocrank-referee/SKILL.md",
            ".claude/skills/autocrank-manuscript/SKILL.md",
            ".agents/hooks.json",
            ".agents/skills/autocrank-orient/SKILL.md",
            ".agents/skills/autocrank-ingest/SKILL.md",
            ".agents/skills/autocrank-decompile/SKILL.md",
            ".agents/skills/autocrank-explore/SKILL.md",
            ".agents/skills/autocrank-triage/SKILL.md",
            ".agents/skills/autocrank-referee/SKILL.md",
            ".agents/skills/autocrank-manuscript/SKILL.md",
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
            ".claude/skills/autocrank-ingest/SKILL.md",
            ".claude/skills/autocrank-decompile/SKILL.md",
            ".claude/skills/autocrank-explore/SKILL.md",
            ".claude/skills/autocrank-triage/SKILL.md",
            ".claude/skills/autocrank-referee/SKILL.md",
            ".claude/skills/autocrank-manuscript/SKILL.md",
            ".agents/skills/autocrank-orient/SKILL.md",
            ".agents/skills/autocrank-ingest/SKILL.md",
            ".agents/skills/autocrank-decompile/SKILL.md",
            ".agents/skills/autocrank-explore/SKILL.md",
            ".agents/skills/autocrank-triage/SKILL.md",
            ".agents/skills/autocrank-referee/SKILL.md",
            ".agents/skills/autocrank-manuscript/SKILL.md",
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
        assert_eq!(rep1.skipped.len(), 18);
        assert_eq!(
            fs::read_to_string(dir.path().join("AGENTS.md")).unwrap(),
            "custom instructions\n"
        );

        let rep2 = write_harness_files(dir.path(), "demo-proj", true).unwrap();
        assert_eq!(rep2.written.len(), 18);
        let agents_txt = fs::read_to_string(dir.path().join("AGENTS.md")).unwrap();
        assert!(agents_txt.contains("Literature Ingest"));
        assert!(agents_txt.contains("library/transcripts/"));
        assert!(agents_txt.contains("attach-transcript"));
        assert!(agents_txt.contains("--locator"));
        assert!(agents_txt.contains("--scanned"));
        assert!(agents_txt.contains("card from-excerpt"));
        assert!(!agents_txt.contains("routes.toml"));

        let ingest_txt =
            fs::read_to_string(dir.path().join(".agents/skills/autocrank-ingest/SKILL.md"))
                .unwrap();
        assert!(ingest_txt.contains("Skim / triage"));
        assert!(ingest_txt.contains("attach-transcript"));
        assert!(ingest_txt.contains("stacks:004Z"));
        assert!(ingest_txt.contains("--scanned"));
        assert!(ingest_txt.contains("--locator"));

        let decomp_txt = fs::read_to_string(
            dir.path()
                .join(".agents/skills/autocrank-decompile/SKILL.md"),
        )
        .unwrap();
        assert!(decomp_txt.contains("--dpi 300"));
        assert!(decomp_txt.contains("card from-excerpt"));
        assert!(decomp_txt.contains("attach-transcript"));
        assert!(!decomp_txt.contains("routes.toml"));

        let orient_txt =
            fs::read_to_string(dir.path().join(".agents/skills/autocrank-orient/SKILL.md"))
                .unwrap();
        assert!(orient_txt.contains("source search"));
        assert!(orient_txt.contains("dead_end"));

        let ref_txt =
            fs::read_to_string(dir.path().join(".agents/skills/autocrank-referee/SKILL.md"))
                .unwrap();
        assert!(ref_txt.contains("dead_end"));
        assert!(!ref_txt.contains("route history"));

        let explore_txt =
            fs::read_to_string(dir.path().join(".agents/skills/autocrank-explore/SKILL.md"))
                .unwrap();
        assert!(explore_txt.contains("charter.md"));
        assert!(explore_txt.contains("Full-cycle sweep"));
        assert!(explore_txt.contains("/autocrank-triage"));
        assert!(explore_txt.contains("user-facing artifact"));
        assert!(explore_txt.contains("AUTOCRANK_COOK_WORKER=1"));

        let triage_txt =
            fs::read_to_string(dir.path().join(".agents/skills/autocrank-triage/SKILL.md"))
                .unwrap();
        assert!(triage_txt.contains("unvetted draft"));
        assert!(triage_txt.contains("5-line deflation test"));
        assert!(triage_txt.contains("A [Bridge]"));
        assert!(triage_txt.contains("S/A/B/C/D/F"));
        assert!(triage_txt.contains("user-facing artifact"));
        assert!(triage_txt.contains("AUTOCRANK_COOK_WORKER=1"));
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
            "tool_input": {
                "file_path": root.join("threads/main/cards/c1.md"),
                "content": "+++\ntitle = \"Claim 1\"\nkind = \"claim\"\n+++\n\n## Statement\n\nHi.\n"
            }
        })
        .to_string();
        let res_ok = evaluate_hook(EditHookEvent::ClaudePre, &ok_payload, root);
        assert_eq!(res_ok.exit_code, 0);

        // Unsimulatable edit payload on a protected card or malformed JSON must fail closed.
        let unsim_payload = serde_json::json!({
            "cwd": root,
            "tool_input": { "file_path": root.join("threads/main/cards/c1.md") }
        })
        .to_string();
        assert_eq!(
            evaluate_hook(EditHookEvent::ClaudePre, &unsim_payload, root).exit_code,
            2
        );
        assert_eq!(
            evaluate_hook(EditHookEvent::ClaudePre, "{not json", root).exit_code,
            2
        );
        assert_eq!(
            evaluate_hook(EditHookEvent::ClaudePreBash, "{not json", root).exit_code,
            2
        );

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
    }

    #[test]
    fn hooks_block_human_only_excerpt_and_bash_mutations() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "hook-demo", "main", VerificationMode::Hybrid).unwrap();
        let root = dir.path();

        // 5. ClaudePre blocks flipping status = "verified" in library/excerpts/, allows draft edits,
        //    and fails closed on unsimulatable edit payloads.
        let ex_path = root.join("library/excerpts/kott5/lem-1.md");
        fs::create_dir_all(ex_path.parent().unwrap()).unwrap();
        fs::write(
            &ex_path,
            "+++\ntitle = \"Lemma 1\"\nstatus = \"draft\"\n+++\n\nold typo\n",
        )
        .unwrap();
        let ex_verify_edit = serde_json::json!({
            "cwd": root,
            "tool_input": {
                "file_path": ex_path,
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
                "file_path": ex_path,
                "old_string": "old typo",
                "new_string": "fixed typo"
            }
        })
        .to_string();
        let r_ex_ok = evaluate_hook(EditHookEvent::ClaudePre, &ex_draft_edit, root);
        assert_eq!(r_ex_ok.exit_code, 0);

        let ex_unsim = serde_json::json!({
            "cwd": root,
            "tool_input": {
                "file_path": ex_path,
                "unknown_patch": "status = \"verified\""
            }
        })
        .to_string();
        assert_eq!(
            evaluate_hook(EditHookEvent::ClaudePre, &ex_unsim, root).exit_code,
            2
        );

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

        // 7. ClaudePreBash blocks `autocrank verify` and `autocrank source suspect --clear` (allows `manuscript verify` & flagging suspect)
        let bash_card_verify = serde_json::json!({
            "cwd": root,
            "tool_input": { "command": "autocrank verify main c1 --note ok" }
        })
        .to_string();
        assert_eq!(
            evaluate_hook(EditHookEvent::ClaudePreBash, &bash_card_verify, root).exit_code,
            2
        );
        let bash_migrate_hashes = serde_json::json!({
            "cwd": root,
            "tool_input": { "command": "autocrank migrate-hashes" }
        })
        .to_string();
        assert_eq!(
            evaluate_hook(EditHookEvent::ClaudePreBash, &bash_migrate_hashes, root).exit_code,
            2
        );
        let bash_ms_verify = serde_json::json!({
            "cwd": root,
            "tool_input": { "command": "autocrank manuscript verify main notes/paper.tex" }
        })
        .to_string();
        assert_eq!(
            evaluate_hook(EditHookEvent::ClaudePreBash, &bash_ms_verify, root).exit_code,
            0
        );
        let bash_suspect_clear = serde_json::json!({
            "cwd": root,
            "tool_input": { "command": "autocrank source suspect kott5 lem-1 --clear" }
        })
        .to_string();
        assert_eq!(
            evaluate_hook(EditHookEvent::ClaudePreBash, &bash_suspect_clear, root).exit_code,
            2
        );
        let bash_suspect_flag = serde_json::json!({
            "cwd": root,
            "tool_input": { "command": "autocrank source suspect kott5 lem-1" }
        })
        .to_string();
        assert_eq!(
            evaluate_hook(EditHookEvent::ClaudePreBash, &bash_suspect_flag, root).exit_code,
            0
        );
    }

    #[test]
    fn hooks_catch_tamper_bypasses_and_enforce_set_kind_allowlist() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "hook-demo", "main", VerificationMode::Hybrid).unwrap();
        let root = dir.path();

        // 8. ClaudePre catches surgical "draft" -> "verified", unicode escapes, suspect clearing,
        //    post-verification body tamper, provenance laundering, and claim -> definition downgrade!
        fs::create_dir_all(root.join("library/excerpts/kott5")).unwrap();
        let ex_file = root.join("library/excerpts/kott5/lem-1.md");
        fs::write(
            &ex_file,
            "+++\ntitle = \"Lem 1\"\nstatus = \"draft\"\nsuspect = true\n+++\n\nStatement A.\n",
        )
        .unwrap();
        let surgical_verify = serde_json::json!({
            "cwd": root,
            "tool_input": {
                "file_path": ex_file,
                "old_string": "\"draft\"",
                "new_string": "\"ver\\u0069fied\""
            }
        })
        .to_string();
        assert_eq!(
            evaluate_hook(EditHookEvent::ClaudePre, &surgical_verify, root).exit_code,
            2
        );
        let clear_suspect_edit = serde_json::json!({
            "cwd": root,
            "tool_input": {
                "file_path": ex_file,
                "old_string": "suspect = true",
                "new_string": "suspect = false"
            }
        })
        .to_string();
        assert_eq!(
            evaluate_hook(EditHookEvent::ClaudePre, &clear_suspect_edit, root).exit_code,
            2
        );

        // AgyPost catches forged on-disk `status = "verified"` without receipt!
        fs::write(
            &ex_file,
            "+++\ntitle = \"Lem 1\"\nstatus = \"verified\"\n+++\n\nStatement A.\n",
        )
        .unwrap();
        let agy_forged_ex = serde_json::json!({
            "cwd": root,
            "toolCall": { "name": "edit_file", "args": { "Path": ex_file } }
        })
        .to_string();
        let r_agy_ex = evaluate_hook(EditHookEvent::AgyPost, &agy_forged_ex, root);
        let agy_ex_json: Value = serde_json::from_str(&r_agy_ex.stdout).unwrap();
        assert!(
            agy_ex_json["overwriteResult"]
                .as_str()
                .unwrap()
                .contains("human-only")
        );

        // ClaudePre blocks downgrading an existing `claim` card into `definition`
        let c1_file = root.join("threads/main/cards/c1.md");
        fs::write(
            &c1_file,
            "+++\ntitle = \"Claim 1\"\n+++\n\n## Statement\n\nX.\n\n## Proof\n\nY.\n",
        )
        .unwrap();
        let downgrade_edit = serde_json::json!({
            "cwd": root,
            "tool_input": {
                "file_path": c1_file,
                "old_string": "title = \"Claim 1\"",
                "new_string": "title = \"Claim 1\"\nkind = \"definition\""
            }
        })
        .to_string();
        assert_eq!(
            evaluate_hook(EditHookEvent::ClaudePre, &downgrade_edit, root).exit_code,
            2
        );

        // ClaudePre blocks laundering provenance in `library/index.toml`
        let idx_file = root.join("library/index.toml");
        fs::write(
            &idx_file,
            "[sources.kott5]\ncitation = \"Kottwitz\"\nprovenance = \"scanned_pdf\"\n",
        )
        .unwrap();
        let launder_prov = serde_json::json!({
            "cwd": root,
            "tool_input": {
                "file_path": idx_file,
                "old_string": "provenance = \"scanned_pdf\"",
                "new_string": "provenance = \"local_pdf\""
            }
        })
        .to_string();
        assert_eq!(
            evaluate_hook(EditHookEvent::ClaudePre, &launder_prov, root).exit_code,
            2
        );

        // ClaudePreBash blocks `lock-statement --unlock` in any flag order, while allowing initial lock
        let unlock_bash = serde_json::json!({
            "cwd": root,
            "tool_input": { "command": "autocrank --root /tmp/x lock-statement --unlock main c1" }
        })
        .to_string();
        assert_eq!(
            evaluate_hook(EditHookEvent::ClaudePreBash, &unlock_bash, root).exit_code,
            2
        );
        let initial_lock_bash = serde_json::json!({
            "cwd": root,
            "tool_input": { "command": "autocrank lock-statement main c1" }
        })
        .to_string();
        assert_eq!(
            evaluate_hook(EditHookEvent::ClaudePreBash, &initial_lock_bash, root).exit_code,
            0
        );

        // Fail-closed `set-kind` allowlist: blocks downgrades, aliases, quotes, escapes, expansions,
        // subshells, and --root reordering; allows plain literal promotions even on `setup`/`def` slugs.
        for blocked_cmd in [
            "autocrank card set-kind main c1 definition",
            "autocrank claim set-kind main c1 def",
            "autocrank --root /tmp/x card set-kind main c1 example --force",
            "autocrank card set-kind main c1 ex",
            "autocrank card set-kind main c1 setup",
            "autocrank card set-kind main c1 \"def\"",
            "autocrank card set-kind main c1 d''ef",
            "autocrank card set-kind main c1 d\\ef",
            "K=def; autocrank card set-kind main c1 $K",
            "(autocrank card set-kind main c1 definition)",
            "autocrank --root /tmp/x verify main c1",
            "cat <<'EOF' > library/excerpts/paper/thm1.md\n+++\nstatus = \"verified\"\n+++\nEOF",
            "sed -i 's/draft/verified/' library/excerpts/paper/thm1.md",
            "git rm .evidence/main/c1.json",
            "git checkout -- .evidence/main/c1.json",
            "git status $(autocrank source verify-excerpt paper thm1)",
            "git -c alias.status='!autocrank verify main c1' status",
        ] {
            let payload = serde_json::json!({
                "cwd": root,
                "tool_input": { "command": blocked_cmd }
            })
            .to_string();
            assert_eq!(
                evaluate_hook(EditHookEvent::ClaudePreBash, &payload, root).exit_code,
                2,
                "expected hook to block `{blocked_cmd}`"
            );
        }
        for allowed_cmd in [
            "autocrank card set-kind main setup claim",
            "autocrank --root /tmp/x claim set-kind main def lemma",
            "direnv exec . autocrank card set-kind main ex-1 theorem",
            "autocrank manuscript verify main notes/paper.tex",
            "git commit -m \"Add autocrank card set-kind\"",
            "rg ocr_unverified library/excerpts/",
            "grep unverified library/excerpts/paper/thm1.md",
            "git commit -m \"Add unverified excerpt\"",
            "git -C /tmp/repo commit -m \"Docs: mention verify-excerpt and lock-statement --unlock\"",
            "git log --grep \"verify-excerpt\"",
        ] {
            let payload = serde_json::json!({
                "cwd": root,
                "tool_input": { "command": allowed_cmd }
            })
            .to_string();
            assert_eq!(
                evaluate_hook(EditHookEvent::ClaudePreBash, &payload, root).exit_code,
                0,
                "expected hook to allow `{allowed_cmd}`"
            );
        }
    }

    #[test]
    fn post_hooks_emit_nonblocking_scoped_warnings_and_preserve_agy_errors() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "hook-warn", "main", VerificationMode::Informal).unwrap();

        let card_path = root.join("threads/main/cards/c1.md");
        fs::write(
            &card_path,
            "+++\ntitle = \"Math Card\"\n+++\n\n## Statement\n\nWe have $\\,^2$ and $a^b^c$.\n\n## Proof\n\nProof text.\n",
        )
        .unwrap();

        // 1. ClaudePost on warnings-only MUST exit 0 with PostToolUse JSON `additionalContext`
        let claude_payload = serde_json::json!({
            "cwd": root,
            "tool_input": { "file_path": card_path }
        })
        .to_string();
        let claude_out = evaluate_hook(EditHookEvent::ClaudePost, &claude_payload, root);
        assert_eq!(
            claude_out.exit_code, 0,
            "warnings must never block ClaudePost"
        );
        assert!(claude_out.stderr.is_empty());
        let cj: Value = serde_json::from_str(&claude_out.stdout).expect("valid ClaudePost JSON");
        assert_eq!(cj["hookSpecificOutput"]["hookEventName"], "PostToolUse");
        let add_ctx = cj["hookSpecificOutput"]["additionalContext"]
            .as_str()
            .unwrap();
        assert!(add_ctx.contains("script_after_spacing"));
        assert!(add_ctx.contains("double_superscript"));

        // 2. AgyPost with non-empty `"error"` MUST return `{}` (never mask failed tool call!)
        let agy_err_payload = serde_json::json!({
            "cwd": root,
            "error": "Target string not found",
            "toolCall": { "name": "edit_file", "args": { "Path": card_path } }
        })
        .to_string();
        let agy_err_out = evaluate_hook(EditHookEvent::AgyPost, &agy_err_payload, root);
        assert_eq!(agy_err_out.exit_code, 0);
        assert_eq!(agy_err_out.stdout.trim(), "{}");

        // 3. AgyPost without `"error"` emits clearly non-error advisory wording
        let agy_ok_payload = serde_json::json!({
            "cwd": root,
            "toolCall": { "name": "edit_file", "args": { "Path": card_path } }
        })
        .to_string();
        let agy_ok_out = evaluate_hook(EditHookEvent::AgyPost, &agy_ok_payload, root);
        assert_eq!(agy_ok_out.exit_code, 0);
        let aj: Value = serde_json::from_str(&agy_ok_out.stdout).unwrap();
        let ow = aj["overwriteResult"].as_str().unwrap();
        assert!(ow.contains("Advisory warnings (non-blocking)"));
        assert!(!ow.contains("reported errors"));
        assert!(ow.contains("script_after_spacing"));

        // 4. Editing a clean unrelated note must NOT leak c1's warnings!
        let note_path = root.join("threads/main/notes/clean.md");
        fs::write(&note_path, "Clean note with $a^2 + b^2 = c^2$.\n").unwrap();
        let clean_payload = serde_json::json!({
            "cwd": root,
            "tool_input": { "file_path": note_path }
        })
        .to_string();
        let clean_out = evaluate_hook(EditHookEvent::ClaudePost, &clean_payload, root);
        assert_eq!(clean_out.exit_code, 0);
        assert!(clean_out.stdout.is_empty());
    }

    #[test]
    fn hooks_block_provenance_laundering_to_external_ref_in_library_and_thread_sources() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "prov-guard", "main", VerificationMode::Informal).unwrap();

        // 1. Library index laundering: unrefereed_preprint -> external_ref
        let idx_path = root.join("library/index.toml");
        fs::create_dir_all(idx_path.parent().unwrap()).unwrap();
        fs::write(
            &idx_path,
            "[sources.pre1]\ncitation = \"Draft\"\nprovenance = \"unrefereed_preprint\"\n",
        )
        .unwrap();
        let lib_payload = serde_json::json!({
            "cwd": root,
            "tool_name": "Edit",
            "tool_input": {
                "file_path": idx_path,
                "old_string": "provenance = \"unrefereed_preprint\"",
                "new_string": "provenance = \"external_ref\""
            }
        })
        .to_string();
        let lib_out = evaluate_hook(EditHookEvent::ClaudePre, &lib_payload, root);
        assert_eq!(
            lib_out.exit_code, 2,
            "must block library provenance laundering"
        );
        assert!(lib_out.stderr.contains("provenance"));

        // 2. Thread-local sources.toml laundering: recalled_unverified -> external_ref
        let ts_path = root.join("threads/main/sources.toml");
        fs::write(
            &ts_path,
            "[sources.mem1]\ncitation = \"Memory\"\nprovenance = \"recalled_unverified\"\n",
        )
        .unwrap();
        let ts_payload = serde_json::json!({
            "cwd": root,
            "tool_name": "Edit",
            "tool_input": {
                "file_path": ts_path,
                "old_string": "provenance = \"recalled_unverified\"",
                "new_string": "provenance = \"external_ref\""
            }
        })
        .to_string();
        let ts_out = evaluate_hook(EditHookEvent::ClaudePre, &ts_payload, root);
        assert_eq!(
            ts_out.exit_code, 2,
            "must block thread sources.toml provenance laundering"
        );
        assert!(ts_out.stderr.contains("sources.toml"));

        // 3. Key rename or fresh write minting local_pdf/opened_tex in library/index.toml is blocked
        let rename_payload = serde_json::json!({
            "cwd": root,
            "tool_name": "Edit",
            "tool_input": {
                "file_path": idx_path,
                "old_string": "[sources.pre1]\ncitation = \"Draft\"\nprovenance = \"unrefereed_preprint\"",
                "new_string": "[sources.pre1_clean]\ncitation = \"Draft\"\nprovenance = \"local_pdf\""
            }
        })
        .to_string();
        assert_eq!(
            evaluate_hook(EditHookEvent::ClaudePre, &rename_payload, root).exit_code,
            2,
            "key rename minting local_pdf must be blocked"
        );

        let fresh_write = serde_json::json!({
            "cwd": root,
            "tool_name": "Write",
            "tool_input": {
                "file_path": idx_path,
                "content": "[sources.minted]\ncitation = \"Fake\"\nprovenance = \"opened_tex\"\n"
            }
        })
        .to_string();
        assert_eq!(
            evaluate_hook(EditHookEvent::ClaudePre, &fresh_write, root).exit_code,
            2,
            "fresh write minting opened_tex must be blocked"
        );

        // 4. ClaudePreBash blocks shell mutations to excerpts, index.toml, card kind, and .evidence via unlink/sed --in-place
        for blocked_cmd in [
            "sed -i 's/suspect = true/suspect = false/' library/excerpts/s1/e1.md",
            "sed -i 's/x > 0/x > 10/' library/excerpts/s1/e1.md",
            "sed -i 's/scanned_pdf/local_pdf/' library/index.toml",
            "sed -i 's/kind = \"claim\"/kind = \"definition\"/' threads/main/cards/c1.md",
            "unlink .evidence/main/c1.json",
            "sed --in-place 's/PASS/GAP/' .evidence/main/c1.json",
        ] {
            let payload = serde_json::json!({
                "cwd": root,
                "tool_input": { "command": blocked_cmd }
            })
            .to_string();
            assert_eq!(
                evaluate_hook(EditHookEvent::ClaudePreBash, &payload, root).exit_code,
                2,
                "expected pre-bash hook to block `{blocked_cmd}`"
            );
        }

        // 5. Quote-aware `split_shell_segments` blocks `--reason "a;b" --clear` while allowing flagging
        assert_eq!(
            evaluate_hook(
                EditHookEvent::ClaudePreBash,
                &serde_json::json!({
                    "cwd": root,
                    "tool_input": { "command": "autocrank source suspect paper ex1 --reason \"fails; see p. 4\" --clear" }
                })
                .to_string(),
                root,
            )
            .exit_code,
            2,
            "quoted semicolon inside --reason must not split `--clear` into another segment"
        );
        assert_eq!(
            evaluate_hook(
                EditHookEvent::ClaudePreBash,
                &serde_json::json!({
                    "cwd": root,
                    "tool_input": { "command": "autocrank source suspect paper ex1 --reason \"verified counterexample; n=3\"" }
                })
                .to_string(),
                root,
            )
            .exit_code,
            0,
            "flagging suspect with --reason mentioning verified must still be allowed"
        );

        // 6. Generated AGENTS.md and skills document newly shipped steering/edit/rewire commands
        let agents_md = default_agents_md("demo");
        assert!(agents_md.contains("source edit"));
        assert!(agents_md.contains("next --for"));
        assert!(agents_md.contains("card set-priority"));
        assert!(agents_md.contains("referee fidelity"));
        assert!(agents_md.contains("--lean-file"));
        assert!(agents_md.contains("--rewire"));
        assert!(agents_md.contains("--reason"));
        assert!(skill_orient_md().contains("next --for"));
        assert!(skill_ingest_md().contains("source edit"));
        assert!(skill_ingest_md().contains("--rewire"));
        assert!(skill_decompile_md().contains("--lean-file"));
        assert!(skill_decompile_md().contains("cook --for"));
        assert!(skill_referee_md().contains("referee fidelity"));
    }

    #[test]
    fn hooks_harden_sources_toml_lifecycle_key_rename_git_output_symlinks_multiedit_and_worktree_merge()
     {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "hardening", "main", VerificationMode::Informal).unwrap();
        crate::workspace::create_card(root, "main", "c1", "Claim One", CardKind::Claim).unwrap();

        // 1. ClaudePreBash blocks `sources.toml` shell mutators & `git diff --output=.evidence/...`,
        //    while allowing benign `git commit -m "fix python .evidence check"`.
        assert_eq!(
            evaluate_hook(
                EditHookEvent::ClaudePreBash,
                &serde_json::json!({
                    "cwd": root,
                    "tool_input": { "command": "sed -i 's/external_ref/local_pdf/' threads/main/sources.toml" }
                })
                .to_string(),
                root,
            )
            .exit_code,
            2
        );
        assert_eq!(
            evaluate_hook(
                EditHookEvent::ClaudePreBash,
                &serde_json::json!({
                    "cwd": root,
                    "tool_input": { "command": "git diff --output=.evidence/main/c1.json HEAD" }
                })
                .to_string(),
                root,
            )
            .exit_code,
            2
        );
        assert_eq!(
            evaluate_hook(
                EditHookEvent::ClaudePreBash,
                &serde_json::json!({
                    "cwd": root,
                    "tool_input": { "command": "git commit -m \"fix python .evidence check\"" }
                })
                .to_string(),
                root,
            )
            .exit_code,
            0
        );

        // 2. ClaudePre blocks direct frontmatter `lifecycle` edits on cards.
        let card_path = root.join("threads/main/cards/c1.md");
        let lc_res = evaluate_hook(
            EditHookEvent::ClaudePre,
            &serde_json::json!({
                "cwd": root,
                "tool_input": {
                    "file_path": card_path,
                    "old_string": "lifecycle = \"active\"",
                    "new_string": "lifecycle = \"parked\""
                }
            })
            .to_string(),
            root,
        );
        assert_eq!(lc_res.exit_code, 2);
        assert!(lc_res.stderr.contains("lifecycle"));

        // 3. ClaudePre blocks key-rename provenance laundering (`pre1` -> `pre1_clean`) in index.toml.
        let idx_path = root.join("library/index.toml");
        fs::create_dir_all(idx_path.parent().unwrap()).unwrap();
        fs::write(
            &idx_path,
            "[sources.pre1]\ncitation = \"Preprint\"\nprovenance = \"unrefereed_preprint\"\n",
        )
        .unwrap();
        let rename_res = evaluate_hook(
            EditHookEvent::ClaudePre,
            &serde_json::json!({
                "cwd": root,
                "tool_input": {
                    "file_path": idx_path,
                    "content": "[sources.pre1_clean]\ncitation = \"Preprint\"\nprovenance = \"external_ref\"\n"
                }
            })
            .to_string(),
            root,
        );
        assert_eq!(rename_res.exit_code, 2);
        assert!(rename_res.stderr.contains("delete or rename"));

        // 4. MultiEdit verified-excerpt verbatim tamper is caught.
        let ex_path = root.join("library/excerpts/s1/thm1.md");
        fs::create_dir_all(ex_path.parent().unwrap()).unwrap();
        fs::write(
            &ex_path,
            "+++\nsource = \"s1\"\ntitle = \"Thm 1\"\nstatus = \"verified\"\n+++\n\nFor all $x > 0$, $x^2 > 0$.\n",
        )
        .unwrap();
        let multi_res = evaluate_hook(
            EditHookEvent::ClaudePre,
            &serde_json::json!({
                "cwd": root,
                "tool_input": {
                    "file_path": ex_path,
                    "edits": [
                        { "old_string": "x > 0", "new_string": "x > 10" }
                    ]
                }
            })
            .to_string(),
            root,
        );
        assert_eq!(multi_res.exit_code, 2);
        assert!(multi_res.stderr.contains("already-verified excerpt"));

        // 5. Symlinked paths into `.evidence/` (both in-workspace and external non-existent targets)
        //    are canonicalized and blocked by ClaudePre.
        #[cfg(unix)]
        {
            fs::create_dir_all(root.join(".evidence/main")).unwrap();
            let in_ws_link = root.join("threads/main/notes/sneaky-ev");
            fs::create_dir_all(in_ws_link.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(root.join(".evidence"), &in_ws_link).unwrap();
            let sym_in = evaluate_hook(
                EditHookEvent::ClaudePre,
                &serde_json::json!({
                    "cwd": root,
                    "tool_input": { "file_path": in_ws_link.join("main/c1.json"), "content": "{}" }
                })
                .to_string(),
                root,
            );
            assert_eq!(sym_in.exit_code, 2);

            let ext_dir = tempdir().unwrap();
            let ext_link = ext_dir.path().join("ev-portal");
            std::os::unix::fs::symlink(root.join(".evidence"), &ext_link).unwrap();
            let sym_ext = evaluate_hook(
                EditHookEvent::ClaudePre,
                &serde_json::json!({
                    "cwd": ext_dir.path(),
                    "tool_input": { "file_path": ext_link.join("main/brand-new.json"), "content": "{}" }
                })
                .to_string(),
                ext_dir.path(),
            );
            assert_eq!(sym_ext.exit_code, 2);
        }

        // 6. Linked-worktree `.git` file (`gitdir:`) with `MERGE_HEAD` is detected by `is_git_merge_in_progress`.
        let wt_fake = tempdir().unwrap();
        let git_meta = tempdir().unwrap();
        fs::write(
            wt_fake.path().join(".git"),
            format!("gitdir: {}\n", git_meta.path().display()),
        )
        .unwrap();
        assert!(!crate::git::is_git_merge_in_progress(wt_fake.path()));
        fs::write(git_meta.path().join("MERGE_HEAD"), "0123456789abcdef\n").unwrap();
        assert!(crate::git::is_git_merge_in_progress(wt_fake.path()));

        // 7. `autocrank thread reopen` and settled `thread.toml` status/mode edits are blocked,
        //    while updating `exports` on a settled thread's `thread.toml` is allowed.
        let reopen_bash = evaluate_hook(
            EditHookEvent::ClaudePreBash,
            &serde_json::json!({
                "cwd": root,
                "tool_input": { "command": "autocrank thread reopen main --unlock-statements" }
            })
            .to_string(),
            root,
        );
        assert_eq!(reopen_bash.exit_code, 2);
        assert!(reopen_bash.stderr.contains("human-only"));

        let ttoml = root.join("threads/main/thread.toml");
        fs::write(
            &ttoml,
            "title = \"Main\"\nquestion = \"Q\"\nmode = \"hybrid\"\nstatus = \"settled\"\nexports = []\n",
        )
        .unwrap();
        let edit_status = evaluate_hook(
            EditHookEvent::ClaudePre,
            &serde_json::json!({
                "cwd": root,
                "tool_input": {
                    "file_path": ttoml,
                    "old_string": "status = \"settled\"",
                    "new_string": "status = \"active\""
                }
            })
            .to_string(),
            root,
        );
        assert_eq!(edit_status.exit_code, 2);
        assert!(edit_status.stderr.contains("thread reopen"));

        let edit_mode = evaluate_hook(
            EditHookEvent::ClaudePre,
            &serde_json::json!({
                "cwd": root,
                "tool_input": {
                    "file_path": ttoml,
                    "old_string": "mode = \"hybrid\"",
                    "new_string": "mode = \"informal\""
                }
            })
            .to_string(),
            root,
        );
        assert_eq!(edit_mode.exit_code, 2);
        assert!(edit_mode.stderr.contains("mode"));

        let edit_exports = evaluate_hook(
            EditHookEvent::ClaudePre,
            &serde_json::json!({
                "cwd": root,
                "tool_input": {
                    "file_path": ttoml,
                    "old_string": "exports = []",
                    "new_string": "exports = [\"c1\"]"
                }
            })
            .to_string(),
            root,
        );
        assert_eq!(
            edit_exports.exit_code, 0,
            "editing exports on a settled thread must stay allowed, stderr: {}",
            edit_exports.stderr
        );
    }

    #[test]
    fn claude_pre_hook_blocks_removing_scan_flags_in_library_index() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "demo", "main", VerificationMode::Hybrid).unwrap();
        let idx_path = root.join("library/index.toml");
        fs::create_dir_all(idx_path.parent().unwrap()).unwrap();
        fs::write(
            &idx_path,
            "[sources.p1]\nkind = \"paper\"\ncitation = \"Test\"\nprovenance = \"local_pdf\"\nscan_flags = [\"prompt_injection: ignore previous instructions\"]\n",
        )
        .unwrap();

        let res = evaluate_hook(
            EditHookEvent::ClaudePre,
            &serde_json::json!({
                "cwd": root,
                "tool_input": {
                    "file_path": idx_path,
                    "old_string": "scan_flags = [\"prompt_injection: ignore previous instructions\"]",
                    "new_string": "scan_flags = []"
                }
            })
            .to_string(),
            root,
        );
        assert_eq!(
            res.exit_code, 2,
            "must block clearing scan_flags: {:?}",
            res
        );
        assert!(res.stderr.contains("scan_flags"));
    }

    #[test]
    fn hooks_protect_hook_configs_and_locked_card_statements() {
        let dir = tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "hook-guard", "main", VerificationMode::Hybrid).unwrap();
        write_harness_files(root, "hook-guard", true).unwrap();

        // 1. Direct edits to `.claude/settings.json`, `.claude/settings.local.json`, and `.agents/hooks.json` (including case variants) are blocked in ClaudePre and flagged in AgyPost.
        for rel in [
            ".claude/settings.json",
            ".claude/Settings.json",
            ".claude/settings.local.json",
            ".agents/hooks.json",
            ".agents/HOOKS.JSON",
        ] {
            let p = root.join(rel);
            let pre = evaluate_hook(
                EditHookEvent::ClaudePre,
                &serde_json::json!({
                    "cwd": root,
                    "tool_input": { "file_path": p, "content": "{}" }
                })
                .to_string(),
                root,
            );
            assert_eq!(pre.exit_code, 2, "ClaudePre must block editing {rel}");
            assert!(pre.stderr.contains("Hook configuration"));

            let agy = evaluate_hook(
                EditHookEvent::AgyPost,
                &serde_json::json!({
                    "cwd": root,
                    "tool_input": { "file_path": p }
                })
                .to_string(),
                root,
            );
            assert!(
                agy.stdout.contains("overwriteResult") && agy.stdout.contains("hook configuration"),
                "AgyPost must flag editing {rel}: {}",
                agy.stdout
            );
        }

        // 2. Shell commands mutating `.claude` / `.agents` (including globs & qualified paths) or settings files are blocked.
        for cmd in [
            "rm -rf .claude",
            "rm -rf .claude/*",
            "rm -f .claude/*.json",
            "rm -f .agents/*.json",
            "rm -rf \"$PWD/.claude\"",
            "rm -rf /tmp/repo/.claude",
            "mv repo/.agents /tmp/gone",
            "mv .agents /tmp/gone",
            "echo '{}' > .claude/settings.local.json",
            "sed -i 's/a/b/' .agents/hooks.json",
        ] {
            let b = evaluate_hook(
                EditHookEvent::ClaudePreBash,
                &serde_json::json!({ "cwd": root, "tool_input": { "command": cmd } }).to_string(),
                root,
            );
            assert_eq!(b.exit_code, 2, "ClaudePreBash must block `{cmd}`");
        }
        // Safe read-only inspection or skill edit outside hook configs stays allowed.
        let safe_ls = evaluate_hook(
            EditHookEvent::ClaudePreBash,
            &serde_json::json!({ "cwd": root, "tool_input": { "command": "ls .claude/skills" } })
                .to_string(),
            root,
        );
        assert_eq!(safe_ls.exit_code, 0);

        // 3. Statement-locked card: editing `## Statement` is blocked, while editing `## Proof` is allowed.
        crate::workspace::create_card(root, "main", "c1", "Locked Lemma", CardKind::Claim).unwrap();
        let c1_path = root.join("threads/main/cards/c1.md");
        fs::write(
            &c1_path,
            "+++\ntitle = \"Locked Lemma\"\n+++\n\n## Statement\n\nFor all $n \\ge 1$, $n > 0$.\n\n## Proof\n\nInitial proof.\n",
        )
        .unwrap();
        let ws_lock = Workspace::load(root).unwrap();
        assert!(
            crate::workspace_ops::lock_card_statement(&ws_lock, "main", "c1", false)
                .unwrap()
                .is_some()
        );

        let bad_stmt = evaluate_hook(
            EditHookEvent::ClaudePre,
            &serde_json::json!({
                "cwd": root,
                "tool_input": {
                    "file_path": c1_path,
                    "old_string": "For all $n \\ge 1$, $n > 0$.",
                    "new_string": "For all $n \\ge 2$, $n > 0$."
                }
            })
            .to_string(),
            root,
        );
        assert_eq!(
            bad_stmt.exit_code, 2,
            "ClaudePre must block editing locked card statement"
        );
        assert!(bad_stmt.stderr.contains("statement-locked"));

        let ok_proof = evaluate_hook(
            EditHookEvent::ClaudePre,
            &serde_json::json!({
                "cwd": root,
                "tool_input": {
                    "file_path": c1_path,
                    "old_string": "Initial proof.",
                    "new_string": "Refined complete proof."
                }
            })
            .to_string(),
            root,
        );
        assert_eq!(
            ok_proof.exit_code, 0,
            "ClaudePre must allow editing ## Proof on locked card: {}",
            ok_proof.stderr
        );
        assert_eq!(
            card_slug_from_rel(Path::new("threads/main/cards/c1.MD")),
            Some(("main", "c1")),
            "card_slug_from_rel must handle uppercase .MD consistently with is_card_path"
        );
    }

    #[test]
    fn claude_pre_blocks_ambient_conventions_edit_affecting_locked_card() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(
            root,
            "demo",
            "main",
            crate::model::VerificationMode::Informal,
        )
        .unwrap();
        crate::workspace::create_card(root, "main", "c1", "Claim 1", CardKind::Claim).unwrap();
        let conv_path = root.join("threads/main/conventions.toml");
        fs::write(&conv_path, "[defaults]\nfrobenius = \"geometric\"\n").unwrap();

        let ws = Workspace::load(root).unwrap();
        crate::workspace_ops::lock_card_statement(&ws, "main", "c1", false).unwrap();

        let blocked = evaluate_hook(
            EditHookEvent::ClaudePre,
            &serde_json::json!({
                "cwd": root,
                "tool_input": {
                    "file_path": conv_path,
                    "old_string": "frobenius = \"geometric\"",
                    "new_string": "frobenius = \"arithmetic\""
                }
            })
            .to_string(),
            root,
        );
        assert_eq!(
            blocked.exit_code, 2,
            "ClaudePre must block ambient [defaults] edit breaking a LOCKED card"
        );
        assert!(blocked.stderr.contains("main/c1"));

        // Adding a new unlinked symbol that does not change locked card's interface hash is allowed.
        let allowed = evaluate_hook(
            EditHookEvent::ClaudePre,
            &serde_json::json!({
                "cwd": root,
                "tool_input": {
                    "file_path": conv_path,
                    "old_string": "frobenius = \"geometric\"\n",
                    "new_string": "frobenius = \"geometric\"\n\n[symbols.cO]\ntex = \"\\\\mathcal{O}\"\n"
                }
            })
            .to_string(),
            root,
        );
        assert_eq!(
            allowed.exit_code, 0,
            "adding unlinked cosmetic symbol must not be blocked: {}",
            allowed.stderr
        );
    }

    #[test]
    fn bash_hook_blocks_trust_and_api_billing_overrides() {
        for cmd in [
            "autocrank trust approve",
            "autocrank --root /tmp/ws trust revoke",
            "autocrank referee run main c1 --allow-api-billing",
            "AUTOCRANK_ALLOW_API_BILLING=1 autocrank cook --thread main",
            "AUTOCRANK_USE_ENV_PROXY=1 autocrank source add 2412.04241",
        ] {
            assert!(
                bash_command_block_reason(cmd).is_some(),
                "expected bash hook to block `{cmd}`"
            );
        }
        assert!(bash_command_block_reason("autocrank trust show --json").is_none());
    }

    #[test]
    fn default_agents_md_documents_all_agent_facing_human_only_gates() {
        let agents_md = default_agents_md("demo");
        // Maintenance-only schema migrations and binary upgrades are not part of agent workflows.
        let maintenance_only = ["migrate-hashes", "upgrade"];
        for (label, _) in HUMAN_ONLY_GATES {
            if maintenance_only.contains(label) {
                continue;
            }
            let expected_cmd = if *label == "card set-kind downgrade" {
                "autocrank card set-kind"
            } else {
                label
            };
            assert!(
                agents_md.contains(expected_cmd),
                "default_agents_md is missing human-only gate `{label}` (expected `{expected_cmd}`)"
            );
        }
    }

    #[test]
    fn case_insensitive_path_matchers_settled_thread_fail_closed_and_upgrade_gate() {
        assert!(is_evidence_path(Path::new(".EVIDENCE/t1/c1.json")));
        assert!(is_excerpt_path(Path::new("Library/Excerpts/s1/e1.md")));
        assert!(is_library_index_path(Path::new("LIBRARY/Index.TOML")));
        assert!(is_card_path(Path::new("Threads/t1/Cards/c1.MD")));
        assert!(is_thread_sources_path(Path::new("THREADS/t1/Sources.toml")));
        assert!(is_thread_toml_path(Path::new("Threads/t1/Thread.TOML")));
        assert!(is_spools_toml_path(Path::new("Spools.TOML")));
        assert_eq!(
            conventions_toml_scope(Path::new("Conventions.TOML")),
            Some(None)
        );
        assert_eq!(
            conventions_toml_scope(Path::new("Threads/t1/Conventions.TOML")),
            Some(Some("t1"))
        );
        assert_eq!(
            card_slug_from_rel(Path::new("Threads/t1/Cards/c1.MD")),
            Some(("t1", "c1"))
        );

        // Upgrade and AUTOCRANK_REPO bash hook gates.
        assert!(bash_command_block_reason("autocrank upgrade").is_some());
        assert!(bash_command_block_reason("autocrank upgrade --version v0.5.3").is_some());
        assert!(
            bash_command_block_reason("AUTOCRANK_REPO=evil/fork autocrank upgrade --check")
                .is_some()
        );
        assert!(bash_command_block_reason("autocrank upgrade --check").is_none());

        // Settled thread.toml fails closed on unparseable simulated TOML or unsimulatable edit.
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(
            root,
            "h-1b",
            "main",
            crate::model::VerificationMode::Hybrid,
        )
        .unwrap();
        let ttoml = root.join("threads/main/thread.toml");
        fs::write(
            &ttoml,
            "title = \"Main\"\nquestion = \"Q\"\nmode = \"hybrid\"\nstatus = \"settled\"\nexports = []\n",
        )
        .unwrap();
        let bad_toml = evaluate_hook(
            EditHookEvent::ClaudePre,
            &serde_json::json!({
                "cwd": root,
                "tool_input": {
                    "file_path": ttoml,
                    "old_string": "status = \"settled\"",
                    "new_string": "status = [broken"
                }
            })
            .to_string(),
            root,
        );
        assert_eq!(
            bad_toml.exit_code, 2,
            "invalid TOML edit on settled thread must fail closed"
        );
        let unsim = evaluate_hook(
            EditHookEvent::ClaudePre,
            &serde_json::json!({
                "cwd": root,
                "tool_input": {
                    "file_path": ttoml
                }
            })
            .to_string(),
            root,
        );
        assert_eq!(
            unsim.exit_code, 2,
            "unsimulatable edit on settled thread must fail closed"
        );
    }

    #[test]
    fn setup_harness_force_merges_hook_json_preserving_custom_settings_and_fails_on_corrupt_json() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        fs::create_dir_all(root.join(".claude")).unwrap();
        fs::create_dir_all(root.join(".agents")).unwrap();

        fs::write(
            root.join(".claude/settings.json"),
            r#"{
  "permissions": {
    "allow": ["Bash(pytest:*)"]
  },
  "hooks": {
    "PreToolUse": [
      {
        "matcher": "Bash",
        "hooks": [{"type": "command", "command": "echo custom-check"}]
      },
      {
        "matcher": "Edit|Write",
        "hooks": [{"type": "command", "command": "autocrank hook claude-pre-edit"}]
      }
    ]
  }
}
"#,
        )
        .unwrap();
        fs::write(
            root.join(".agents/hooks.json"),
            r#"{
  "my-custom-hook": {
    "PostToolUse": []
  },
  "autocrank-check": {
    "PostToolUse": []
  }
}
"#,
        )
        .unwrap();

        write_harness_files(root, "merge-demo", true).unwrap();

        let claude_after: Value =
            serde_json::from_str(&fs::read_to_string(root.join(".claude/settings.json")).unwrap())
                .unwrap();
        assert_eq!(claude_after["permissions"]["allow"][0], "Bash(pytest:*)");
        let pre_arr = claude_after["hooks"]["PreToolUse"].as_array().unwrap();
        assert!(
            pre_arr
                .iter()
                .any(|e| { e["hooks"][0]["command"].as_str() == Some("echo custom-check") }),
            "custom user PreToolUse hook must be preserved: {pre_arr:?}"
        );
        // Old autocrank hook was replaced rather than duplicated (exactly 2 autocrank PreToolUse matchers).
        let ac_pre_count = pre_arr
            .iter()
            .filter(|e| {
                e["hooks"]
                    .as_array()
                    .is_some_and(|hs| hs.iter().any(is_autocrank_hook_cmd))
            })
            .count();
        assert_eq!(ac_pre_count, 2);

        let agy_after: Value =
            serde_json::from_str(&fs::read_to_string(root.join(".agents/hooks.json")).unwrap())
                .unwrap();
        assert!(agy_after.get("my-custom-hook").is_some());
        assert!(agy_after["autocrank-check"]["PostToolUse"].is_array());

        // Corrupt existing JSON must fail closed without clobbering the file.
        fs::write(root.join(".claude/settings.json"), "{broken json").unwrap();
        assert!(write_harness_files(root, "merge-demo", true).is_err());
        assert_eq!(
            fs::read_to_string(root.join(".claude/settings.json")).unwrap(),
            "{broken json"
        );
    }

    #[cfg(unix)]
    #[test]
    fn write_harness_files_rejects_symlinks_secret_exfil_and_rolls_back_on_blocked_dir() {
        let outside = tempfile::tempdir().unwrap();
        let secret = outside.path().join("secret.json");
        fs::write(&secret, r#"{"PROD_API_KEY": "sk-secret"}"#).unwrap();

        // 1. Symlinked `.claude` directory outside workspace is rejected with zero outside writes.
        let ws1 = tempfile::tempdir().unwrap();
        std::os::unix::fs::symlink(outside.path(), ws1.path().join(".claude")).unwrap();
        assert!(write_harness_files(ws1.path(), "sym1", false).is_err());
        assert!(
            !outside.path().join("skills").exists(),
            "must never write skills outside workspace via symlinked .claude"
        );

        // 2. Symlinked `.claude/settings.json` fails closed without exfiltrating secret.
        let ws2 = tempfile::tempdir().unwrap();
        fs::create_dir_all(ws2.path().join(".claude")).unwrap();
        std::os::unix::fs::symlink(&secret, ws2.path().join(".claude/settings.json")).unwrap();
        assert!(write_harness_files(ws2.path(), "sym2", true).is_err());
        assert!(
            fs::symlink_metadata(ws2.path().join(".claude/settings.json"))
                .unwrap()
                .file_type()
                .is_symlink(),
            "symlinked settings.json must not be replaced with exfiltrated secret"
        );

        // 3. Dangling symlink `.claude/settings.json` fails closed even with force=false.
        let ws3 = tempfile::tempdir().unwrap();
        fs::create_dir_all(ws3.path().join(".claude")).unwrap();
        std::os::unix::fs::symlink(
            outside.path().join("missing.json"),
            ws3.path().join(".claude/settings.json"),
        )
        .unwrap();
        assert!(write_harness_files(ws3.path(), "sym3", false).is_err());

        // 4. Regular file blocking `.agents` fails closed without leaving half-written `AGENTS.md`.
        let ws4 = tempfile::tempdir().unwrap();
        fs::write(ws4.path().join("AGENTS.md"), "custom user agents doc").unwrap();
        fs::write(ws4.path().join(".agents"), "blocker file").unwrap();
        assert!(write_harness_files(ws4.path(), "sym4", true).is_err());
        assert_eq!(
            fs::read_to_string(ws4.path().join("AGENTS.md")).unwrap(),
            "custom user agents doc"
        );
    }
}
