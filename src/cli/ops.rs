use crate::cli::{resolve_for_card_arg, resolve_prompt_args, resolve_root, validate_thread_filter};
use crate::digest::render_digest;
use crate::drivers::{is_cook_worker_env, load_drivers};
use crate::frontier::{compute_next_frontier_for, compute_signoff_queue_for};
use crate::harness::{EditHookEvent, evaluate_hook, write_harness_files};
use crate::merkle::{CardKey, evaluate_workspace};
use crate::model::{
    CardKind, CardPriority, CheckFailureEntry, CheckFailureKind, CheckKind, EpistemicState,
    Lifecycle, is_dead_end_cx_witness_receipt,
};
use crate::referee::{FidelityTarget, PromptRole, compose_fidelity_prompt, compose_prompt};
use crate::runners::{
    BoundCheckOptions, BoundCheckOutcome, SandboxOverride, compile_pdf_with_sandbox,
    execute_bound_check_with_options, run_bound_check_with_options,
};
use crate::workspace::Workspace;
use crate::workspace_ops::render_thread_context;
use anyhow::{Result, anyhow, bail};
use clap::ValueEnum;
use std::io::{Read, Write};
use std::path::PathBuf;

#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum HookEventArg {
    #[value(name = "claude-pre-edit")]
    ClaudePre,
    #[value(name = "claude-pre-bash")]
    ClaudePreBash,
    #[value(name = "claude-post-edit")]
    ClaudePost,
    #[value(name = "agy-post-edit")]
    AgyPost,
}

impl From<HookEventArg> for EditHookEvent {
    fn from(e: HookEventArg) -> Self {
        match e {
            HookEventArg::ClaudePre => EditHookEvent::ClaudePre,
            HookEventArg::ClaudePreBash => EditHookEvent::ClaudePreBash,
            HookEventArg::ClaudePost => EditHookEvent::ClaudePost,
            HookEventArg::AgyPost => EditHookEvent::AgyPost,
        }
    }
}

pub(crate) fn run_next_command(
    cli_root: Option<PathBuf>,
    thread: Option<String>,
    for_card: Option<String>,
    json: bool,
) -> Result<()> {
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    validate_thread_filter(&ws, thread.as_deref())?;
    let for_target: Option<CardKey> = match for_card.as_deref() {
        Some(raw) => Some(resolve_for_card_arg(&ws, thread.as_deref(), raw, false)?),
        None => None,
    };
    let ws_eval = evaluate_workspace(&ws);
    let frontier = compute_next_frontier_for(&ws, &ws_eval, thread.as_deref(), for_target.as_ref());
    let signoff = compute_signoff_queue_for(&ws, &ws_eval, thread.as_deref(), for_target.as_ref());
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&serde_json::json!({
                "frontier": frontier,
                "signoff": signoff,
            }))?
        );
        return Ok(());
    }
    if frontier.is_empty() {
        if let Some(ref tk) = for_target {
            println!(
                "No unblocked active cards need attention in prerequisites of `{}/{}`.",
                tk.thread, tk.card
            );
        } else {
            println!("No unblocked active cards need attention.");
        }
    } else {
        if let Some(ref tk) = for_target {
            println!(
                "== Next unblocked frontier for {}/{} ({} card(s)) ==",
                tk.thread,
                tk.card,
                frontier.len()
            );
        } else {
            println!("== Next unblocked frontier ({} card(s)) ==", frontier.len());
        }
        for (i, item) in frontier.iter().enumerate() {
            let prio = match item.priority {
                CardPriority::High => " [HIGH]",
                CardPriority::Low => " [LOW]",
                CardPriority::Normal => "",
            };
            let unb = if item.unblocks_count > 0 {
                format!(" | unblocks {}", item.unblocks_count)
            } else {
                String::new()
            };
            println!(
                "  {}. [{}]{prio} {}/{} ({}) [{}]{unb}",
                i + 1,
                item.reason.label(),
                item.thread,
                item.card,
                item.title,
                item.label
            );
            println!("     -> {}", item.suggested_action);
        }
    }
    if !signoff.is_empty() {
        println!(
            "\n== Human sign-off queue ({} root card(s)) ==",
            signoff.len()
        );
        for (i, s) in signoff.iter().take(10).enumerate() {
            let tag = if s.has_erratum {
                "source erratum"
            } else if s.is_suspect {
                "suspect source"
            } else if s.is_abstained {
                "referee abstained"
            } else {
                "draft excerpts"
            };
            let detail = if s.is_abstained {
                s.abstain_reason
                    .as_deref()
                    .map(|r| format!("reason: {r}"))
                    .unwrap_or_else(|| "human review required".into())
            } else if s.is_suspect
                && (!s.suspect_excerpts.is_empty() || !s.suspect_spools.is_empty())
            {
                let mut all_refs: Vec<String> = s
                    .suspect_excerpts
                    .iter()
                    .map(|(src, ex)| format!("{src}#{ex}"))
                    .collect();
                all_refs.extend(s.suspect_spools.iter().cloned());
                let total_suspect = all_refs.len();
                let preview: Vec<&str> = all_refs.iter().take(3).map(String::as_str).collect();
                let suffix = if total_suspect > preview.len() {
                    ", …"
                } else {
                    ""
                };
                let kind_lbl = if s.has_erratum { "erratum" } else { "suspect" };
                format!(
                    "{total_suspect} {kind_lbl} ({}{suffix})",
                    preview.join(", ")
                )
            } else {
                let total_ex = s.direct_excerpts.len();
                let refs: Vec<String> = s
                    .direct_excerpts
                    .iter()
                    .take(3)
                    .map(|(src, ex)| format!("{src}#{ex}"))
                    .collect();
                if refs.is_empty() {
                    format!("{} direct", s.direct_count)
                } else {
                    let suffix = if total_ex > refs.len() { ", …" } else { "" };
                    format!("{} direct ({}{suffix})", s.direct_count, refs.join(", "))
                }
            };
            println!(
                "  {}. [{}] {}/{} ({}) | {} · blocks clean verification on {} dependent(s)",
                i + 1,
                tag,
                s.thread,
                s.card,
                s.title,
                detail,
                s.dependent_count
            );
        }
    }
    Ok(())
}

