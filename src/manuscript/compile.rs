use super::bib::export_manuscript_bib;
use super::model::{ManuscriptEngine, load_paper_manifest, manuscript_dir};
use crate::runners::DEFAULT_COMPILE_PDF_TIMEOUT;
use crate::subprocess::{RunOutcome, run_command_bounded};
use crate::workspace::Workspace;
use anyhow::{Context, Result, anyhow, bail};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use tokio::process::Command;

fn is_typst_cmd(cmd: &[String]) -> bool {
    cmd.iter().any(|tok| {
        Path::new(tok)
            .file_name()
            .and_then(OsStr::to_str)
            .is_some_and(|n| n.eq_ignore_ascii_case("typst") || n.eq_ignore_ascii_case("typst.exe"))
    })
}

fn is_tex_engine_name(name: &str) -> bool {
    let low = name.to_ascii_lowercase();
    matches!(
        low.as_str(),
        "pdflatex"
            | "pdflatex.exe"
            | "xelatex"
            | "xelatex.exe"
            | "lualatex"
            | "lualatex.exe"
            | "latex"
            | "latex.exe"
    )
}

/// Derive a `bibtex` invocation from the configured TeX `pdf_compiler` command, preserving wrapper
/// prefixes (such as `nix develop --command` or `direnv exec .`) and explicit TeX bin directories
/// (such as `/Library/TeX/texbin/pdflatex` -> `/Library/TeX/texbin/bibtex`) while dropping TeX flags.
pub fn derive_bibtex_command(tex_cmd: &[String]) -> Vec<String> {
    if let Some(idx) = tex_cmd.iter().position(|tok| {
        Path::new(tok)
            .file_name()
            .and_then(OsStr::to_str)
            .is_some_and(is_tex_engine_name)
    }) {
        let mut out: Vec<String> = tex_cmd[..idx].to_vec();
        let eng_path = Path::new(&tex_cmd[idx]);
        let bib_bin = match eng_path.parent().filter(|p| !p.as_os_str().is_empty()) {
            Some(parent) => parent.join("bibtex").to_string_lossy().to_string(),
            None => "bibtex".to_string(),
        };
        out.push(bib_bin);
        return out;
    }
    vec!["bibtex".to_string()]
}

fn tail_output(s: &str, max_chars: usize) -> String {
    let total = s.chars().count();
    if total <= max_chars {
        s.to_string()
    } else {
        s.chars().skip(total - max_chars).collect()
    }
}

fn aux_needs_bibtex(dir: &Path, stem: &str) -> bool {
    if !dir.join("references.bib").is_file() {
        return false;
    }
    let aux_path = dir.join(format!("{stem}.aux"));
    let Ok(aux) = fs::read_to_string(&aux_path) else {
        return false;
    };
    aux.contains("\\bibdata{") && aux.contains("\\citation{")
}

async fn run_bounded_step(cmd: Command, label: &str) -> Result<(bool, Option<i32>, String)> {
    let outcome = run_command_bounded(cmd, None, Some(DEFAULT_COMPILE_PDF_TIMEOUT), None)
        .await
        .with_context(|| format!("failed to spawn `{label}`"))?;
    match outcome {
        RunOutcome::Completed {
            status,
            stdout,
            stderr,
        } => {
            let combined = format!(
                "{}{}",
                String::from_utf8_lossy(&stdout),
                String::from_utf8_lossy(&stderr)
            );
            Ok((status.success(), status.code(), combined))
        }
        RunOutcome::TimedOut => bail!(
            "`{label}` timed out after {}s",
            DEFAULT_COMPILE_PDF_TIMEOUT.as_secs()
        ),
        RunOutcome::Cancelled => bail!("`{label}` cancelled"),
    }
}

