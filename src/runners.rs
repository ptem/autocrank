use crate::merkle::{evaluate_workspace, sha256_file};
use crate::model::*;
use crate::workspace::{Workspace, safe_join};
use anyhow::{Context, Result, anyhow, bail};
use chrono::Utc;
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Instant;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

const ALLOWED_LEAN_AXIOMS: &[&str] = &["propext", "Classical.choice", "Quot.sound"];

/// Parse Lean 4 `#print axioms <Target>` output for the specific `target` declaration
/// and verify every axiom is standard. Scans from the bottom and requires the target name
/// so earlier `#print axioms helper` lines cannot shadow a `sorryAx` on `target`.
pub fn parse_and_validate_lean_axioms(stdout: &str, target: &str) -> Result<(Vec<String>, bool)> {
    let quoted_target = format!("'{target}'");
    for line in stdout.lines().rev() {
        let trimmed = line.trim();
        if !trimmed.contains(&quoted_target) {
            continue;
        }
        if trimmed.contains("does not depend on any axioms") {
            return Ok((vec![], true));
        }
        if let Some(idx) = trimmed.find("depends on axioms:") {
            let rest = trimmed[idx + "depends on axioms:".len()..].trim();
            let inner = rest.trim_start_matches('[').trim_end_matches(']');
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
    let receipt = execute_bound_check(ws, thread_slug, claim_id, check_id).await?;

    // Re-read fresh evidence from disk so running multiple bound checks on the same claim
    // sequentially on one Workspace handle never clobbers earlier check receipts.
    let mut ev = ws.load_evidence(thread_slug, claim_id);
    ev.checks.insert(receipt.check_id.clone(), receipt.clone());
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

    // Build verification snippet. When `module` is set in a Lake project, run `lake build <module>`
    // first so `lake env lean --stdin` never imports a stale `.olean` from disk.
    let snippet = if let Some(ref module) = spec.module {
        if bin == "lake" {
            let build_out = Command::new("lake")
                .args(["build", module])
                .current_dir(&workdir)
                .output()
                .await
                .with_context(|| format!("failed to run `lake build {module}`"))?;
            if !build_out.status.success() {
                return Ok((
                    false,
                    build_out.status.code().unwrap_or(-1),
                    String::from_utf8_lossy(&build_out.stdout).to_string(),
                    format!(
                        "[autocrank] `lake build {module}` failed:\n{}",
                        String::from_utf8_lossy(&build_out.stderr)
                    ),
                    None,
                    None,
                ));
            }
        }
        format!("import {module}\n#check @{target}\n#print axioms {target}\n")
    } else {
        let src = tokio::fs::read_to_string(check_path).await?;
        format!("{src}\n#check @{target}\n#print axioms {target}\n")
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

    if code != 0 {
        return Ok((false, code, stdout, stderr, None, None));
    }

    let sig = parse_lean_signature(&stdout, target);
    let (axioms, valid) = match parse_and_validate_lean_axioms(&stdout, target) {
        Ok(pair) => pair,
        Err(e) => {
            return Ok((
                false,
                3,
                stdout,
                format!("{stderr}\n[autocrank] {e}"),
                None,
                sig,
            ));
        }
    };

    if !valid {
        return Ok((false, 2, stdout, stderr, Some(axioms), sig));
    }

    // Optional independent fresh-environment kernel replay via `leanchecker --fresh <module>`.
    if spec.fresh_checker {
        let Some(ref module) = spec.module else {
            return Ok((
                false,
                4,
                stdout,
                format!(
                    "{stderr}\n[autocrank] `fresh_checker = true` requires `module` to be set on formal_proof check `{}`",
                    spec.id
                ),
                Some(axioms),
                sig,
            ));
        };
        let (lc_bin, lc_args): (&str, Vec<&str>) = if bin == "lake" {
            (
                "lake",
                vec!["env", "leanchecker", "--fresh", module.as_str()],
            )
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
                    stdout,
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
                format!("{stdout}\n{lc_stdout}"),
                format!(
                    "{stderr}\n[autocrank] `leanchecker --fresh {module}` failed:\n{lc_stderr}"
                ),
                Some(axioms),
                sig,
            ));
        }
        let combined_out =
            format!("{stdout}\n[autocrank] leanchecker --fresh {module}: OK\n{lc_stdout}");
        return Ok((true, 0, combined_out, stderr, Some(axioms), sig));
    }

    Ok((true, 0, stdout, stderr, Some(axioms), sig))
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
    let src_path = safe_join(&thread.dir, rel_source)?;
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
}