#[derive(Default)]
struct ThreadLintWarnings {
    katex: Vec<String>,
    stale: Vec<String>,
    heading: Vec<String>,
    bare_source: Vec<String>,
}

fn collect_thread_lint_warnings(
    ws: &Workspace,
    slug: &str,
    td: &crate::workspace::ThreadData,
    eval: &crate::merkle::ThreadEvaluation,
    out: &mut ThreadLintWarnings,
) {
    for (cid, st) in &eval.states {
        let is_active = td
            .claims
            .get(cid)
            .is_some_and(|c| c.frontmatter.lifecycle == Lifecycle::Active);
        if is_active {
            if st.check_modified_since_referee {
                out.stale.push(format!(
                    "{slug}/{cid}: bound check script modified since last blind referee pass (re-run referee)"
                ));
            }
            if st.state == EpistemicState::Stale {
                out.stale.push(format!(
                    "{slug}/{cid}: stale ({}; receipts exist on an older revision)",
                    st.label
                ));
            }
        }
    }
    for w in crate::markdown::lint_katex_conventions(&td.conventions) {
        out.katex
            .push(format!("threads/{slug}/conventions.toml: {w}"));
    }
    for (cid, doc) in &td.claims {
        let fm_offset = crate::workspace::card_frontmatter_line_offset(&doc.raw_text);
        if let Some((line_no, msg)) =
            crate::workspace::statement_heading_qualifier_warning(&doc.body)
        {
            out.heading.push(format!(
                "threads/{slug}/cards/{cid}.md:L{}: [statement_heading_qualifier] {msg}",
                line_no + fm_offset
            ));
        }
        if let Some((line_no, msg)) = crate::workspace::notes_subheading_warning(&doc.body) {
            out.heading.push(format!(
                "threads/{slug}/cards/{cid}.md:L{}: [notes_subheading_hashed] {msg}",
                line_no + fm_offset
            ));
        }
        for w in crate::markdown::lint_card_markdown_file(&doc.raw_text) {
            out.katex.push(format!(
                "threads/{slug}/cards/{cid}.md:L{}: [{}] {}",
                w.line, w.code, w.message
            ));
        }
        if doc.frontmatter.lifecycle == Lifecycle::Active
            && doc.frontmatter.kind != CardKind::DeadEnd
        {
            for raw_src in &doc.frontmatter.sources {
                let (src_id, ex_slug) = crate::library::parse_source_ref(raw_src);
                if ex_slug.is_none() && ws.library.index.sources.contains_key(src_id) {
                    out.bare_source.push(format!(
                        "threads/{slug}/cards/{cid}.md: [bare_source_ref] bare source `{src_id}` has no `#<excerpt>` slug (Library verification only tracks pinned excerpts; run `autocrank source add-excerpt {src_id} ...` and link `{src_id}#<slug>`)"
                    ));
                }
            }
        }
    }
    for note in &td.notes {
        if !note.is_manuscript()
            && std::path::Path::new(&note.slug)
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("md"))
        {
            for w in crate::markdown::lint_note_markdown_file(&note.raw_text) {
                out.katex.push(format!(
                    "threads/{slug}/notes/{}:L{}: [{}] {}",
                    note.slug, w.line, w.code, w.message
                ));
            }
        }
    }
}

