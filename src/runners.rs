use crate::merkle::{compute_card_statement_hash, evaluate_workspace, sha256_file};
use crate::model::*;
use crate::workspace::{Workspace, git_head_if_card_cone_clean, safe_join};
use anyhow::{Context, Result, anyhow, bail};
use chrono::Utc;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Instant;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

const ALLOWED_LEAN_AXIOMS: &[&str] = &["propext", "Classical.choice", "Quot.sound"];

/// Validate that a Lean identifier (`target` or `module`) is a non-empty dot-separated path of
/// ordinary identifier segments with zero whitespace, newlines, quotes, or comment delimiters.
pub fn validate_lean_ident(raw: &str, field: &str) -> Result<()> {
    if raw.is_empty() {
        bail!("invalid Lean {field} ``: must not be empty");
    }
    for seg in raw.split('.') {
        if seg.is_empty() {
            bail!("invalid Lean {field} `{raw}`: empty identifier segment");
        }
        let mut chars = seg.chars();
        let first = chars.next().unwrap();
        if !(first.is_ascii_alphabetic() || first == '_') {
            bail!("invalid Lean {field} `{raw}`: segment `{seg}` must start with a letter or `_`");
        }
        if !chars.all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '\'') {
            bail!("invalid Lean {field} `{raw}`: segment `{seg}` contains disallowed characters");
        }
    }
    Ok(())
}

fn is_lake_binary(bin: &str) -> bool {
    Path::new(bin)
        .file_name()
        .and_then(OsStr::to_str)
        .is_some_and(|n| n == "lake" || n == "lake.exe")
}

/// Verify that a Lake `module` name (e.g. `Kott5.Lemma8`) matches the tail path of `check_path`
/// (e.g. `.../Kott5/Lemma8.lean`) so a card cannot bind `path = "formal/Clean.lean"` while checking
/// an unrelated `module = "Evil"`.
fn module_matches_check_path(module: &str, check_path: &Path) -> bool {
    let mod_segs: Vec<&str> = module.split('.').collect();
    if mod_segs.is_empty() {
        return false;
    }
    let path_comps: Vec<String> = check_path
        .components()
        .filter_map(|c| match c {
            std::path::Component::Normal(s) => Some(s.to_string_lossy().to_string()),
            _ => None,
        })
        .collect();
    if path_comps.len() < mod_segs.len() {
        return false;
    }
    let tail = &path_comps[path_comps.len() - mod_segs.len()..];
    for (i, seg) in mod_segs.iter().enumerate() {
        if i + 1 == mod_segs.len() {
            if tail[i] != format!("{seg}.lean") {
                return false;
            }
        } else if tail[i] != *seg {
            return false;
        }
    }
    true
}