/// Compile `manuscripts/<slug>/paper.tex` (or `paper.typ`) to `paper.pdf` with `-no-shell-escape`,
/// `openout_any=p`, and automatic wrapper-aware `bibtex` + multi-pass cross-referencing when cited.
pub async fn compile_manuscript_pdf(ws: &Workspace, slug: &str) -> Result<(PathBuf, String)> {
    let manifest = load_paper_manifest(&ws.root, slug)?;
    let dir = manuscript_dir(&ws.root, slug)?;
    let src_name = manifest.engine.source_filename();
    let src_path = dir.join(src_name);
    if !src_path.is_file() {
        bail!("manuscript source not found: {}", src_path.display());
    }
    if src_name.starts_with('-') {
        bail!("refusing to compile source starting with `-`: `{src_name}`");
    }

    // Refresh references.bib best-effort before TeX/Typst compilation.
    let _ = export_manuscript_bib(ws, slug, &manifest);

    let configured = ws.config.pdf_compiler.clone();
    let is_typst = manifest.engine == ManuscriptEngine::Typst;
    let cmd_parts = if is_typst {
        match configured {
            Some(c) if is_typst_cmd(&c) => c,
            _ => vec!["typst".into(), "compile".into()],
        }
    } else {
        match configured {
            Some(c) if !is_typst_cmd(&c) => c,
            _ => vec![
                "pdflatex".into(),
                "-no-shell-escape".into(),
                "-interaction=nonstopmode".into(),
                "-halt-on-error".into(),
            ],
        }
    };
    let (bin, args) = cmd_parts
        .split_first()
        .ok_or_else(|| anyhow!("empty pdf_compiler command"))?;
    let guarded_fname = Path::new(".").join(src_name);

    let make_tex_cmd = || {
        let mut c = Command::new(bin);
        c.args(args);
        if is_typst {
            c.arg("--");
        }
        c.arg(&guarded_fname)
            .current_dir(&dir)
            .env("openout_any", "p");
        c
    };

    let (mut ok, mut exit_code, mut combined) = run_bounded_step(make_tex_cmd(), bin).await?;

    if ok && !is_typst {
        let stem = Path::new(src_name)
            .file_stem()
            .and_then(OsStr::to_str)
            .ok_or_else(|| anyhow!("invalid manuscript stem"))?;
        if !stem.is_empty()
            && !stem.starts_with('-')
            && !stem.contains('/')
            && !stem.contains('\\')
            && aux_needs_bibtex(&dir, stem)
        {
            let bib_cmd_parts = derive_bibtex_command(&cmd_parts);
            if let Some((bib_bin, bib_args)) = bib_cmd_parts.split_first() {
                let mut bc = Command::new(bib_bin);
                bc.args(bib_args)
                    .arg(stem)
                    .current_dir(&dir)
                    .env("openout_any", "p");
                let (bok, bcode, bout) = run_bounded_step(bc, bib_bin).await?;
                combined.push('\n');
                combined.push_str(&bout);
                if !bok {
                    bail!(
                        "bibtex failed (exit {:?}):\n{}",
                        bcode,
                        tail_output(&combined, 2500)
                    );
                }
                // Two pdflatex passes to resolve bibliography + cross-references.
                for _ in 0..2 {
                    let (pok, pcode, pout) = run_bounded_step(make_tex_cmd(), bin).await?;
                    ok = pok;
                    exit_code = pcode;
                    combined = pout;
                    if !ok {
                        break;
                    }
                }
            }
        } else if combined.contains("Rerun to get cross-references right")
            || combined.contains("Label(s) may have changed")
        {
            let (pok, pcode, pout) = run_bounded_step(make_tex_cmd(), bin).await?;
            ok = pok;
            exit_code = pcode;
            combined = pout;
        }
    }

    if !ok {
        bail!(
            "PDF compilation failed (exit {:?}):\n{}",
            exit_code,
            tail_output(&combined, 2500)
        );
    }
    let pdf_path = dir.join("paper.pdf");
    if !pdf_path.is_file() {
        bail!(
            "compiler exited 0 but PDF was not created at {}",
            pdf_path.display()
        );
    }
    Ok((pdf_path, tail_output(&combined, 1500)))
}