pub(crate) fn run_check_command(
    cli_root: Option<PathBuf>,
    thread: Option<String>,
    strict_math: bool,
) -> Result<()> {
    let root = resolve_root(cli_root)?;
    let conflict_files = crate::merge::scan_workspace_conflict_markers(&root);
    let mut total_errors = 0usize;
    for cf in &conflict_files {
        if let Some(ref tf) = thread
            && cf.starts_with("threads/")
            && !cf.starts_with(&format!("threads/{tf}/"))
        {
            continue;
        }
        eprintln!("[ERROR] {cf}: unresolved Git conflict markers (`<<<<<<<`)");
        total_errors += 1;
    }
    let ws = Workspace::load(&root)?;
    validate_thread_filter(&ws, thread.as_deref())?;
    let ws_eval = evaluate_workspace(&ws);
    let check_diags: &[String] = match thread.as_deref() {
        Some(tf) => &ws_eval.threads[tf].diagnostics,
        None => &ws_eval.diagnostics,
    };
    for d in check_diags {
        eprintln!("[ERROR] {d}");
        total_errors += 1;
    }
    let (thread_cfg_errors, thread_cfg_warnings) =
        crate::workspace_ops::validate_thread_configs(&ws, thread.as_deref());
    for err in &thread_cfg_errors {
        eprintln!("[ERROR] {err}");
        total_errors += 1;
    }
    if thread.is_none() {
        for err in crate::manuscript::validate_workspace_manuscripts(&root) {
            eprintln!("[ERROR] {err}");
            total_errors += 1;
        }
    }
    for (slug, td) in &ws.threads {
        if let Some(ref tf) = thread
            && tf != slug
        {
            continue;
        }
        if td.config.status != crate::model::ThreadStatus::Settled {
            continue;
        }
        let te = &ws_eval.threads[slug];
        for (cid, doc) in &td.claims {
            if doc.frontmatter.lifecycle != crate::model::Lifecycle::Active
                || doc.frontmatter.kind == crate::model::CardKind::DeadEnd
            {
                continue;
            }
            let st = &te.states[cid];
            if st.state == crate::model::EpistemicState::Falsified || st.has_failed_check {
                eprintln!(
                    "[ERROR] settled thread `{slug}` contains falsified/failing card `{slug}/{cid}` (reopen thread or fix failure)"
                );
                total_errors += 1;
            } else if st.has_suspect_taint() {
                eprintln!(
                    "[ERROR] settled thread `{slug}` contains card `{slug}/{cid}` with suspect source taint"
                );
                total_errors += 1;
            }
        }
    }
    let mut lint = ThreadLintWarnings::default();

    if thread.is_none() {
        for w in crate::markdown::lint_katex_conventions(&ws.conventions) {
            lint.katex.push(format!("conventions.toml: {w}"));
        }
    }
    for w in crate::workspace_ops::lint_workspace_expanded_conventions(&ws, thread.as_deref()) {
        lint.katex.push(w);
    }

    for (slug, td) in &ws.threads {
        if let Some(ref tf) = thread
            && tf != slug
        {
            continue;
        }
        collect_thread_lint_warnings(&ws, slug, td, &ws_eval.threads[slug], &mut lint);
    }

    let lean_advisories: Vec<_> = crate::lean::collect_workspace_lean_advisories(&ws)
        .into_iter()
        .filter(|adv| {
            thread
                .as_deref()
                .is_none_or(|tf| adv.card.starts_with(&format!("{tf}/")))
        })
        .collect();
    let thread_cited_sources: Option<std::collections::BTreeSet<&str>> =
        thread.as_deref().map(|tf| {
            let mut sids = std::collections::BTreeSet::new();
            if let Some(td) = ws.threads.get(tf) {
                for card in td.claims.values() {
                    for raw_src in &card.frontmatter.sources {
                        sids.insert(crate::library::parse_source_ref(raw_src).0);
                    }
                    if let Some(ref ae) = card.frontmatter.audited_excerpt {
                        sids.insert(crate::library::parse_source_ref(ae).0);
                    }
                }
            }
            sids
        });
    let mut source_flag_warnings: Vec<String> = Vec::new();
    for (sid, src) in &ws.library.index.sources {
        if let Some(ref cited) = thread_cited_sources
            && !cited.contains(sid.as_str())
        {
            continue;
        }
        for flag in &src.scan_flags {
            source_flag_warnings.push(format!("library/{sid}: {flag}"));
        }
    }
    let defaults_warnings = crate::workspace_ops::collect_workspace_defaults_warnings(
        &ws,
        thread.as_deref(),
        thread_cited_sources.as_ref(),
    );
    for w in &lint.katex {
        eprintln!("[WARN] {w}");
    }
    for w in &defaults_warnings {
        eprintln!("[WARN] {w}");
    }
    for w in &lint.heading {
        eprintln!("[WARN] {w}");
    }
    for w in &lint.stale {
        eprintln!("[WARN] {w}");
    }
    for adv in &lean_advisories {
        eprintln!("[WARN] {}: [{}] {}", adv.card, adv.code, adv.message);
    }
    for w in &source_flag_warnings {
        eprintln!("[WARN] {w}");
    }
    for w in &lint.bare_source {
        eprintln!("[WARN] {w}");
    }
    for w in &thread_cfg_warnings {
        eprintln!("[WARN] {w}");
    }

    if total_errors > 0 {
        bail!("check failed with {total_errors} structural error(s)");
    }
    if strict_math && !lint.katex.is_empty() {
        bail!(
            "check failed with {} KaTeX lint warning(s) (`--strict-math`)",
            lint.katex.len()
        );
    }
    let total_warnings = lint.katex.len()
        + defaults_warnings.len()
        + lint.heading.len()
        + lint.stale.len()
        + lean_advisories.len()
        + source_flag_warnings.len()
        + lint.bare_source.len()
        + thread_cfg_warnings.len();
    if total_warnings > 0 {
        println!(
            "OK: all threads, schemas, references, and DAG checks passed ({total_warnings} warning(s))."
        );
    } else {
        println!("OK: all threads, schemas, references, and DAG checks passed.");
    }
    Ok(())
}

