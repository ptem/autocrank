use super::bib::export_manuscript_bib;
use super::model::{ManuscriptEngine, load_paper_manifest, manuscript_dir};
use crate::runners::{
    CompilerSandboxCtx, PdfOutputIsolation, PdfPassTarget, PdfToolStepDirs, SandboxOverride,
    copy_verified_pdf_from_build_dir, mirror_source_subdirs_into_build_dir,
    resolve_pdf_compiler_cmd, run_pdf_compiler_pass, run_sandboxed_pdf_tool_step,
    tex_pass_needs_rerun,
};
use crate::sandbox::sandbox_nonzero_exit_hint;
use crate::workspace::Workspace;
use anyhow::{Context, Result, anyhow, bail};
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompileFailureSummary {
    pub headline: String,
    pub error_line: Option<usize>,
    pub excerpt: String,
}

fn parse_latex_line_number(line: &str) -> Option<usize> {
    let t = line.trim_start();
    let rest = t.strip_prefix("l.")?;
    let digits: String = rest.chars().take_while(|c| c.is_ascii_digit()).collect();
    if digits.is_empty() {
        return None;
    }
    digits.parse::<usize>().ok()
}

fn parse_typst_line_number(line: &str) -> Option<usize> {
    let idx = line.find(".typ:")?;
    let after = &line[idx + 5..];
    let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
    digits.parse::<usize>().ok()
}

fn is_tex_package_chatter(line: &str) -> bool {
    let t = line.trim();
    if t.is_empty() {
        return true;
    }
    let low = t.to_ascii_lowercase();
    if low.contains("error") || low.contains("missing") || low.contains("undefined") {
        return false;
    }
    t.contains("/nix/store/")
        || t.contains("/texmf-dist/")
        || t.contains("/texlive/")
        || t.starts_with("This is pdfTeX")
        || t.starts_with("restricted \\write18")
        || t.starts_with("entering extended mode")
        || t.starts_with("LaTeX2e <")
        || t.starts_with("L3 programming layer")
        || t.starts_with("Document Class:")
        || t.starts_with("Transcript written on ")
        || t.starts_with("No pages of output.")
        || t.starts_with("Output written on ")
}

/// Extract a concise, user-readable error headline, optional source line number, and clean
/// multi-line compiler excerpt from raw `pdflatex` / `bibtex` / `typst` output.
pub fn summarize_compiler_failure(
    output: &str,
    is_typst: bool,
    exit_code: Option<i32>,
) -> CompileFailureSummary {
    let norm = output.replace("\r\n", "\n");
    let lines: Vec<&str> = norm.lines().collect();

    if is_typst {
        if let Some(pos) = lines
            .iter()
            .position(|l| l.trim_start().starts_with("error:"))
        {
            let err_msg = lines[pos]
                .trim_start()
                .trim_start_matches("error:")
                .trim()
                .to_string();
            let slice = &lines[pos..(pos + 6).min(lines.len())];
            let err_line = slice.iter().find_map(|l| parse_typst_line_number(l));
            let headline = match err_line {
                Some(ln) => format!("Typst compile error at line {ln}: {err_msg}"),
                None => format!("Typst compile error: {err_msg}"),
            };
            return CompileFailureSummary {
                headline,
                error_line: err_line,
                excerpt: slice.join("\n").trim().to_string(),
            };
        }
    } else if let Some(pos) = lines.iter().position(|l| {
        let t = l.trim_start();
        t.starts_with("! ") && !t.starts_with("!  ==>") && !t.starts_with("! ==>")
    }) {
        let err_msg = lines[pos]
            .trim_start()
            .trim_start_matches('!')
            .trim()
            .to_string();
        let mut collected: Vec<&str> = Vec::new();
        let mut err_line: Option<usize> = None;
        for &ln in &lines[pos..(pos + 8).min(lines.len())] {
            let t = ln.trim_start();
            if !collected.is_empty()
                && (t.starts_with("!  ==>")
                    || t.starts_with("! ==>")
                    || t.starts_with("Transcript written on "))
            {
                break;
            }
            if err_line.is_none() {
                err_line = parse_latex_line_number(ln);
            }
            collected.push(ln);
        }
        let headline = match err_line {
            Some(ln) => format!("LaTeX compile error at line {ln}: {err_msg}"),
            None => format!("LaTeX compile error: {err_msg}"),
        };
        return CompileFailureSummary {
            headline,
            error_line: err_line,
            excerpt: collected.join("\n").trim().to_string(),
        };
    }

    let kept: Vec<&str> = lines
        .iter()
        .copied()
        .filter(|l| !is_tex_package_chatter(l))
        .collect();
    let tail: Vec<&str> = if kept.len() > 8 {
        kept[kept.len() - 8..].to_vec()
    } else {
        kept
    };
    let excerpt = if tail.is_empty() {
        tail_output(norm.trim(), 500)
    } else {
        tail.join("\n")
    };
    let code_lbl = exit_code
        .map(|c| format!(" (exit {c})"))
        .unwrap_or_default();
    let first_hint = tail
        .first()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .unwrap_or("check paper source and TeX log");
    let truncated_hint: String = first_hint.chars().take(140).collect();
    CompileFailureSummary {
        headline: format!("PDF compilation failed{code_lbl}: {truncated_hint}"),
        error_line: None,
        excerpt,
    }
}