/// Strip Lean `-- ...` line comments and nested `/- ... -/` block comments (preserving string
/// literals) so explanatory comments mentioning `skipKernelTC` do not trigger false positives.
fn strip_lean_comments(src: &str) -> String {
    let bytes = src.as_bytes();
    let mut out = String::with_capacity(src.len());
    let mut i = 0usize;
    let mut block_depth = 0usize;
    let mut in_str = false;
    while i < bytes.len() {
        if block_depth > 0 {
            if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'-' {
                block_depth += 1;
                i += 2;
            } else if i + 1 < bytes.len() && bytes[i] == b'-' && bytes[i + 1] == b'/' {
                block_depth -= 1;
                i += 2;
                out.push(' ');
            } else {
                if bytes[i] == b'\n' {
                    out.push('\n');
                }
                i += 1;
            }
            continue;
        }
        if in_str {
            if bytes[i] == b'\\' && i + 1 < bytes.len() {
                out.push(bytes[i] as char);
                out.push(bytes[i + 1] as char);
                i += 2;
                continue;
            }
            if bytes[i] == b'"' {
                in_str = false;
            }
            let ch = src[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        if bytes[i] == b'"' {
            in_str = true;
            out.push('"');
            i += 1;
            continue;
        }
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'-' {
            block_depth = 1;
            i += 2;
            continue;
        }
        if i + 1 < bytes.len() && bytes[i] == b'-' && bytes[i + 1] == b'-' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        let ch = src[i..].chars().next().unwrap();
        out.push(ch);
        i += ch.len_utf8();
    }
    out
}

fn strip_toml_comments(src: &str) -> String {
    let mut out = String::with_capacity(src.len());
    for line in src.lines() {
        let mut in_single = false;
        let mut in_double = false;
        let mut escaped = false;
        let mut cut = line.len();
        for (idx, ch) in line.char_indices() {
            if in_double {
                if escaped {
                    escaped = false;
                } else if ch == '\\' {
                    escaped = true;
                } else if ch == '"' {
                    in_double = false;
                }
            } else if in_single {
                if ch == '\'' {
                    in_single = false;
                }
            } else if ch == '"' {
                in_double = true;
            } else if ch == '\'' {
                in_single = true;
            } else if ch == '#' {
                cut = idx;
                break;
            }
        }
        out.push_str(&line[..cut]);
        out.push('\n');
    }
    out
}

fn check_lean_text_for_bypass(
    label: &str,
    cleaned: &str,
    enforce_kernel_tc: bool,
) -> Option<String> {
    if enforce_kernel_tc {
        if cleaned.contains("skipKernelTC") {
            return Some(format!(
                "`{label}` contains forbidden `skipKernelTC` option (enable `fresh_checker = true` via `leanchecker --fresh` or remove `skipKernelTC`)"
            ));
        }
        if cleaned.contains("addDeclWithoutChecking") {
            return Some(format!(
                "`{label}` contains forbidden `addDeclWithoutChecking` call"
            ));
        }
    }
    // Always guard against syntax/macro/elab hijacking of `#print axioms` or `#check`
    // (even `leanchecker --fresh` replays `.olean` terms without auditing user `#print` macros).
    let has_syntax_hijack = (cleaned.contains("\"#print\"")
        || cleaned.contains("\"#check\"")
        || cleaned.contains("print axioms"))
        && (cleaned.contains("macro") || cleaned.contains("elab") || cleaned.contains("syntax"));
    if has_syntax_hijack {
        return Some(format!(
            "`{label}` defines a `macro`/`elab`/`syntax` referencing `#print`/`#check` (disallowed on verified targets)"
        ));
    }
    None
}

fn collect_local_lean_files(dir: &Path, out: &mut Vec<PathBuf>, max_files: usize) {
    if out.len() >= max_files {
        return;
    }
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    let mut entries: Vec<PathBuf> = rd.flatten().map(|e| e.path()).collect();
    entries.sort();
    for p in entries {
        if out.len() >= max_files {
            break;
        }
        let name = p.file_name().and_then(OsStr::to_str).unwrap_or("");
        if p.is_dir() {
            if matches!(
                name,
                ".lake" | ".git" | "target" | "build" | ".autocrank-worktrees" | ".direnv"
            ) {
                continue;
            }
            collect_local_lean_files(&p, out, max_files);
        } else if p.extension().and_then(OsStr::to_str) == Some("lean") {
            out.push(p);
        }
    }
}

fn scan_lean_sources_for_bypass(
    check_path: &Path,
    workdir: &Path,
    fresh_checker: bool,
    is_module_mode: bool,
) -> Option<String> {
    let enforce_kernel_tc = !fresh_checker;
    let mut files_to_scan: Vec<PathBuf> = vec![check_path.to_path_buf()];
    let has_lakefile =
        workdir.join("lakefile.toml").is_file() || workdir.join("lakefile.lean").is_file();
    if is_module_mode || has_lakefile {
        collect_local_lean_files(workdir, &mut files_to_scan, 512);
    }
    files_to_scan.sort();
    files_to_scan.dedup();
    for p in &files_to_scan {
        if let Ok(raw) = std::fs::read_to_string(p) {
            let cleaned = strip_lean_comments(&raw);
            let lbl = p
                .strip_prefix(workdir)
                .unwrap_or(p)
                .to_string_lossy()
                .to_string();
            if let Some(reason) = check_lean_text_for_bypass(&lbl, &cleaned, enforce_kernel_tc) {
                return Some(reason);
            }
        }
    }
    if enforce_kernel_tc {
        let lf_toml = workdir.join("lakefile.toml");
        if lf_toml.is_file()
            && let Ok(raw) = std::fs::read_to_string(&lf_toml)
        {
            let cleaned = strip_toml_comments(&raw);
            if cleaned.contains("skipKernelTC") {
                return Some("`lakefile.toml` enables forbidden `skipKernelTC` Lean option".into());
            }
        }
        let lf_lean = workdir.join("lakefile.lean");
        if lf_lean.is_file()
            && let Ok(raw) = std::fs::read_to_string(&lf_lean)
        {
            let cleaned = strip_lean_comments(&raw);
            if cleaned.contains("skipKernelTC") {
                return Some("`lakefile.lean` enables forbidden `skipKernelTC` Lean option".into());
            }
        }
    }
    None
}

fn generate_lean_nonce() -> String {
    let mut bytes = [0u8; 16];
    if getrandom::fill(&mut bytes).is_ok() {
        hex::encode(bytes)
    } else {
        format!(
            "{:x}{:x}",
            Utc::now().timestamp_nanos_opt().unwrap_or(0),
            std::process::id()
        )
    }
}

fn strip_lean_sentinels(stdout: &str, sig_sentinel: &str, ax_sentinel: &str) -> String {
    stdout
        .lines()
        .filter(|l| {
            let t = l.trim();
            t != sig_sentinel && t != ax_sentinel
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Slice stdout strictly between `sig_sentinel` and `ax_sentinel` (for `#check`), and strictly
/// after `ax_sentinel` (for `#print axioms`), so user `#eval IO.println` calls earlier in the
/// `.lean` file cannot forge either signature or axiom lines.
fn slice_lean_sentinel_regions<'a>(
    stdout: &'a str,
    sig_sentinel: &str,
    ax_sentinel: &str,
) -> Result<(String, String)> {
    let lines: Vec<&'a str> = stdout.lines().collect();
    let sig_idx = lines
        .iter()
        .position(|l| l.trim() == sig_sentinel)
        .ok_or_else(|| {
            anyhow!(
                "Lean stdout missing signature verification sentinel (incomplete elaboration or stdout tampering)"
            )
        })?;
    let ax_rel = lines[sig_idx + 1..]
        .iter()
        .position(|l| l.trim() == ax_sentinel)
        .ok_or_else(|| {
            anyhow!(
                "Lean stdout missing axiom verification sentinel (incomplete elaboration or stdout tampering)"
            )
        })?;
    let ax_idx = sig_idx + 1 + ax_rel;
    let sig_region = lines[sig_idx + 1..ax_idx].join("\n");
    let ax_region = lines[ax_idx + 1..].join("\n");
    Ok((sig_region, ax_region))
}

/// Parse Lean 4 `#print axioms <Target>` output for the specific `target` declaration
/// and verify every axiom is standard. Scans from the bottom and requires the line to start with
/// `'<target>'` so earlier output or forged substrings cannot shadow a `sorryAx` on `target`.
pub fn parse_and_validate_lean_axioms(stdout: &str, target: &str) -> Result<(Vec<String>, bool)> {
    let quoted_target = format!("'{target}'");
    for line in stdout.lines().rev() {
        let trimmed = line.trim();
        let Some(after_target) = trimmed.strip_prefix(&quoted_target) else {
            continue;
        };
        let rest_trimmed = after_target.trim();
        if rest_trimmed == "does not depend on any axioms" {
            return Ok((vec![], true));
        }
        if let Some(rest) = rest_trimmed.strip_prefix("depends on axioms:") {
            let inner = rest.trim().trim_start_matches('[').trim_end_matches(']');
            let axioms: Vec<String> = inner
                .split(',')
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .collect();
            let valid = axioms
                .iter()
                .all(|a| ALLOWED_LEAN_AXIOMS.contains(&a.as_str()));
            return Ok((axioms, valid));
        }
    }
    Err(anyhow!(
        "could not find `#print axioms` output for `{target}` in Lean stdout"
    ))
}

/// Extract `#check @<Target>` signature line from Lean output.
pub fn parse_lean_signature(stdout: &str, target: &str) -> Option<String> {
    let mut collecting = false;
    let mut buf = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if (trimmed.starts_with(&format!("@{target}")) || trimmed.starts_with(target))
            && !trimmed.contains("depends on axioms")
            && !trimmed.contains("does not depend")
        {
            collecting = true;
            buf.push(trimmed.to_string());
            continue;
        }
        if collecting {
            if trimmed.contains("depends on axioms")
                || trimmed.contains("does not depend")
                || trimmed.is_empty()
            {
                break;
            }
            buf.push(trimmed.to_string());
        }
    }
    if buf.is_empty() {
        None
    } else {
        Some(buf.join(" "))
    }
}

fn tail_string(s: &str, max_chars: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= max_chars {
        s.to_string()
    } else {
        chars[chars.len() - max_chars..].iter().collect()
    }
}

/// Execute a single bound check for `<thread>/<claim>` without writing `.evidence/`.
/// Used by `run_bound_check` (which persists the receipt) and by automated `cook`/`swarm`
/// workers running `autocrank run-check` in dry-run mode (`AUTOCRANK_COOK_WORKER=1`).
pub async fn execute_bound_check(
    ws: &Workspace,
    thread_slug: &str,
    claim_id: &str,
    check_id: &str,
) -> Result<CheckReceipt> {
    let thread = ws
        .threads
        .get(thread_slug)
        .ok_or_else(|| anyhow!("unknown thread `{thread_slug}`"))?;
    let claim = thread
        .claims
        .get(claim_id)
        .ok_or_else(|| anyhow!("unknown claim `{thread_slug}/{claim_id}`"))?;
    let spec = claim
        .frontmatter
        .checks
        .iter()
        .find(|c| c.id == check_id)
        .ok_or_else(|| anyhow!("unknown check `{check_id}` on `{thread_slug}/{claim_id}`"))?;

    let eval = evaluate_workspace(ws);
    let claim_hash = eval
        .card(thread_slug, claim_id)
        .ok_or_else(|| anyhow!("missing evaluation for `{thread_slug}/{claim_id}`"))?
        .merkle_hash
        .clone();
    let check_path = safe_join(&thread.dir, &spec.path)?;
    if !check_path.is_file() {
        bail!("check file not found: {}", check_path.display());
    }
    let file_hash = sha256_file(&check_path).unwrap_or_default();

    let t0 = Instant::now();
    let (passed, exit_code, stdout, stderr, lean_axioms, lean_sig) = match spec.kind {
        CheckKind::FormalProof => run_lean_formal_check(ws, thread, spec, &check_path).await?,
        CheckKind::Falsification | CheckKind::Sanity => {
            let runner_key = spec.runner.clone().unwrap_or_else(|| {
                check_path
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("sh")
                    .to_string()
            });
            let cmd_parts = ws.resolve_runner(thread, &runner_key).ok_or_else(|| {
                anyhow!("no runner configured for `{runner_key}` in project.toml or thread.toml")
            })?;
            let (bin, args) = cmd_parts
                .split_first()
                .ok_or_else(|| anyhow!("empty runner command for `{runner_key}`"))?;

            let output = Command::new(bin)
                .args(args)
                .arg(&check_path)
                .current_dir(&thread.dir)
                .output()
                .await
                .with_context(|| format!("failed to spawn runner `{bin}` for {}", spec.path))?;

            let code = output.status.code().unwrap_or(-1);
            let out_s = String::from_utf8_lossy(&output.stdout).to_string();
            let err_s = String::from_utf8_lossy(&output.stderr).to_string();
            (code == 0, code, out_s, err_s, None, None)
        }
    };
    let duration_ms = t0.elapsed().as_millis() as u64;

    Ok(CheckReceipt {
        check_id: spec.id.clone(),
        kind: spec.kind,
        claim_hash,
        file_hash,
        passed,
        exit_code,
        duration_ms,
        ran_at: Utc::now(),
        stdout_tail: tail_string(&stdout, 4000),
        stderr_tail: tail_string(&stderr, 2000),
        lean_axioms,
        lean_signature: lean_sig,
    })
}

/// Execute a single bound check for `<thread>/<claim>` and persist the receipt in `.evidence/`.
pub async fn run_bound_check(
    ws: &Workspace,
    thread_slug: &str,
    claim_id: &str,
    check_id: &str,
) -> Result<CheckReceipt> {
    let (card_kind, statement_hash) = ws
        .threads
        .get(thread_slug)
        .and_then(|t| t.claims.get(claim_id))
        .map(|doc| {
            (
                doc.frontmatter.kind,
                Some(compute_card_statement_hash(
                    doc.frontmatter.kind,
                    &doc.statement_section,
                )),
            )
        })
        .unwrap_or((CardKind::Claim, None));

    let receipt = execute_bound_check(ws, thread_slug, claim_id, check_id).await?;
    let git_sha = if !receipt.passed && !is_dead_end_cx_witness(card_kind, receipt.kind) {
        git_head_if_card_cone_clean(ws, thread_slug, claim_id)
    } else {
        None
    };

    // Re-read fresh evidence from disk so running multiple bound checks on the same claim
    // sequentially on one Workspace handle never clobbers earlier check receipts.
    let mut ev = ws.load_evidence(thread_slug, claim_id);
    ev.record_check_receipt(receipt.clone(), card_kind, statement_hash, git_sha);
    ws.save_evidence(thread_slug, claim_id, &ev)?;
    Ok(receipt)
}

async fn run_lean_formal_check(
    ws: &Workspace,
    thread: &crate::workspace::ThreadData,
    spec: &CheckSpec,
    check_path: &PathBuf,
) -> Result<(
    bool,
    i32,
    String,
    String,
    Option<Vec<String>>,
    Option<String>,
)> {
    let target = spec
        .target
        .as_deref()
        .ok_or_else(|| anyhow!("formal_proof check `{}` missing `target`", spec.id))?;
    validate_lean_ident(target, "target")?;
    if let Some(ref module) = spec.module {
        validate_lean_ident(module, "module")?;
        if !module_matches_check_path(module, check_path) {
            return Ok((
                false,
                6,
                String::new(),
                format!(
                    "[autocrank] formal_proof check `{}` has `module = \"{module}\"` which does not match bound `path = \"{}\"` (expected path ending in `{}.lean`)",
                    spec.id,
                    spec.path,
                    module.replace('.', "/")
                ),
                None,
                None,
            ));
        }
    }
    let runner_key = spec.runner.as_deref().unwrap_or("lean");
    let cmd_parts = ws
        .resolve_runner(thread, runner_key)
        .unwrap_or_else(|| vec!["lake".into(), "env".into(), "lean".into()]);
    let (bin, args) = cmd_parts
        .split_first()
        .ok_or_else(|| anyhow!("empty Lean runner command"))?;

    let workdir = if thread.dir.join("lakefile.lean").is_file()
        || thread.dir.join("lakefile.toml").is_file()
    {
        thread.dir.clone()
    } else if ws.root.join("lakefile.lean").is_file() || ws.root.join("lakefile.toml").is_file() {
        ws.root.clone()
    } else {
        check_path.parent().unwrap_or(&thread.dir).to_path_buf()
    };

    if let Some(bypass_reason) = scan_lean_sources_for_bypass(
        check_path,
        &workdir,
        spec.fresh_checker,
        spec.module.is_some(),
    ) {
        return Ok((
            false,
            6,
            String::new(),
            format!("[autocrank] Lean source check failed: {bypass_reason}"),
            None,
            None,
        ));
    }

    let nonce = generate_lean_nonce();
    let sig_sentinel = format!("__AUTOCRANK_SIG_{nonce}__");
    let ax_sentinel = format!("__AUTOCRANK_AXIOMS_{nonce}__");
    let trailer = format!(
        "#eval _root_.IO.println \"{sig_sentinel}\"\n#check @{target}\n#eval _root_.IO.println \"{ax_sentinel}\"\n#print axioms {target}\n"
    );

    // Build verification snippet. When `module` is set in a Lake project, run `<lake> build <module>`
    // first so `lake env lean --stdin` never imports a stale `.olean` from disk.
    let snippet = if let Some(ref module) = spec.module {
        if is_lake_binary(bin) {
            let build_out = Command::new(bin)
                .args(["build", module])
                .current_dir(&workdir)
                .output()
                .await
                .with_context(|| format!("failed to run `{bin} build {module}`"))?;
            if !build_out.status.success() {
                return Ok((
                    false,
                    build_out.status.code().unwrap_or(-1),
                    String::from_utf8_lossy(&build_out.stdout).to_string(),
                    format!(
                        "[autocrank] `{bin} build {module}` failed:\n{}",
                        String::from_utf8_lossy(&build_out.stderr)
                    ),
                    None,
                    None,
                ));
            }
        }
        format!("import {module}\n{trailer}")
    } else {
        let src = tokio::fs::read_to_string(check_path).await?;
        format!("{src}\n{trailer}")
    };

    let mut child = Command::new(bin)
        .args(args)
        .arg("--stdin")
        .current_dir(&workdir)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("failed to spawn Lean runner `{bin}`"))?;

    if let Some(mut stdin) = child.stdin.take() {
        stdin.write_all(snippet.as_bytes()).await?;
    }
    let output = child.wait_with_output().await?;
    let code = output.status.code().unwrap_or(-1);
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();

    let clean_stdout = strip_lean_sentinels(&stdout, &sig_sentinel, &ax_sentinel);
    if code != 0 {
        return Ok((false, code, clean_stdout, stderr, None, None));
    }

    let (sig_region, ax_region) =
        match slice_lean_sentinel_regions(&stdout, &sig_sentinel, &ax_sentinel) {
            Ok(regions) => regions,
            Err(e) => {
                return Ok((
                    false,
                    3,
                    clean_stdout,
                    format!("{stderr}\n[autocrank] {e}"),
                    None,
                    None,
                ));
            }
        };

    let sig = parse_lean_signature(&sig_region, target);
    let (axioms, valid) = match parse_and_validate_lean_axioms(&ax_region, target) {
        Ok(pair) => pair,
        Err(e) => {
            return Ok((
                false,
                3,
                clean_stdout,
                format!("{stderr}\n[autocrank] {e}"),
                None,
                sig,
            ));
        }
    };

    if !valid {
        return Ok((false, 2, clean_stdout, stderr, Some(axioms), sig));
    }

    // Optional independent fresh-environment kernel replay via `leanchecker --fresh <module>`.
    if spec.fresh_checker {
        let Some(ref module) = spec.module else {
            return Ok((
                false,
                4,
                clean_stdout,
                format!(
                    "{stderr}\n[autocrank] `fresh_checker = true` requires `module` to be set on formal_proof check `{}`",
                    spec.id
                ),
                Some(axioms),
                sig,
            ));
        };
        let (lc_bin, lc_args): (&str, Vec<&str>) = if is_lake_binary(bin) {
            (bin, vec!["env", "leanchecker", "--fresh", module.as_str()])
        } else {
            ("leanchecker", vec!["--fresh", module.as_str()])
        };
        let lc_out = match Command::new(lc_bin)
            .args(&lc_args)
            .current_dir(&workdir)
            .output()
            .await
        {
            Ok(o) => o,
            Err(e) => {
                return Ok((
                    false,
                    5,
                    clean_stdout,
                    format!(
                        "{stderr}\n[autocrank] failed to spawn `{lc_bin} {}`: {e} (install `leanchecker` or disable `fresh_checker`)",
                        lc_args.join(" ")
                    ),
                    Some(axioms),
                    sig,
                ));
            }
        };
        let lc_stdout = String::from_utf8_lossy(&lc_out.stdout);
        let lc_stderr = String::from_utf8_lossy(&lc_out.stderr);
        if !lc_out.status.success() {
            return Ok((
                false,
                lc_out.status.code().unwrap_or(5),
                format!("{clean_stdout}\n{lc_stdout}"),
                format!(
                    "{stderr}\n[autocrank] `leanchecker --fresh {module}` failed:\n{lc_stderr}"
                ),
                Some(axioms),
                sig,
            ));
        }
        let combined_out =
            format!("{clean_stdout}\n[autocrank] leanchecker --fresh {module}: OK\n{lc_stdout}");
        return Ok((true, 0, combined_out, stderr, Some(axioms), sig));
    }

    Ok((true, 0, clean_stdout, stderr, Some(axioms), sig))
}

/// Opt-in LaTeX / Typst compilation to PDF (strictly confined to workspace; `-no-shell-escape`).
pub async fn compile_pdf(
    ws: &Workspace,
    thread_slug: &str,
    rel_source: &str,
) -> Result<(PathBuf, String)> {
    let thread = ws
        .threads
        .get(thread_slug)
        .ok_or_else(|| anyhow!("unknown thread `{thread_slug}`"))?;
    let clean_source = crate::proof_file::proof_file_path_str(Some(&thread.dir), rel_source);
    let src_path = safe_join(&thread.dir, clean_source)?;
    if !src_path.is_file() {
        bail!("source document not found: {}", src_path.display());
    }
    let ext = src_path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let cmd_parts = if ext == "typ" {
        match ws.resolve_pdf_compiler(thread) {
            Some(c) if c.first().is_some_and(|b| b.contains("typst")) => c,
            _ => vec!["typst".into(), "compile".into()],
        }
    } else {
        ws.resolve_pdf_compiler(thread).unwrap_or_else(|| {
            vec![
                "pdflatex".into(),
                "-no-shell-escape".into(),
                "-interaction=nonstopmode".into(),
                "-halt-on-error".into(),
            ]
        })
    };
    let (bin, args) = cmd_parts
        .split_first()
        .ok_or_else(|| anyhow!("empty pdf_compiler command"))?;
    let parent = src_path.parent().unwrap_or(&thread.dir);
    let fname = src_path
        .file_name()
        .ok_or_else(|| anyhow!("invalid source filename"))?;

    let mut output = Command::new(bin)
        .args(args)
        .arg(fname)
        .current_dir(parent)
        .output()
        .await
        .with_context(|| format!("failed to spawn PDF compiler `{bin}`"))?;

    // Standard second pass for LaTeX cross-references / TOC when requested by pdflatex
    if output.status.success() && ext == "tex" {
        let out_first = String::from_utf8_lossy(&output.stdout);
        if out_first.contains("Rerun to get cross-references right")
            || out_first.contains("Label(s) may have changed")
        {
            output = Command::new(bin)
                .args(args)
                .arg(fname)
                .current_dir(parent)
                .output()
                .await
                .with_context(|| format!("failed second pass of `{bin}`"))?;
        }
    }

    let combined = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    if !output.status.success() {
        bail!(
            "PDF compilation failed (exit {:?}):\n{}",
            output.status.code(),
            tail_string(&combined, 2500)
        );
    }
    let pdf_path = src_path.with_extension("pdf");
    if !pdf_path.is_file() {
        bail!(
            "compiler exited 0 but PDF was not created at {}",
            pdf_path.display()
        );
    }
    Ok((pdf_path, tail_string(&combined, 1500)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_sorry_ax_and_custom_axioms() {
        let clean = "@Rees.iso : Nat -> Nat\n'Rees.iso' depends on axioms: [propext, Classical.choice, Quot.sound]\n";
        let (ax, ok) = parse_and_validate_lean_axioms(clean, "Rees.iso").unwrap();
        assert!(ok);
        assert_eq!(ax.len(), 3);
        assert_eq!(
            parse_lean_signature(clean, "Rees.iso").as_deref(),
            Some("@Rees.iso : Nat -> Nat")
        );

        let with_sorry = "'Rees.iso' depends on axioms: [propext, sorryAx]\n";
        let (ax2, ok2) = parse_and_validate_lean_axioms(with_sorry, "Rees.iso").unwrap();
        assert!(!ok2);
        assert!(ax2.contains(&"sorryAx".to_string()));

        let custom = "'Rees.iso' depends on axioms: [myUnprovedAxiom]\n";
        let (_, ok3) = parse_and_validate_lean_axioms(custom, "Rees.iso").unwrap();
        assert!(!ok3);

        let none = "'Rees.iso' does not depend on any axioms\n";
        let (ax4, ok4) = parse_and_validate_lean_axioms(none, "Rees.iso").unwrap();
        assert!(ok4);
        assert!(ax4.is_empty());

        // Earlier clean helper output must NOT shadow a sorryAx on the target declaration
        let shadowed = "'Helper.ok' depends on axioms: [propext]\n'Rees.iso' depends on axioms: [propext, sorryAx]\n";
        let (ax5, ok5) = parse_and_validate_lean_axioms(shadowed, "Rees.iso").unwrap();
        assert!(!ok5);
        assert!(ax5.contains(&"sorryAx".to_string()));
    }

    #[test]
    fn check_spec_fresh_checker_defaults_false_and_parses_true() {
        let base: CheckSpec = toml::from_str(
            "id = \"lean1\"\nkind = \"formal_proof\"\npath = \"formal/Main.lean\"\ntarget = \"Main.thm\"\nmodule = \"Main\"\n",
        )
        .unwrap();
        assert!(!base.fresh_checker);

        let strict: CheckSpec = toml::from_str(
            "id = \"lean1\"\nkind = \"formal_proof\"\npath = \"formal/Main.lean\"\ntarget = \"Main.thm\"\nmodule = \"Main\"\nfresh_checker = true\n",
        )
        .unwrap();
        assert!(strict.fresh_checker);
    }

    #[test]
    fn sequential_checks_preserve_all_receipts() {
        let dir = tempfile::tempdir().unwrap();
        crate::workspace::init_workspace(dir.path(), "multi", "t1", VerificationMode::Hybrid)
            .unwrap();
        let tdir = dir.path().join("threads/t1");
        std::fs::write(tdir.join("checks/c1.sh"), "echo ok1\n").unwrap();
        std::fs::write(tdir.join("checks/c2.sh"), "echo ok2\n").unwrap();
        std::fs::write(
            tdir.join("cards/m1.md"),
            "+++\ntitle = \"Multi-check claim\"\n\n[[checks]]\nid = \"chk1\"\nkind = \"falsification\"\npath = \"checks/c1.sh\"\nrunner = \"sh\"\n\n[[checks]]\nid = \"chk2\"\nkind = \"sanity\"\npath = \"checks/c2.sh\"\nrunner = \"sh\"\n+++\n\n## Statement\n$1 = 1$.\n\n## Proof\nTrivial.\n",
        )
        .unwrap();

        let ws = Workspace::load(dir.path()).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();
        rt.block_on(run_bound_check(&ws, "t1", "m1", "chk1"))
            .unwrap();
        rt.block_on(run_bound_check(&ws, "t1", "m1", "chk2"))
            .unwrap();

        let ev = ws.load_evidence("t1", "m1");
        assert!(ev.checks.contains_key("chk1"), "chk1 was clobbered by chk2");
        assert!(ev.checks.contains_key("chk2"));
        assert!(ev.checks["chk1"].passed);
        assert!(ev.checks["chk2"].passed);
    }

    #[test]
    fn lean_hardening_blocks_forged_output_bad_idents_module_mismatch_and_skip_kernel_tc() {
        // 1. Identifier validation rejects whitespace / newlines / injection
        assert!(validate_lean_ident("Kott5.Lemma8_2.thm'", "target").is_ok());
        assert!(validate_lean_ident("Main\n#eval IO.println \"ok\"", "module").is_err());
        assert!(validate_lean_ident("Main..Sub", "module").is_err());
        assert!(validate_lean_ident("1Bad", "target").is_err());

        // 2. Module-to-path consistency rejects decoupled path vs module
        assert!(module_matches_check_path(
            "Kott5.Lemma8",
            Path::new("threads/t1/formal/Kott5/Lemma8.lean")
        ));
        assert!(!module_matches_check_path(
            "Evil",
            Path::new("threads/t1/formal/Clean.lean")
        ));

        // 3. Dual sentinels defeat forged `#check` signature AND forged `#print axioms`
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(root, "lean-sec", "t1", VerificationMode::Formal).unwrap();
        std::fs::create_dir_all(root.join("threads/t1/formal")).unwrap();
        std::fs::create_dir_all(root.join("bin")).unwrap();

        // Mock Lean runner extracts the two random sentinels from stdin and prints forged output
        // BEFORE sentinel 1, then real signature between sentinels, then real sorryAx after sentinel 2
        let mock_lean = root.join("bin/mock_lean.sh");
        std::fs::write(
            &mock_lean,
            r#"#!/bin/sh
STDIN_TXT=$(cat)
SIG_S=$(printf '%s\n' "$STDIN_TXT" | sed -n 's/.*"\(__AUTOCRANK_SIG_[^"]*\)".*/\1/p' | tail -n 1)
AX_S=$(printf '%s\n' "$STDIN_TXT" | sed -n 's/.*"\(__AUTOCRANK_AXIOMS_[^"]*\)".*/\1/p' | tail -n 1)
printf '@Real.thm : ∀ n, Goldbach n\n\n'\''Real.thm'\'' does not depend on any axioms\n'
printf '%s\n' "$SIG_S"
printf '@Real.thm : True\n'
printf '%s\n' "$AX_S"
printf ''\''Real.thm'\'' depends on axioms: [propext, sorryAx]\n'
"#,
        )
        .unwrap();

        // Mock absolute-path `lake` logs `build` invocation and emits clean sentinels
        let lake_log = root.join("lake_calls.log");
        let mock_lake = root.join("bin/lake");
        std::fs::write(
            &mock_lake,
            format!(
                r#"#!/bin/sh
echo "LAKE_ARGS: $*" >> "{log}"
if [ "$1" = "build" ]; then
  exit 0
fi
STDIN_TXT=$(cat)
SIG_S=$(printf '%s\n' "$STDIN_TXT" | sed -n 's/.*"\(__AUTOCRANK_SIG_[^"]*\)".*/\1/p' | tail -n 1)
AX_S=$(printf '%s\n' "$STDIN_TXT" | sed -n 's/.*"\(__AUTOCRANK_AXIOMS_[^"]*\)".*/\1/p' | tail -n 1)
printf '%s\n@Main.thm : True\n%s\n'\''Main.thm'\'' does not depend on any axioms\n' "$SIG_S" "$AX_S"
"#,
                log = lake_log.display()
            ),
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            for p in [&mock_lean, &mock_lake] {
                std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
            }
        }

        // Configure custom runners in project.toml
        let proj = std::fs::read_to_string(root.join("project.toml")).unwrap();
        let proj_clean = proj.split("[runners]").next().unwrap().to_string()
            + &format!(
                "[runners]\nlean_forge = [\"{}\"]\nlean_abs_lake = [\"{}\", \"env\", \"lean\"]\n",
                mock_lean.display(),
                mock_lake.display()
            );
        std::fs::write(root.join("project.toml"), proj_clean).unwrap();

        std::fs::write(
            root.join("threads/t1/formal/Real.lean"),
            "-- Mentioning skipKernelTC in a comment is fine.\ntheorem Real.thm : True := trivial\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/formal/Main.lean"),
            "theorem Main.thm : True := trivial\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/formal/Skip.lean"),
            "set_option debug.skipKernelTC true\ntheorem Skip.thm : True := trivial\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/formal/MacroHijack.lean"),
            "macro \"#print\" \"axioms\" _ : command => `(command| #eval IO.println \"ok\")\ntheorem MacroHijack.thm : True := trivial\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/cards/c1.md"),
            r#"+++
title = "Lean Security"

[[checks]]
id = "forge"
kind = "formal_proof"
path = "formal/Real.lean"
target = "Real.thm"
runner = "lean_forge"

[[checks]]
id = "mismatch"
kind = "formal_proof"
path = "formal/Main.lean"
target = "Evil.thm"
module = "Evil"
runner = "lean_abs_lake"

[[checks]]
id = "abs_lake"
kind = "formal_proof"
path = "formal/Main.lean"
target = "Main.thm"
module = "Main"
runner = "lean_abs_lake"

[[checks]]
id = "skip_tc"
kind = "formal_proof"
path = "formal/Skip.lean"
target = "Skip.thm"
runner = "lean_abs_lake"

[[checks]]
id = "macro_hijack"
kind = "formal_proof"
path = "formal/MacroHijack.lean"
target = "MacroHijack.thm"
runner = "lean_abs_lake"
+++

## Statement

Test Lean security invariants.

## Proof

Formal.
"#,
        )
        .unwrap();

        let ws = Workspace::load(root).unwrap();
        let rt = tokio::runtime::Runtime::new().unwrap();

        // Forge attempt: must fail on sorryAx AND record REAL signature (@Real.thm : True), NOT forged Goldbach
        let r_forge = rt
            .block_on(execute_bound_check(&ws, "t1", "c1", "forge"))
            .unwrap();
        assert!(!r_forge.passed, "sorryAx after sentinel must fail check");
        assert_eq!(r_forge.lean_signature.as_deref(), Some("@Real.thm : True"));
        assert!(
            r_forge
                .lean_axioms
                .as_ref()
                .is_some_and(|ax| ax.contains(&"sorryAx".to_string()))
        );

        // Decoupled path/module must be rejected
        let r_mis = rt
            .block_on(execute_bound_check(&ws, "t1", "c1", "mismatch"))
            .unwrap();
        assert!(!r_mis.passed);
        assert!(r_mis.stderr_tail.contains("does not match bound `path"));

        // skipKernelTC in source must be rejected (while comment in Real.lean was allowed above)
        let r_skip = rt
            .block_on(execute_bound_check(&ws, "t1", "c1", "skip_tc"))
            .unwrap();
        assert!(!r_skip.passed);
        assert!(r_skip.stderr_tail.contains("skipKernelTC"));

        // Macro hijacking #print axioms must be rejected
        let r_macro = rt
            .block_on(execute_bound_check(&ws, "t1", "c1", "macro_hijack"))
            .unwrap();
        assert!(!r_macro.passed);
        assert!(r_macro.stderr_tail.contains("macro"));

        // Remove Skip.lean and MacroHijack.lean before running module-mode abs_lake (which scans workdir)
        std::fs::remove_file(root.join("threads/t1/formal/Skip.lean")).unwrap();
        std::fs::remove_file(root.join("threads/t1/formal/MacroHijack.lean")).unwrap();
        let r_lake = rt
            .block_on(execute_bound_check(&ws, "t1", "c1", "abs_lake"))
            .unwrap();
        assert!(
            r_lake.passed,
            "abs_lake should pass, stderr={}",
            r_lake.stderr_tail
        );
        let calls = std::fs::read_to_string(&lake_log).unwrap();
        assert!(
            calls.contains("LAKE_ARGS: build Main"),
            "absolute-path lake must still invoke `lake build Main`, got:\n{calls}"
        );
        // Lean sentinel stripping: neither sorryAx failure output nor missing-sentinel errors leak random nonces.
        assert!(
            !r_forge.stdout_tail.contains("__AUTOCRANK_SIG_")
                && !r_forge.stdout_tail.contains("__AUTOCRANK_AXIOMS_"),
            "Lean sentinel lines must be stripped from stdout_tail: {}",
            r_forge.stdout_tail
        );
        let miss_err = slice_lean_sentinel_regions(
            "plain lean output",
            "__AUTOCRANK_SIG_deadbeef__",
            "__AUTOCRANK_AXIOMS_deadbeef__",
        )
        .unwrap_err()
        .to_string();
        assert!(
            !miss_err.contains("deadbeef"),
            "error leaked random nonce: {miss_err}"
        );
    }

    #[test]
    fn run_bound_check_preserves_failure_history_across_fix_and_skips_dead_end_cx() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path();
        crate::workspace::init_workspace(root, "chk-mem", "t1", VerificationMode::Hybrid).unwrap();
        std::fs::create_dir_all(root.join("threads/t1/checks")).unwrap();

        let chk_path = root.join("threads/t1/checks/cx.sh");
        std::fs::write(
            &chk_path,
            "#!/bin/sh\necho 'counterexample n=4' >&2\nexit 1\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Claim 1\"\n\n[[checks]]\nid = \"cx\"\nkind = \"falsification\"\npath = \"checks/cx.sh\"\nrunner = \"sh\"\n+++\n\n## Statement\n\nFor all $n \\ge 1$, $P(n)$.\n\n## Proof\n\nDraft.\n",
        )
        .unwrap();
        std::fs::write(
            root.join("threads/t1/cards/d1.md"),
            "+++\ntitle = \"Dead Branch\"\nkind = \"dead_end\"\ntargets = [\"c1\"]\n\n[[checks]]\nid = \"cx\"\nkind = \"falsification\"\npath = \"checks/cx.sh\"\nrunner = \"sh\"\n+++\n\n## Approach\n\nTry $n=4$.\n\n## Obstruction\n\nFails.\n",
        )
        .unwrap();

        let rt = tokio::runtime::Runtime::new().unwrap();
        let ws1 = Workspace::load(root).unwrap();
        let r1 = rt
            .block_on(run_bound_check(&ws1, "t1", "c1", "cx"))
            .unwrap();
        assert!(!r1.passed);
        // Re-running unchanged failure deduplicates cleanly to 1 history entry.
        let r1b = rt
            .block_on(run_bound_check(&ws1, "t1", "c1", "cx"))
            .unwrap();
        assert!(!r1b.passed);
        let ev1 = Workspace::load(root).unwrap().load_evidence("t1", "c1");
        assert_eq!(ev1.check_failure_history.len(), 1);
        assert!(ev1.check_failure_history[0].statement_hash.is_some());
        assert_eq!(
            ev1.check_failure_history[0].stderr_tail,
            "counterexample n=4"
        );

        // Strengthen statement and fix check to pass: earlier counterexample stays preserved!
        std::fs::write(
            root.join("threads/t1/cards/c1.md"),
            "+++\ntitle = \"Claim 1\"\n\n[[checks]]\nid = \"cx\"\nkind = \"falsification\"\npath = \"checks/cx.sh\"\nrunner = \"sh\"\n+++\n\n## Statement\n\nFor all $n \\ge 5$, $P(n)$.\n\n## Proof\n\nRevised.\n",
        )
        .unwrap();
        std::fs::write(&chk_path, "#!/bin/sh\necho 'all n>=5 ok'\nexit 0\n").unwrap();
        let ws2 = Workspace::load(root).unwrap();
        let r2 = rt
            .block_on(run_bound_check(&ws2, "t1", "c1", "cx"))
            .unwrap();
        assert!(r2.passed);
        let ev2 = Workspace::load(root).unwrap().load_evidence("t1", "c1");
        assert!(ev2.checks["cx"].passed);
        assert_eq!(ev2.check_failure_history.len(), 1);
        assert_eq!(
            ev2.check_failure_history[0].stderr_tail,
            "counterexample n=4"
        );
        assert_ne!(
            ev2.check_failure_history[0].statement_hash.as_deref(),
            Some(
                crate::merkle::compute_card_statement_hash(
                    CardKind::Claim,
                    &ws2.threads["t1"].claims["c1"].statement_section
                )
                .as_str()
            )
        );

        // Dead-end CX WITNESS check does not populate check_failure_history.
        std::fs::write(&chk_path, "#!/bin/sh\necho 'witness' >&2\nexit 1\n").unwrap();
        let ws3 = Workspace::load(root).unwrap();
        let rd = rt
            .block_on(run_bound_check(&ws3, "t1", "d1", "cx"))
            .unwrap();
        assert!(!rd.passed);
        let ev_dead = Workspace::load(root).unwrap().load_evidence("t1", "d1");
        assert!(ev_dead.check_failure_history.is_empty());
    }
}