fn format_flags_compact(taints: &[String], max_shown: usize) -> String {
    if taints.len() <= max_shown {
        return taints.join("; ");
    }
    let head = taints[..max_shown].join("; ");
    format!("{head} (+{} more)", taints.len() - max_shown)
}

pub(crate) fn run_status_command(
    cli_root: Option<PathBuf>,
    thread: Option<String>,
    json: bool,
) -> Result<()> {
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    validate_thread_filter(&ws, thread.as_deref())?;
    let ws_eval = evaluate_workspace(&ws);
    if json {
        let mut out: std::collections::BTreeMap<
            &str,
            &std::collections::BTreeMap<String, crate::model::DerivedClaimState>,
        > = std::collections::BTreeMap::new();
        for slug in ws.threads.keys() {
            if let Some(ref tf) = thread
                && tf != slug
            {
                continue;
            }
            out.insert(slug.as_str(), &ws_eval.threads[slug].states);
        }
        let stdout = std::io::stdout();
        let mut writer = std::io::BufWriter::new(stdout.lock());
        serde_json::to_writer_pretty(&mut writer, &out)?;
        writeln!(&mut writer)?;
        writer.flush()?;
        return Ok(());
    }
    for (slug, td) in &ws.threads {
        if let Some(ref tf) = thread
            && tf != slug
        {
            continue;
        }
        let eval = &ws_eval.threads[slug];
        let status_tag = td.config.status.tag_suffix();
        println!("== Thread: {slug} ({}){status_tag} ==", td.config.mode);
        let name_col_w = td
            .claims
            .iter()
            .map(|(cid, doc)| {
                let klen = doc
                    .frontmatter
                    .kind
                    .short_badge()
                    .map_or(0, |b| b.len() + 3);
                klen + cid.len()
            })
            .max()
            .unwrap_or(24)
            .clamp(24, 48);
        for (cid, doc) in &td.claims {
            let st = &eval.states[cid];
            let kind_tag = doc
                .frontmatter
                .kind
                .short_badge()
                .map(|b| format!("[{b}] "))
                .unwrap_or_default();
            let mut extras = Vec::new();
            if st.statement_lock_broken {
                extras.push("LOCK BROKEN".to_string());
            } else if st.statement_locked {
                extras.push("LOCKED".to_string());
            }
            if st.check_modified_since_referee {
                extras.push("CHECK MODIFIED".to_string());
            }
            if !st.taints.is_empty() {
                extras.push(format!("FLAGS: {}", format_flags_compact(&st.taints, 6)));
            }
            let tail = if extras.is_empty() {
                "clean".to_string()
            } else {
                extras.join(" | ")
            };
            println!(
                "  {:<width$} {:<26} {}  [{}]  {}",
                format!("{kind_tag}{cid}"),
                st.label,
                st.short_hash,
                doc.frontmatter.lifecycle,
                tail,
                width = name_col_w
            );
        }
    }
    Ok(())
}