/// Parse the structured headline, optional line number, and excerpt produced by
/// `compile_manuscript_pdf` when returning an error to the web UI.
pub fn parse_compile_error_summary(err_msg: &str) -> CompileFailureSummary {
    let norm = err_msg.replace("\r\n", "\n");
    let (headline, excerpt) = match norm.split_once("\n\n") {
        Some((h, rest)) => (h.trim().to_string(), rest.trim().to_string()),
        None => (norm.trim().to_string(), String::new()),
    };
    let error_line = headline
        .split(" at line ")
        .nth(1)
        .and_then(|s| {
            let d: String = s.chars().take_while(|c| c.is_ascii_digit()).collect();
            d.parse::<usize>().ok()
        })
        .or_else(|| excerpt.lines().find_map(parse_latex_line_number))
        .or_else(|| excerpt.lines().find_map(parse_typst_line_number));
    CompileFailureSummary {
        headline,
        error_line,
        excerpt,
    }
}

fn tail_output(s: &str, max_chars: usize) -> String {
    let total = s.chars().count();
    if total <= max_chars {
        s.to_string()
    } else {
        s.chars().skip(total - max_chars).collect()
    }
}

fn aux_needs_bibtex(source_dir: &Path, build_dir: &Path, stem: &str) -> bool {
    if !source_dir.join("references.bib").is_file() {
        return false;
    }
    let aux_path = build_dir.join(format!("{stem}.aux"));
    let Ok(aux) = fs::read_to_string(&aux_path) else {
        return false;
    };
    aux.contains("\\bibdata{") && aux.contains("\\citation{")
}

async fn run_bibtex_pass(
    ws_root: &Path,
    source_dir: &Path,
    build_dir: Option<&Path>,
    cmd_parts: &[String],
    stem: &str,
    override_mode: SandboxOverride,
    cancel_rx: Option<tokio::sync::watch::Receiver<bool>>,
) -> Result<Option<String>> {
    let bib_cmd_parts = derive_bibtex_command(cmd_parts);
    let Some((bib_bin, bib_args)) = bib_cmd_parts.split_first() else {
        return Ok(None);
    };
    let mut full_args: Vec<String> = bib_args.to_vec();
    full_args.push(stem.to_string());

    let (bok, bcode, mut bout, sandboxed, allow_net) = run_sandboxed_pdf_tool_step(
        bib_bin,
        &full_args,
        PdfToolStepDirs {
            chdir: build_dir.unwrap_or(source_dir),
            source_dir,
            build_dir,
        },
        CompilerSandboxCtx {
            ws_root: Some(ws_root),
            override_mode,
        },
        "autocrank-bib-",
        cancel_rx,
    )
    .await?;
    if !bok {
        if sandboxed {
            bout.push_str(&format!(
                "\n[autocrank] {}\n",
                sandbox_nonzero_exit_hint(allow_net)
            ));
        }
        let sum = summarize_compiler_failure(&bout, false, bcode);
        if sum.excerpt.is_empty() {
            bail!("bibtex failed: {}", sum.headline);
        }
        bail!("bibtex failed: {}\n\n{}", sum.headline, sum.excerpt);
    }
    Ok(Some(bout))
}

pub(crate) async fn compile_manuscript_pdf_cancellable(
    ws: &Workspace,
    slug: &str,
    cancel_rx: Option<tokio::sync::watch::Receiver<bool>>,
) -> Result<(PathBuf, String)> {
    compile_manuscript_pdf_with_sandbox(ws, slug, SandboxOverride::Default, cancel_rx).await
}