fn parse_sandbox_flag(raw: Option<&str>) -> Result<SandboxOverride> {
    match raw {
        None => Ok(SandboxOverride::Default),
        Some(v) => SandboxOverride::parse(v).ok_or_else(|| {
            anyhow!("invalid `--sandbox {v}` (expected `strict`, `network`, or `off`)")
        }),
    }
}

fn check_status_tag(card_kind: CardKind, rec: &crate::model::CheckReceipt) -> &'static str {
    if is_dead_end_cx_witness_receipt(card_kind, rec) {
        "CX WITNESS"
    } else if card_kind == CardKind::DeadEnd && rec.kind == CheckKind::Falsification && rec.passed {
        "NO CX"
    } else if rec.passed {
        "PASS"
    } else if rec.is_runner_error() {
        "ERROR"
    } else {
        "FAIL"
    }
}

pub(crate) async fn run_check_script_command(
    cli_root: Option<PathBuf>,
    thread: String,
    claim: String,
    check: Option<String>,
    sandbox: Option<String>,
) -> Result<()> {
    let sandbox_override = parse_sandbox_flag(sandbox.as_deref())?;
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    let td = ws
        .threads
        .get(&thread)
        .ok_or_else(|| anyhow!("unknown thread `{thread}`"))?;
    let doc = td
        .claims
        .get(&claim)
        .ok_or_else(|| anyhow!("unknown claim `{thread}/{claim}`"))?;
    let ids: Vec<String> = match check {
        Some(c) => vec![c],
        None => doc
            .frontmatter
            .checks
            .iter()
            .map(|c| c.id.clone())
            .collect(),
    };
    if ids.is_empty() {
        bail!("no checks declared on `{thread}/{claim}`");
    }
    let cook_worker = is_cook_worker_env();
    let mut any_failed = false;
    for cid in ids {
        let prev_failing = if cook_worker {
            None
        } else {
            ws.load_evidence_strict(&thread, &claim)?.and_then(|ev| {
                ev.checks
                    .get(&cid)
                    .filter(|p| {
                        !p.passed && !is_dead_end_cx_witness_receipt(doc.frontmatter.kind, p)
                    })
                    .cloned()
            })
        };
        let check_opts = BoundCheckOptions {
            cook_worker,
            sandbox_override,
            ..BoundCheckOptions::default()
        };
        let outcome = if cook_worker {
            execute_bound_check_with_options(&ws, &thread, &claim, &cid, check_opts).await?
        } else {
            run_bound_check_with_options(&ws, &thread, &claim, &cid, check_opts, None).await?
        };
        let rec = match outcome {
            BoundCheckOutcome::Completed(rec) => *rec,
            BoundCheckOutcome::Cancelled => bail!("bound check `{cid}` cancelled"),
            BoundCheckOutcome::TimedOut(dur) => {
                bail!("bound check `{cid}` timed out after {}s", dur.as_secs())
            }
        };
        let is_dead_cx = is_dead_end_cx_witness_receipt(doc.frontmatter.kind, &rec);
        let is_runner_err = rec.is_runner_error();
        let tag = check_status_tag(doc.frontmatter.kind, &rec);
        println!(
            "[{tag}] {} ({}) exit={} {}ms hash={}{}",
            rec.check_id,
            rec.kind.label(),
            rec.exit_code,
            rec.duration_ms,
            &rec.claim_hash[..7.min(rec.claim_hash.len())],
            if cook_worker {
                " [dry-run: worker mode; harness records .evidence/ after exit]"
            } else {
                ""
            }
        );
        if let Some(ref prev) = prev_failing {
            let prev_e = CheckFailureEntry::from_receipt(prev, None, None);
            let cur_e = CheckFailureEntry::from_receipt(&rec, None, None);
            if rec.passed || !prev_e.same_failure_payload(&cur_e) {
                println!(
                    "  (preserved prior failing receipt for `{}` in .evidence/ check_failure_history)",
                    rec.check_id
                );
            }
        }
        if let Some(ref ax) = rec.lean_axioms {
            println!("  Lean axioms: {ax:?}");
        }
        if let Some(ref sig) = rec.lean_signature {
            println!("  Lean type:   {sig}");
        }
        if !rec.passed && !is_dead_cx {
            any_failed = true;
            if !rec.stderr_tail.trim().is_empty() {
                eprintln!("{}", rec.stderr_tail.trim());
            }
            if !cook_worker
                && rec.kind == CheckKind::Falsification
                && rec.effective_failure_kind() == Some(CheckFailureKind::Counterexample)
            {
                println!(
                    "  Hint: counterexample saved in .evidence/ check_failure_history; to prune this approach, run: autocrank new-card {thread} \"<title>\" --kind dead_end --target {claim}"
                );
            } else if is_runner_err {
                println!(
                    "  Hint: check exited with a script/runner error (not counted as a counterexample or Falsified state)."
                );
            }
        }
    }
    if any_failed {
        bail!("one or more checks failed");
    }
    Ok(())
}

pub(crate) async fn run_compile_pdf_command(
    cli_root: Option<PathBuf>,
    thread: String,
    source: String,
    sandbox: Option<String>,
) -> Result<()> {
    let sandbox_override = parse_sandbox_flag(sandbox.as_deref())?;
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    let (pdf, _) = compile_pdf_with_sandbox(&ws, &thread, &source, sandbox_override, None).await?;
    println!("Compiled PDF: {}", pdf.display());
    Ok(())
}

pub(crate) fn run_verify_command(
    cli_root: Option<PathBuf>,
    thread: String,
    claim: String,
    note: String,
    waive_gap: bool,
) -> Result<()> {
    crate::cli::require_human_tty("verify")?;
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    let out = crate::workspace_ops::record_human_signoff(&ws, &thread, &claim, &note, waive_gap)
        .map_err(|e| anyhow!("{e}"))?;
    let by_suffix = out
        .signed_by
        .as_deref()
        .map(|s| format!(" by {s}"))
        .unwrap_or_default();
    let waived_suffix = if out.waived_gap {
        " (waived referee gap)"
    } else {
        ""
    };
    println!(
        "Recorded human sign-off on `{thread}/{claim}` (hash {}){by_suffix}{waived_suffix}",
        out.short_hash
    );
    Ok(())
}

enum CliPromptRole {
    Card(PromptRole),
    ManuscriptFidelity,
    ManuscriptProof,
}

impl CliPromptRole {
    fn parse(raw: &str) -> Result<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "context" => Ok(Self::Card(PromptRole::Context)),
            "scout" => Ok(Self::Card(PromptRole::Scout)),
            "falsify" => Ok(Self::Card(PromptRole::Falsify)),
            "develop" => Ok(Self::Card(PromptRole::Develop)),
            "fix" | "fixer" => Ok(Self::Card(PromptRole::Fix)),
            "referee" => Ok(Self::Card(PromptRole::Referee)),
            "triage-s1" => Ok(Self::Card(PromptRole::TriageS1)),
            "fidelity" => Ok(Self::Card(PromptRole::Fidelity)),
            "manuscript-fidelity" => Ok(Self::ManuscriptFidelity),
            "manuscript-proof" => Ok(Self::ManuscriptProof),
            _ => bail!(
                "unknown role `{raw}` (expected context | scout | falsify | develop | fix | referee | triage-s1 | fidelity | manuscript-fidelity | manuscript-proof)"
            ),
        }
    }
}

fn split_thread_card_shorthand<'a>(
    ws: &Workspace,
    thread: &'a str,
    claim: Option<&'a str>,
) -> (&'a str, Option<&'a str>) {
    if claim.is_none()
        && !ws.threads.contains_key(thread)
        && let Some((t_part, c_part)) = thread.split_once('/')
    {
        return (t_part, Some(c_part));
    }
    (thread, claim)
}

pub(crate) fn run_prompt_command(
    cli_root: Option<PathBuf>,
    role_flag: Option<String>,
    args: &[String],
    against: Option<String>,
    against_excerpt: bool,
) -> Result<()> {
    let (role, thread, claim) = resolve_prompt_args(role_flag, args)?;
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    match CliPromptRole::parse(&role)? {
        CliPromptRole::ManuscriptFidelity | CliPromptRole::ManuscriptProof => {
            if against.is_some() || against_excerpt {
                bail!(
                    "`--against` and `--against-excerpt` are only supported with role `fidelity`"
                );
            }
            let role_lbl = role.trim().to_ascii_lowercase();
            let slot = claim.as_deref().ok_or_else(|| {
                anyhow!("role `{role_lbl}` requires both `<manuscript-slug>` and `<slot-id>`")
            })?;
            let ws_eval = evaluate_workspace(&ws);
            let insp = crate::manuscript::inspect_manuscript(&ws, &ws_eval, &thread)?;
            let (_, prompt, _) = if role_lbl == "manuscript-fidelity" {
                crate::manuscript::compose_slot_fidelity_prompt(&ws, &ws_eval, &insp, slot)?
            } else {
                crate::manuscript::compose_slot_proof_prompt(&ws, &ws_eval, &insp, slot)?
            };
            print!("{prompt}");
        }
        CliPromptRole::Card(r) => {
            let (resolved_thread, resolved_claim) =
                split_thread_card_shorthand(&ws, &thread, claim.as_deref());
            if r != PromptRole::Fidelity && (against.is_some() || against_excerpt) {
                bail!(
                    "`--against` and `--against-excerpt` are only supported with role `fidelity`"
                );
            }
            if r == PromptRole::Fidelity {
                let cid = resolved_claim
                    .ok_or_else(|| anyhow!("role `fidelity` requires a `<claim>` card slug"))?;
                let target = if against_excerpt {
                    FidelityTarget::Excerpt
                } else if let Some(ref_str) = against {
                    FidelityTarget::GitRef(ref_str)
                } else {
                    FidelityTarget::Auto
                };
                let (prompt, _) = compose_fidelity_prompt(&ws, resolved_thread, cid, &target, 50)?;
                print!("{prompt}");
            } else {
                print!(
                    "{}",
                    compose_prompt(&ws, resolved_thread, resolved_claim, r)?
                );
            }
        }
    }
    Ok(())
}