pub(crate) async fn compile_manuscript_pdf_with_sandbox(
    ws: &Workspace,
    slug: &str,
    sandbox_override: SandboxOverride,
    cancel_rx: Option<tokio::sync::watch::Receiver<bool>>,
) -> Result<(PathBuf, String)> {
    let manifest = load_paper_manifest(&ws.root, slug)?;
    let dir = manuscript_dir(&ws.root, slug)?;
    let src_name = manifest.engine.source_filename();
    let src_path = dir.join(src_name);
    if !src_path.is_file() {
        bail!("manuscript source not found: {}", src_path.display());
    }

    // Refresh references.bib before TeX/Typst compilation (fail closed on write/export error).
    export_manuscript_bib(ws, slug, &manifest)
        .with_context(|| format!("export references.bib for manuscript `{slug}`"))?;

    let is_typst = manifest.engine == ManuscriptEngine::Typst;
    let cmd_parts = resolve_pdf_compiler_cmd(ws.config.pdf_compiler.clone(), is_typst);
    crate::settings::verify_or_require_pdf_compiler_trust(&ws.root, &cmd_parts, is_typst)?;
    let (bin, args) = cmd_parts
        .split_first()
        .ok_or_else(|| anyhow!("empty pdf_compiler command"))?;
    let stem = Path::new(src_name)
        .file_stem()
        .and_then(OsStr::to_str)
        .ok_or_else(|| anyhow!("invalid manuscript stem"))?;
    let guarded_fname = Path::new(".").join(src_name);
    let isolation = PdfOutputIsolation::classify(bin, args, is_typst);
    let build_tmp = if isolation.isolates_writes() {
        Some(
            tempfile::Builder::new()
                .prefix("autocrank-ms-pdf-")
                .tempdir()
                .context("failed to create isolated manuscript build directory")?,
        )
    } else {
        None
    };
    let active_build_dir = build_tmp.as_ref().map(|d| d.path());
    if let Some(bd) = active_build_dir
        && !is_typst
    {
        mirror_source_subdirs_into_build_dir(&dir, bd);
    }
    let pass_target = PdfPassTarget {
        dir: &dir,
        guarded_fname: &guarded_fname,
        stem,
        build_dir: active_build_dir,
    };
    let sb_ctx = CompilerSandboxCtx {
        ws_root: Some(&ws.root),
        override_mode: sandbox_override,
    };

    let (mut ok, mut exit_code, mut combined) =
        run_pdf_compiler_pass(bin, args, is_typst, pass_target, sb_ctx, cancel_rx.clone()).await?;

    if ok && !is_typst {
        let aux_dir = active_build_dir.unwrap_or(&dir);
        if aux_needs_bibtex(&dir, aux_dir, stem) {
            if let Some(bout) = run_bibtex_pass(
                &ws.root,
                &dir,
                active_build_dir,
                &cmd_parts,
                stem,
                sandbox_override,
                cancel_rx.clone(),
            )
            .await?
            {
                combined.push('\n');
                combined.push_str(&bout);
                // Two pdflatex passes to resolve bibliography + cross-references.
                for _ in 0..2 {
                    let (pok, pcode, pout) = run_pdf_compiler_pass(
                        bin,
                        args,
                        false,
                        pass_target,
                        sb_ctx,
                        cancel_rx.clone(),
                    )
                    .await?;
                    ok = pok;
                    exit_code = pcode;
                    combined = pout;
                    if !ok {
                        break;
                    }
                }
            }
        } else if tex_pass_needs_rerun(active_build_dir, stem, &combined) {
            let (pok, pcode, pout) =
                run_pdf_compiler_pass(bin, args, false, pass_target, sb_ctx, cancel_rx).await?;
            ok = pok;
            exit_code = pcode;
            combined = pout;
        }
    }

    if !ok {
        let sum = summarize_compiler_failure(&combined, is_typst, exit_code);
        if sum.excerpt.is_empty() {
            bail!("{}", sum.headline);
        }
        bail!("{}\n\n{}", sum.headline, sum.excerpt);
    }
    let pdf_path = if let Some(bd) = active_build_dir {
        copy_verified_pdf_from_build_dir(bd, &dir, stem)?
    } else {
        let p = dir.join(format!("{stem}.pdf"));
        let meta = fs::symlink_metadata(&p).with_context(|| {
            format!(
                "compiler exited 0 but PDF was not created at {}",
                p.display()
            )
        })?;
        if meta.file_type().is_symlink() || !meta.is_file() {
            bail!(
                "refusing non-regular or symlink PDF artifact at {}",
                p.display()
            );
        }
        p
    };
    Ok((pdf_path, tail_output(&combined, 1500)))
}