pub(crate) fn run_context_command(
    cli_root: Option<PathBuf>,
    thread: Option<String>,
    claim: Option<String>,
) -> Result<()> {
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    match thread {
        None => print!("{}", crate::workspace_ops::render_workspace_context(&ws)),
        Some(t) => {
            let (resolved_t, resolved_c) = split_thread_card_shorthand(&ws, &t, claim.as_deref());
            print!("{}", render_thread_context(&ws, resolved_t, resolved_c)?);
        }
    }
    Ok(())
}

pub(crate) fn run_digest_command(cli_root: Option<PathBuf>, thread: Option<String>) -> Result<()> {
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    validate_thread_filter(&ws, thread.as_deref())?;
    print!("{}", render_digest(&ws, thread.as_deref()));
    Ok(())
}

pub(crate) fn run_export_command(
    cli_root: Option<PathBuf>,
    out: Option<PathBuf>,
    export_opts: crate::export::ExportOptions,
    gerby: Option<PathBuf>,
    manuscript: Option<String>,
    verified_only: bool,
) -> Result<()> {
    let root = resolve_root(cli_root)?;
    if let Some(gerby_dir) = gerby {
        let ws = Workspace::load(&root)?;
        let ws_eval = evaluate_workspace(&ws);
        let stats = if let Some(slug) = manuscript.as_deref() {
            crate::manuscript::export_manuscript_to_gerby_with_backing(
                &ws,
                &ws_eval,
                slug,
                &gerby_dir,
                verified_only,
                false,
            )?
        } else {
            crate::manuscript::export_workspace_to_gerby(&ws, &ws_eval, &gerby_dir, verified_only)?
        };
        println!(
            "Exported Gerby fileset to {} ({} chapter(s), {} card(s), {} tag(s) total / {} newly minted, {} BibTeX entry(ies){}).",
            stats.out_dir.display(),
            stats.chapters,
            stats.cards_exported,
            stats.total_tags,
            stats.newly_minted_tags,
            stats.bib_entries,
            if stats.cards_skipped_unverified > 0 {
                format!(", {} unverified skipped", stats.cards_skipped_unverified)
            } else {
                String::new()
            }
        );
        return Ok(());
    }
    let out = out.ok_or_else(|| anyhow!("either --out or --gerby must be provided"))?;
    let stats = crate::export::export_static_site_with_opts(&root, &out, export_opts)?;
    println!(
        "Exported static bundle to {} ({} page(s), {} asset(s), {} PDF(s))",
        out.display(),
        stats.pages,
        stats.assets,
        stats.pdfs
    );
    Ok(())
}

pub(crate) fn run_setup_harness_command(cli_root: Option<PathBuf>, force: bool) -> Result<()> {
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    let rep = write_harness_files(&root, &ws.config.name, force)?;
    for p in &rep.written {
        let rel = p.strip_prefix(&root).unwrap_or(p);
        println!("Wrote {}", rel.display());
    }
    for p in &rep.skipped {
        let rel = p.strip_prefix(&root).unwrap_or(p);
        println!(
            "Skipped {} (exists; pass --force to overwrite)",
            rel.display()
        );
    }
    println!(
        "Harness pack ready ({} written, {} skipped).",
        rep.written.len(),
        rep.skipped.len()
    );
    Ok(())
}

/// Evaluates an agent hook event from stdin, prints its output, and returns the exit code
/// for `main()` to forward.
pub(crate) fn run_hook_command(event: HookEventArg) -> i32 {
    let mut buf = String::new();
    let _ = std::io::stdin().read_to_string(&mut buf);
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let out = evaluate_hook(event.into(), &buf, &cwd);
    if !out.stdout.is_empty() {
        print!("{}", out.stdout);
    }
    if !out.stderr.is_empty() {
        eprint!("{}", out.stderr);
    }
    out.exit_code
}

pub(crate) fn run_stats_command(
    cli_root: Option<PathBuf>,
    thread: Option<String>,
    json: bool,
) -> Result<()> {
    let root = resolve_root(cli_root)?;
    let entries = crate::ledger::load_run_ledger(&root, thread.as_deref());
    let summary = crate::ledger::summarize_ledger(&entries);
    if json {
        println!("{}", serde_json::to_string_pretty(&summary)?);
    } else {
        print!(
            "{}",
            crate::ledger::render_stats_table(&summary, thread.as_deref())
        );
    }
    Ok(())
}

pub(crate) fn run_audit_command(
    cli_root: Option<PathBuf>,
    thread: Option<String>,
    thread_flag: Option<String>,
    json: bool,
    strict: bool,
    all_affected: bool,
) -> Result<()> {
    let root = resolve_root(cli_root)?;
    let ws = Workspace::load(&root)?;
    let ws_eval = evaluate_workspace(&ws);
    let drivers = load_drivers(&ws.root)?;
    let thread_filter = thread.or(thread_flag);
    let cap = (!all_affected).then_some(crate::audit::DEFAULT_AUDIT_AFFECTED_CAP);
    let report = crate::audit::build_audit_report_with_affected_cap(
        &ws,
        &ws_eval,
        &drivers,
        thread_filter.as_deref(),
        cap,
    )?;
    if json {
        let stdout = std::io::stdout();
        let mut writer = std::io::BufWriter::new(stdout.lock());
        serde_json::to_writer_pretty(&mut writer, &report)?;
        writeln!(&mut writer)?;
        writer.flush()?;
    } else {
        print!("{}", crate::audit::render_audit_markdown(&report));
    }
    if strict && report.strict_failed {
        bail!(
            "audit --strict failed: {} structural/integrity error(s) and {} open claim blocker(s)",
            report.integrity_errors.len(),
            report.open_blockers.len()
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::library::{ManualSourceOpts, add_reference_source, create_excerpt};
    use crate::model::{CardKind, ExcerptStatus, SourceKind, VerificationMode};
    use crate::workspace::{create_card, init_workspace};

    #[test]
    fn check_lint_warns_on_bare_registered_source_ref_but_not_pinned_excerpt() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "bare-src", "t1", VerificationMode::Informal).unwrap();
        add_reference_source(
            root,
            &ManualSourceOpts {
                id: Some("knuth"),
                kind: SourceKind::Book,
                citation: "D. Knuth, TAOCP",
                doi: None,
                url: None,
                identifier: None,
                ref_note: None,
                bibtex: None,
                unrefereed: false,
                transcript: None,
            },
        )
        .unwrap();
        let (ex_slug, _) =
            create_excerpt(root, "knuth", "Theorem 1", None, None, ExcerptStatus::Draft).unwrap();

        create_card(root, "t1", "c-bare", "Bare citation", CardKind::Claim).unwrap();
        create_card(root, "t1", "c-pin", "Pinned citation", CardKind::Claim).unwrap();
        create_card(root, "t1", "c-dead", "Dead end bare", CardKind::DeadEnd).unwrap();
        crate::workspace::update_claim_link(
            root,
            "t1",
            "c-bare",
            crate::workspace::CardLinkField::Sources,
            "knuth",
            true,
        )
        .unwrap();
        crate::workspace::update_claim_link(
            root,
            "t1",
            "c-pin",
            crate::workspace::CardLinkField::Sources,
            &format!("knuth#{ex_slug}"),
            true,
        )
        .unwrap();
        crate::workspace::update_claim_link(
            root,
            "t1",
            "c-dead",
            crate::workspace::CardLinkField::Sources,
            "knuth",
            true,
        )
        .unwrap();

        let ws = Workspace::load(root).unwrap();
        let ws_eval = evaluate_workspace(&ws);
        let mut lint = ThreadLintWarnings::default();
        collect_thread_lint_warnings(
            &ws,
            "t1",
            &ws.threads["t1"],
            &ws_eval.threads["t1"],
            &mut lint,
        );
        assert_eq!(
            lint.bare_source.len(),
            1,
            "expected exactly 1 bare_source_ref warning: {:?}",
            lint.bare_source
        );
        assert!(lint.bare_source[0].contains("[bare_source_ref]"));
        assert!(lint.bare_source[0].contains("c-bare.md"));
        assert!(lint.bare_source[0].contains("`knuth`"));
    }
}
