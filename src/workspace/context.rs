use super::{FenceState, ThreadData, Workspace, resolve_claim_ref, safe_join, split_body_sections};
use crate::merkle::{ThreadEvaluation, WorkspaceEvaluation};
use crate::model::*;
use anyhow::{Result, anyhow};
use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

fn slice_context_tail(raw: &str, max_lines: usize, max_bytes: usize) -> String {
    let trimmed = raw.trim();
    let lines: Vec<&str> = trimmed.lines().collect();
    let tail_lines = if lines.len() > max_lines {
        lines[lines.len() - max_lines..].join("\n")
    } else {
        trimmed.to_string()
    };
    if tail_lines.len() <= max_bytes {
        tail_lines
    } else {
        let mut start = tail_lines.len() - max_bytes;
        while start < tail_lines.len() && !tail_lines.is_char_boundary(start) {
            start += 1;
        }
        format!("...{}", &tail_lines[start..])
    }
}

fn render_card_checks_context(
    td: &ThreadData,
    cid: &str,
    doc: &ClaimDoc,
    st: &DerivedClaimState,
    out: &mut String,
) {
    let ev_opt = td.evidence.get(cid);
    let mut shown_failing_receipts: Vec<&CheckReceipt> = Vec::new();

    if !doc.frontmatter.checks.is_empty() {
        out.push_str("\n### Bound Checks\n");
        for spec in &doc.frontmatter.checks {
            let rec_opt = ev_opt.and_then(|e| e.checks.get(&spec.id));
            match rec_opt {
                None => {
                    out.push_str(&format!(
                        "- `{}` ({}, `{}`) — UNRUN\n",
                        spec.id,
                        spec.kind.label(),
                        spec.path
                    ));
                }
                Some(rec) => {
                    let current =
                        crate::merkle::is_check_receipt_current_for_state(td, spec, rec, st);
                    let status = if !current {
                        if rec.passed {
                            "STALE (last run passed)"
                        } else {
                            "STALE (last run FAILED)"
                        }
                    } else if rec.passed {
                        "PASS"
                    } else {
                        "FAIL"
                    };
                    out.push_str(&format!(
                        "- `{}` ({}, `{}`) — {status} (exit {})\n",
                        spec.id,
                        spec.kind.label(),
                        spec.path,
                        rec.exit_code
                    ));
                    if let Some(ref sig) = rec.lean_signature {
                        out.push_str(&format!("  signature: `{sig}`\n"));
                    }
                    if let Some(ref axioms) = rec.lean_axioms {
                        let ax_disp = if axioms.is_empty() {
                            "none".to_string()
                        } else {
                            axioms.join(", ")
                        };
                        out.push_str(&format!("  axioms: {ax_disp}\n"));
                    }
                    if !rec.passed {
                        shown_failing_receipts.push(rec);
                        if !rec.stderr_tail.trim().is_empty() {
                            let t = slice_context_tail(&rec.stderr_tail, 15, 800)
                                .replace('\n', "\n    ");
                            out.push_str(&format!("  stderr_tail:\n    {t}\n"));
                        }
                        if !rec.stdout_tail.trim().is_empty() {
                            let t = slice_context_tail(&rec.stdout_tail, 15, 800)
                                .replace('\n', "\n    ");
                            out.push_str(&format!("  stdout_tail:\n    {t}\n"));
                        }
                    }
                }
            }
        }
    }

    if let Some(ev) = ev_opt {
        let prior_failures: Vec<&CheckFailureEntry> = ev
            .check_failure_history
            .iter()
            .rev()
            .filter(|entry| {
                !shown_failing_receipts
                    .iter()
                    .any(|r| entry.matches_receipt(r))
            })
            .collect();
        if !prior_failures.is_empty() {
            out.push_str(&format!(
                "\n#### Prior Check Failures ({})\n",
                prior_failures.len()
            ));
            for entry in prior_failures.iter().take(5) {
                let stmt_lbl = match entry.statement_hash.as_deref() {
                    Some(s) if s == st.statement_hash => "current stmt".to_string(),
                    Some(s) => {
                        let short: String = s.chars().take(7).collect();
                        format!("prior stmt {short}")
                    }
                    None => "stmt unknown".to_string(),
                };
                let git_lbl = entry
                    .git_sha
                    .as_deref()
                    .map(|g| {
                        let short: String = g.chars().take(7).collect();
                        format!(", git {short}")
                    })
                    .unwrap_or_default();
                out.push_str(&format!(
                    "- `{}` ({}, exit {}, {}, {}{})\n",
                    entry.check_id,
                    entry.kind.label(),
                    entry.exit_code,
                    entry.ran_at.format("%Y-%m-%d %H:%M UTC"),
                    stmt_lbl,
                    git_lbl
                ));
                if let Some(ref axioms) = entry.lean_axioms {
                    let ax_disp = if axioms.is_empty() {
                        "none".to_string()
                    } else {
                        axioms.join(", ")
                    };
                    out.push_str(&format!("  axioms: {ax_disp}\n"));
                }
                if let Some(combined) =
                    format_check_output_tails(&entry.stdout_tail, &entry.stderr_tail)
                {
                    let t = slice_context_tail(&combined, 10, 500).replace('\n', "\n    ");
                    out.push_str(&format!("  output:\n    {t}\n"));
                }
            }
            if prior_failures.len() > 5 {
                out.push_str(&format!(
                    "- ... and {} earlier failure(s) preserved in `.evidence/`\n",
                    prior_failures.len() - 5
                ));
            }
        }
    }
}

fn render_card_links_and_doubts_context(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    td: &ThreadData,
    cid: &str,
    doc: &ClaimDoc,
    out: &mut String,
) {
    let thread_slug = td.slug.as_str();
    if !doc.frontmatter.deps.is_empty() {
        const MAX_TRANSITIVE_CONTEXT_CARDS: usize = 32;
        let mut visited: BTreeSet<(String, String)> = BTreeSet::new();
        visited.insert((thread_slug.to_string(), cid.to_string()));
        let mut queue: std::collections::VecDeque<(String, String, usize)> =
            std::collections::VecDeque::new();
        let mut cone_entries: Vec<(String, String, usize)> = Vec::new();

        for d in &doc.frontmatter.deps {
            let (dt, dc_id) = crate::merkle::parse_card_ref(thread_slug, d);
            let key = (dt.to_string(), dc_id.to_string());
            if visited.insert(key.clone()) {
                queue.push_back((key.0, key.1, 1));
            }
        }
        while let Some((ct, cc, depth)) = queue.pop_front() {
            cone_entries.push((ct.clone(), cc.clone(), depth));
            if let Some(dc) = ws.card(&ct, &cc) {
                for raw_dep in &dc.frontmatter.deps {
                    let (dt, dc_id) = crate::merkle::parse_card_ref(&ct, raw_dep);
                    let key = (dt.to_string(), dc_id.to_string());
                    if visited.insert(key.clone()) {
                        queue.push_back((key.0, key.1, depth + 1));
                    }
                }
            }
        }

        out.push_str("\n### Upstream Cone (transitive)\n");
        let total_cone = cone_entries.len();
        for (dt, dc_id, depth) in cone_entries.into_iter().take(MAX_TRANSITIVE_CONTEXT_CARDS) {
            let label_id = if dt == thread_slug {
                dc_id.clone()
            } else {
                format!("{dt}/{dc_id}")
            };
            let depth_tag = if depth == 1 {
                "direct".to_string()
            } else {
                format!("depth {depth}")
            };
            let cap = if depth == 1 { 200 } else { 120 };
            if let (Some(dc), Some(dst)) = (ws.card(&dt, &dc_id), ws_eval.card(&dt, &dc_id)) {
                let st_one = dc.statement_section.replace('\n', " ");
                out.push_str(&format!(
                    "- `{label_id}` [{}, {depth_tag}, {}]: {} — {}\n",
                    dst.label,
                    dst.short_hash,
                    dc.frontmatter.title,
                    st_one.chars().take(cap).collect::<String>()
                ));
            } else {
                out.push_str(&format!("- `{label_id}` [MISSING, {depth_tag}]\n"));
            }
        }
        if total_cone > MAX_TRANSITIVE_CONTEXT_CARDS {
            out.push_str(&format!(
                "- … +{} more transitive upstream card(s)\n",
                total_cone - MAX_TRANSITIVE_CONTEXT_CARDS
            ));
        }
    }

    if !doc.frontmatter.sources.is_empty() {
        out.push_str("\n### Cited Sources & Excerpts\n");
        for raw_ref in &doc.frontmatter.sources {
            let (sid, ex_opt) = crate::library::parse_source_ref(raw_ref);
            if let Some(ex) = ex_opt {
                if let Some(ed) = ws.library.excerpts.get(sid).and_then(|m| m.get(ex)) {
                    let status_tag = ws.library.effective_excerpt_status(sid, ex).prompt_tag();
                    let suspect_tag = if ed.frontmatter.suspect {
                        " | SUSPECT"
                    } else {
                        ""
                    };
                    out.push_str(&format!(
                        "- `{raw_ref}` [{status_tag}{suspect_tag}] — {}:\n  {}\n",
                        ed.frontmatter.title,
                        ed.verbatim_body.trim().replace('\n', "\n  ")
                    ));
                    if !ed.notes_section.trim().is_empty() {
                        out.push_str(&format!(
                            "  Notes (unhashed): {}\n",
                            ed.notes_section.trim().replace('\n', "\n  ")
                        ));
                    }
                } else {
                    out.push_str(&format!("- `{raw_ref}` [MISSING EXCERPT]\n"));
                }
            } else if let Some(resolved) = ws.resolve_source(thread_slug, sid) {
                out.push_str(&format!(
                    "- `{sid}` [{}]: {}\n",
                    resolved.provenance().label(),
                    resolved.citation()
                ));
            } else {
                out.push_str(&format!("- `{raw_ref}` [UNDEFINED]\n"));
            }
        }
    }

    if !doc.frontmatter.conventions.is_empty() {
        out.push_str("\n### Conventions Used\n");
        for k in &doc.frontmatter.conventions {
            if let Some((cv, is_shared)) = ws.resolve_convention(thread_slug, k) {
                let scope = if is_shared { " [shared]" } else { "" };
                let src = cv
                    .source_notation
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| format!(" [source: {}]", s.trim()))
                    .unwrap_or_default();
                out.push_str(&format!(
                    "- `{k}` ({}): {}{scope}{src}\n",
                    cv.symbol, cv.definition
                ));
            } else {
                out.push_str(&format!("- `{k}` [UNDEFINED]\n"));
            }
        }
    }

    let mut downstream: Vec<String> = Vec::new();
    for (ot_slug, otd) in &ws.threads {
        for (oid, other) in &otd.claims {
            if other
                .frontmatter
                .deps
                .iter()
                .any(|x| crate::merkle::parse_card_ref(ot_slug, x) == (thread_slug, cid))
            {
                if ot_slug == thread_slug {
                    downstream.push(oid.clone());
                } else {
                    downstream.push(format!("{ot_slug}/{oid}"));
                }
            }
        }
    }
    if !downstream.is_empty() {
        out.push_str(&format!(
            "\n### Used By (staled on edit)\n- {}\n",
            downstream.join(", ")
        ));
    }

    let rel_routes: Vec<_> = td
        .routes
        .routes
        .iter()
        .filter(|(_, r)| r.claims.iter().any(|c| c == cid))
        .collect();
    if !rel_routes.is_empty() {
        out.push_str("\n### Linked Routes & Dead Ends\n");
        for (rid, r) in rel_routes {
            out.push_str(&format!("- `{rid}` [{}] {}", r.status.label(), r.title));
            if !r.obstacle.trim().is_empty() {
                out.push_str(&format!(" | obstacle: {}", r.obstacle.trim()));
            }
            out.push('\n');
        }
    }

    let mut card_cited_sources: BTreeSet<String> = BTreeSet::new();
    for raw_ref in &doc.frontmatter.sources {
        let (sid, _) = crate::library::parse_source_ref(raw_ref);
        card_cited_sources.insert(sid.to_string());
    }
    if let Some(ae) = doc.frontmatter.audited_excerpt.as_deref() {
        let (sid, _) = crate::library::parse_source_ref(ae);
        card_cited_sources.insert(sid.to_string());
    }
    let mut tr_doubts: Vec<String> = Vec::new();
    let mut seen_tr_doubts: BTreeSet<String> = BTreeSet::new();
    for sid in &card_cited_sources {
        if let Some(src) = ws.library.index.sources.get(sid)
            && let Some(tr_txt) = read_tracked_transcript_for_questions(&ws.root, sid, src)
        {
            for q in extract_open_questions_from_markdown(&tr_txt) {
                let line = format!("- `transcript:{sid}`: {q}");
                if seen_tr_doubts.insert(line.clone()) {
                    tr_doubts.push(line);
                }
            }
        }
    }
    if !tr_doubts.is_empty() {
        out.push_str("\n### Open Transcript Doubts\n");
        for line in tr_doubts.iter().take(20) {
            out.push_str(&format!("{line}\n"));
        }
        if tr_doubts.len() > 20 {
            out.push_str(&format!("- ... (+{} more)\n", tr_doubts.len() - 20));
        }
    }
}

fn render_card_context(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    td: &ThreadData,
    eval: &ThreadEvaluation,
    cid: &str,
    out: &mut String,
) {
    let doc = &td.claims[cid];
    let st = &eval.states[cid];
    let lock_tag = if st.statement_lock_broken {
        " | LOCK BROKEN"
    } else if st.statement_locked {
        " | LOCKED"
    } else {
        ""
    };
    out.push_str(&format!(
        "\n## Target Card: `{}/{}` ({}) — {}\nState: {} | Hash: {} | Lifecycle: {}{lock_tag}\n",
        td.slug,
        cid,
        doc.frontmatter.kind.label(),
        doc.frontmatter.title,
        st.label,
        st.short_hash,
        doc.frontmatter.lifecycle
    ));
    if !st.taints.is_empty() {
        out.push_str(&format!("Blockers/Flags: {}\n", st.taints.join("; ")));
    }
    if st.check_modified_since_referee {
        out.push_str("Warning: bound check script modified since last blind referee pass.\n");
    }
    if let Some(ref pf) = doc.frontmatter.proof_file {
        out.push_str(&format!("Proof file: `{pf}`\n"));
    }
    if let Some(ref ae) = doc.frontmatter.audited_excerpt {
        out.push_str(&format!("Audited excerpt: `{ae}`\n"));
    }
    let stmt_heading = match doc.frontmatter.kind {
        CardKind::Definition => "Definition",
        CardKind::Example => "Example",
        CardKind::DeadEnd => "Approach",
        CardKind::Claim => "Statement",
    };
    let sec_heading = if doc.frontmatter.kind == CardKind::DeadEnd {
        "Obstruction"
    } else {
        "Proof"
    };
    out.push_str(&format!(
        "\n### {stmt_heading}\n{}\n",
        doc.statement_section
    ));
    if !doc.proof_section.trim().is_empty() {
        out.push_str(&format!("\n### {sec_heading}\n{}\n", doc.proof_section));
    }
    let (_, _, notes_sec) = split_body_sections(&doc.body);
    if !notes_sec.is_empty() {
        out.push_str(&format!("\n### Notes (unhashed)\n{notes_sec}\n"));
    }

    if doc.frontmatter.kind == CardKind::Claim
        && let Some(ev) = td.evidence.get(cid)
        && let Some(ref rr) = ev.referee
    {
        let stale_tag = if st.referee_stale { " [STALE]" } else { "" };
        out.push_str(&format!(
            "\n### Latest Referee ({}{} by {})\n{}\n",
            rr.verdict, stale_tag, rr.reviewer, rr.notes
        ));
    }

    render_card_checks_context(td, cid, doc, st, out);
    render_card_links_and_doubts_context(ws, ws_eval, td, cid, doc, out);
}

fn append_thread_open_questions(
    ws: &Workspace,
    td: &ThreadData,
    cited_excerpts: &mut BTreeSet<(String, String)>,
    thread_cited_sources: &BTreeSet<String>,
    open_questions: &mut Vec<String>,
    seen_questions: &mut BTreeSet<String>,
) {
    for v in ws.library.walk_excerpt_bfs(cited_excerpts.clone(), None) {
        cited_excerpts.insert((v.source_id, v.excerpt_slug));
    }

    for n in &td.notes {
        if n.is_manuscript() {
            continue;
        }
        for q in extract_open_questions_from_markdown(&n.raw_text) {
            let line = format!("- `notes/{}`: {q}", n.slug);
            if seen_questions.insert(line.clone()) {
                open_questions.push(line);
            }
        }
    }
    // 3. Thread-cited excerpts (+ transitive context)
    for (sid, ex) in cited_excerpts.iter() {
        if let Some(ex_doc) = ws.library.excerpts.get(sid).and_then(|m| m.get(ex)) {
            for q in extract_open_questions_from_markdown(&ex_doc.notes_section) {
                let line = format!("- `{sid}#{ex}`: {q}");
                if seen_questions.insert(line.clone()) {
                    open_questions.push(line);
                }
            }
        }
    }
    // 4. Thread-cited tracked transcripts
    for (sid, src) in &ws.library.index.sources {
        if !thread_cited_sources.contains(sid) {
            continue;
        }
        if let Some(tr_txt) = read_tracked_transcript_for_questions(&ws.root, sid, src) {
            for q in extract_open_questions_from_markdown(&tr_txt) {
                let line = format!("- `transcript:{sid}`: {q}");
                if seen_questions.insert(line.clone()) {
                    open_questions.push(line);
                }
            }
        }
    }
    // Surface open `[? ...]` doubts from freshly ingested excerpts and transcripts not yet cited
    // (or audited) by any active non-DeadEnd card anywhere in the workspace (ordered AFTER thread-local
    // questions so uncited sources cannot starve thread-local doubts past MAX_QUESTIONS).
    let mut workspace_cited_sources: BTreeSet<String> = BTreeSet::new();
    let mut workspace_cited_excerpts: BTreeSet<(String, String)> = BTreeSet::new();
    for otd in ws.threads.values() {
        for ocdoc in otd.claims.values() {
            if ocdoc.frontmatter.lifecycle != Lifecycle::Active
                || ocdoc.frontmatter.kind == CardKind::DeadEnd
            {
                continue;
            }
            for raw_src in &ocdoc.frontmatter.sources {
                let (sid, ex_opt) = crate::library::parse_source_ref(raw_src);
                workspace_cited_sources.insert(sid.to_string());
                if let Some(ex) = ex_opt {
                    workspace_cited_excerpts.insert((sid.to_string(), ex.to_string()));
                }
            }
            if let Some(ae) = ocdoc.frontmatter.audited_excerpt.as_deref() {
                let (sid, ex_opt) = crate::library::parse_source_ref(ae);
                workspace_cited_sources.insert(sid.to_string());
                if let Some(ex) = ex_opt {
                    workspace_cited_excerpts.insert((sid.to_string(), ex.to_string()));
                }
            }
        }
    }
    for v in ws
        .library
        .walk_excerpt_bfs(workspace_cited_excerpts.clone(), None)
    {
        workspace_cited_excerpts.insert((v.source_id, v.excerpt_slug));
    }

    // 5. Uncited workspace excerpts (Stage 1 / Lane 1 0-CLAIM adopted excerpts)
    for (sid, ex_map) in &ws.library.excerpts {
        for (ex, ex_doc) in ex_map {
            let pair = (sid.clone(), ex.clone());
            if cited_excerpts.contains(&pair) || workspace_cited_excerpts.contains(&pair) {
                continue;
            }
            for q in extract_open_questions_from_markdown(&ex_doc.notes_section) {
                let line = format!("- `{sid}#{ex}`: {q}");
                if seen_questions.insert(line.clone()) {
                    open_questions.push(line);
                }
            }
        }
    }
    // 6. Uncited workspace transcripts
    for (sid, src) in &ws.library.index.sources {
        if thread_cited_sources.contains(sid) || workspace_cited_sources.contains(sid) {
            continue;
        }
        if let Some(tr_txt) = read_tracked_transcript_for_questions(&ws.root, sid, src) {
            for q in extract_open_questions_from_markdown(&tr_txt) {
                let line = format!("- `transcript:{sid}`: {q}");
                if seen_questions.insert(line.clone()) {
                    open_questions.push(line);
                }
            }
        }
    }
}

fn render_thread_overview_context(
    ws: &Workspace,
    ws_eval: &WorkspaceEvaluation,
    td: &ThreadData,
    eval: &ThreadEvaluation,
    out: &mut String,
) {
    let thread_slug = td.slug.as_str();
    let frontier = crate::frontier::compute_next_frontier(ws, ws_eval, Some(thread_slug));
    if !frontier.is_empty() {
        out.push_str("\n## Next Unblocked Frontier\n");
        for item in frontier.iter().take(5) {
            let unblocks = if item.unblocks_count > 0 {
                format!(" | unblocks {}", item.unblocks_count)
            } else {
                String::new()
            };
            out.push_str(&format!(
                "- `{}` [{}]{unblocks} — {} ({})\n",
                item.card, item.label, item.title, item.suggested_action
            ));
        }
    }

    out.push_str("\n## Active Cards\n");
    let mut open_questions: Vec<String> = Vec::new();
    let mut seen_questions: BTreeSet<String> = BTreeSet::new();
    let mut active_count = 0usize;
    let mut dead_end_cards: Vec<(&String, &ClaimDoc)> = Vec::new();
    let mut cited_excerpts: BTreeSet<(String, String)> = BTreeSet::new();
    let mut thread_cited_sources: BTreeSet<String> = BTreeSet::new();
    for (id, doc) in &td.claims {
        if doc.frontmatter.lifecycle != Lifecycle::Active {
            continue;
        }
        let (_, _, notes_sec) = split_body_sections(&doc.body);
        for q in extract_open_questions_from_markdown(&notes_sec) {
            let line = format!("- `{id}`: {q}");
            if seen_questions.insert(line.clone()) {
                open_questions.push(line);
            }
        }
        if doc.frontmatter.kind == CardKind::DeadEnd {
            dead_end_cards.push((id, doc));
            continue;
        }
        active_count += 1;
        for raw_src in &doc.frontmatter.sources {
            let (sid, ex_opt) = crate::library::parse_source_ref(raw_src);
            thread_cited_sources.insert(sid.to_string());
            if let Some(ex) = ex_opt {
                cited_excerpts.insert((sid.to_string(), ex.to_string()));
            }
        }
        if let Some(ae) = doc.frontmatter.audited_excerpt.as_deref() {
            let (sid, ex_opt) = crate::library::parse_source_ref(ae);
            thread_cited_sources.insert(sid.to_string());
            if let Some(ex) = ex_opt {
                cited_excerpts.insert((sid.to_string(), ex.to_string()));
            }
        }
        let st = &eval.states[id];
        let kind_tag = doc
            .frontmatter
            .kind
            .short_badge()
            .map(|b| format!("[{b}] "))
            .unwrap_or_default();
        let lock_tag = if st.statement_lock_broken {
            " | LOCK BROKEN"
        } else if st.statement_locked {
            " | LOCKED"
        } else {
            ""
        };
        let flags = if st.taints.is_empty() {
            String::new()
        } else {
            format!(" | FLAGS: {}", st.taints.join("; "))
        };
        out.push_str(&format!(
            "- {kind_tag}`{id}` [{} | {}] {}{lock_tag}{flags}\n",
            st.label, st.short_hash, doc.frontmatter.title
        ));
    }
    if active_count == 0 {
        out.push_str("- (none)\n");
    }

    append_thread_open_questions(
        ws,
        td,
        &mut cited_excerpts,
        &thread_cited_sources,
        &mut open_questions,
        &mut seen_questions,
    );

    if !open_questions.is_empty() {
        out.push_str("\n## Open Questions (from notes & scratch)\n");
        const MAX_QUESTIONS: usize = 40;
        for q in open_questions.iter().take(MAX_QUESTIONS) {
            out.push_str(&format!("{q}\n"));
        }
        if open_questions.len() > MAX_QUESTIONS {
            out.push_str(&format!(
                "- ... (+{} more)\n",
                open_questions.len() - MAX_QUESTIONS
            ));
        }
    }

    if !dead_end_cards.is_empty() || !td.routes.routes.is_empty() {
        out.push_str("\n## Routes & Dead Ends\n");
        for (id, doc) in &dead_end_cards {
            let (approach, obstruction, _) = split_body_sections(&doc.body);
            let summary = first_nonempty_compact_line(&obstruction, 160)
                .or_else(|| first_nonempty_compact_line(&approach, 160));
            out.push_str(&format!("- [DEAD] `{id}` {}", doc.frontmatter.title));
            if !doc.frontmatter.targets.is_empty() {
                out.push_str(&format!(
                    " | targets: {}",
                    doc.frontmatter.targets.join(", ")
                ));
            }
            if let Some(obs) = summary {
                out.push_str(&format!(" | obstruction: {obs}"));
            }
            if let Some(ref rv) = doc.frontmatter.revisit_when
                && !rv.trim().is_empty()
            {
                out.push_str(&format!(" | revisit: {}", rv.trim()));
            }
            out.push('\n');
        }
        for (rid, r) in &td.routes.routes {
            out.push_str(&format!("- `{rid}` [{}] {}", r.status.label(), r.title));
            if !r.obstacle.trim().is_empty() {
                out.push_str(&format!(" | obstacle: {}", r.obstacle.trim()));
            }
            if !r.revisit_when.trim().is_empty() {
                out.push_str(&format!(" | revisit: {}", r.revisit_when.trim()));
            }
            out.push('\n');
        }
    }

    let eff_convs = ws.effective_conventions(thread_slug);
    if !eff_convs.is_empty() {
        out.push_str("\n## Conventions\n");
        for (k, (cv, is_shared, shadows)) in eff_convs {
            let scope = if is_shared {
                " [shared]"
            } else if shadows {
                " [overrides shared]"
            } else {
                ""
            };
            let src = cv
                .source_notation
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(|s| format!(" [source: {}]", s.trim()))
                .unwrap_or_default();
            out.push_str(&format!(
                "- `{k}` ({}): {}{scope}{src}\n",
                cv.symbol, cv.definition
            ));
        }
    }

    if !td.notes.is_empty() {
        out.push_str("\n## Notes & Scratch\n");
        for n in &td.notes {
            if n.is_manuscript() {
                out.push_str(&format!("- `notes/{}`\n", n.slug));
                continue;
            }
            let all_headings: Vec<&str> = n
                .raw_text
                .lines()
                .map(str::trim)
                .filter(|l| l.starts_with("## ") || l.starts_with("# "))
                .collect();
            if all_headings.is_empty() {
                out.push_str(&format!("- `notes/{}`\n", n.slug));
            } else {
                const MAX_HEADINGS: usize = 20;
                let shown: Vec<&str> = all_headings.iter().copied().take(MAX_HEADINGS).collect();
                let more = if all_headings.len() > MAX_HEADINGS {
                    format!(" / ... (+{} more)", all_headings.len() - MAX_HEADINGS)
                } else {
                    String::new()
                };
                out.push_str(&format!(
                    "- `notes/{}` ({}{more})\n",
                    n.slug,
                    shown.join(" / ")
                ));
            }
        }
    }
}

/// Render a compact, token-budgeted orientation dump for an agent chat (thread overview or expanded single card).
pub fn render_thread_context(
    ws: &Workspace,
    thread_slug: &str,
    claim_query: Option<&str>,
) -> Result<String> {
    let td = ws
        .threads
        .get(thread_slug)
        .ok_or_else(|| anyhow!("unknown thread `{thread_slug}`"))?;
    let ws_eval = crate::merkle::evaluate_workspace(ws);
    let eval = &ws_eval.threads[thread_slug];

    let mut out = String::new();
    out.push_str(&format!(
        "# Context: `{}` ({}) — {}\nQuestion: {}\n",
        td.slug, td.config.mode, td.config.title, td.config.question
    ));

    if let Some(q) = claim_query {
        let cid = resolve_claim_ref(td, q)?;
        render_card_context(ws, &ws_eval, td, eval, cid, &mut out);
        return Ok(out);
    }

    render_thread_overview_context(ws, &ws_eval, td, eval, &mut out);
    Ok(out)
}

fn first_nonempty_compact_line(text: &str, max_chars: usize) -> Option<String> {
    let line = text.lines().map(str::trim).find(|l| !l.is_empty())?;
    let mut out = String::new();
    for (idx, ch) in line.chars().enumerate() {
        if idx >= max_chars {
            out.push('…');
            break;
        }
        out.push(ch);
    }
    Some(out)
}

/// Safely read a tracked Markdown transcript under `library/transcripts/` (symlink-contained, <= 5 MB)
/// so open `[? ...]` doubts from handwritten or lecture transcripts surface in `autocrank context`.
fn read_tracked_transcript_for_questions(
    root: &Path,
    sid: &str,
    src: &crate::model::LibrarySource,
) -> Option<String> {
    const MAX_TRANSCRIPT_BYTES: u64 = 5 * 1024 * 1024;
    let lib_dir = root.join("library");
    let tr_dir = lib_dir.join("transcripts");
    if !tr_dir.is_dir() {
        return None;
    }
    let tr_dir_can = tr_dir.canonicalize().ok()?;
    let default_rel = format!("transcripts/{sid}.md");
    let rel = src.transcript.as_deref().unwrap_or(&default_rel);
    let p = safe_join(&lib_dir, rel).ok()?;
    if !p.is_file() {
        return None;
    }
    let p_can = p.canonicalize().ok()?;
    if !p_can.starts_with(&tr_dir_can) {
        return None;
    }
    let meta = fs::metadata(&p_can).ok()?;
    if meta.len() > MAX_TRANSCRIPT_BYTES {
        return None;
    }
    fs::read_to_string(&p_can).ok()
}

/// Build a self-contained plain-Markdown excerpt packet for web-chatbot copy/paste:
/// source metadata, exact verbatim statement, transitive prerequisite `context` excerpts,
/// referenced root `conventions` (with `source_notation`), and unhashed `## Notes`.
pub fn build_excerpt_context_prompt(
    ws: &Workspace,
    source_id: &str,
    ex_slug: &str,
) -> Option<String> {
    let ex_doc = ws.library.excerpts.get(source_id)?.get(ex_slug)?;
    let src = ws.library.index.sources.get(source_id);
    let mut out = String::new();
    out.push_str(&format!(
        "# Excerpt: {} (`{source_id}#{ex_slug}`)\n",
        ex_doc.frontmatter.title
    ));
    if let Some(s) = src {
        out.push_str(&format!(
            "Source: {} [{} · {}]\n",
            s.citation,
            s.effective_kind().label(),
            s.provenance.label()
        ));
        if let Some(loc) = ex_doc.frontmatter.display_locator() {
            out.push_str(&format!("Locator: {loc}\n"));
        }
        if let Some(u) = crate::library::excerpt_canonical_url(s, &ex_doc.frontmatter) {
            out.push_str(&format!("Link: {u}\n"));
        }
        if let Some(ref ident) = s.identifier
            && !ident.trim().is_empty()
        {
            out.push_str(&format!("Identifier: {}\n", ident.trim()));
        }
    } else if let Some(loc) = ex_doc.frontmatter.display_locator() {
        out.push_str(&format!("Locator: {loc}\n"));
    }
    let ver_lbl = match ws.library.effective_excerpt_status(source_id, ex_slug) {
        crate::library::EffectiveExcerptStatus::Verified => "verified",
        crate::library::EffectiveExcerptStatus::UnreadableReceipt => "invalid verification receipt",
        crate::library::EffectiveExcerptStatus::ModifiedAfterVerify => {
            "modified after verification"
        }
        crate::library::EffectiveExcerptStatus::MissingReceipt => "missing verification receipt",
        crate::library::EffectiveExcerptStatus::OcrUnverified => "ocr_unverified",
        crate::library::EffectiveExcerptStatus::Draft => "draft",
        crate::library::EffectiveExcerptStatus::Missing => "missing",
    };
    let susp = if ex_doc.frontmatter.suspect {
        " · SUSPECT"
    } else {
        ""
    };
    out.push_str(&format!("Status: {ver_lbl}{susp}\n"));

    out.push_str("\n## Statement\n\n");
    out.push_str(ex_doc.verbatim_body.trim());
    out.push('\n');

    // Collect transitive prerequisite context excerpts + shared conventions (cycle-safe)
    let mut prereqs: Vec<(String, String)> = Vec::new();
    let mut conv_keys: BTreeSet<String> = ex_doc.frontmatter.conventions.iter().cloned().collect();
    let direct_ctx: Vec<(String, String)> = ex_doc
        .frontmatter
        .context
        .iter()
        .map(|raw_ctx| {
            let (csid, cex) = crate::library::resolve_excerpt_context_ref(source_id, raw_ctx);
            (csid.to_string(), cex.to_string())
        })
        .collect();
    for v in ws
        .library
        .walk_excerpt_bfs(direct_ctx, Some((source_id, ex_slug)))
    {
        if let Some(cdoc) = ws
            .library
            .excerpts
            .get(&v.source_id)
            .and_then(|m| m.get(&v.excerpt_slug))
        {
            for ck in &cdoc.frontmatter.conventions {
                conv_keys.insert(ck.clone());
            }
        }
        prereqs.push((v.source_id, v.excerpt_slug));
    }

    if !prereqs.is_empty() {
        out.push_str("\n## Prerequisite Context Excerpts\n");
        for (csid, cex) in &prereqs {
            if let Some(cdoc) = ws.library.excerpts.get(csid).and_then(|m| m.get(cex)) {
                let loc = cdoc
                    .frontmatter
                    .display_locator()
                    .map(|l| format!(" ({l})"))
                    .unwrap_or_default();
                out.push_str(&format!(
                    "\n### `{csid}#{cex}` — {}{loc}\n\n{}\n",
                    cdoc.frontmatter.title,
                    cdoc.verbatim_body.trim()
                ));
            } else {
                out.push_str(&format!("\n### `{csid}#{cex}` [MISSING]\n"));
            }
        }
    }

    if !conv_keys.is_empty() {
        out.push_str("\n## Shared Conventions\n");
        for ck in &conv_keys {
            if let Some(cv) = ws.conventions.symbols.get(ck) {
                let src_not = cv
                    .source_notation
                    .as_deref()
                    .filter(|s| !s.trim().is_empty())
                    .map(|s| format!(" [source: {}]", s.trim()))
                    .unwrap_or_default();
                out.push_str(&format!(
                    "- `{ck}` ({}): {}{src_not}\n",
                    cv.symbol, cv.definition
                ));
            } else {
                out.push_str(&format!("- `{ck}` [UNDEFINED IN ROOT conventions.toml]\n"));
            }
        }
    }

    if !ex_doc.notes_section.trim().is_empty() {
        out.push_str("\n## Notes (unhashed)\n\n");
        out.push_str(ex_doc.notes_section.trim());
        out.push('\n');
    }
    Some(out)
}

/// Extract open questions from Markdown prose: line-start `? ...` / `[?] ...` / `[? ...]`
/// and inline `[? ...]` spans outside fenced code blocks, inline code, and `$...$`/`$$...$$` math.
pub fn extract_open_questions_from_markdown(md: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut fence = FenceState::default();
    for raw_line in md.lines() {
        if fence.step(raw_line) {
            continue;
        }

        let stripped = raw_line.trim().trim_start_matches(['-', '*', ' ']);
        if stripped.starts_with("? ")
            || stripped == "?"
            || stripped.starts_with("[?]")
            || stripped.starts_with("[? ")
        {
            out.push(stripped.to_string());
            continue;
        }

        // Scan for inline `[? ...]` outside backticks and `$...$` / `$$...$$` math spans.
        let bytes = raw_line.as_bytes();
        let len = bytes.len();
        let mut i = 0usize;
        let mut math_delim: usize = 0; // 0 = outside math, 1 = `$`, 2 = `$$`
        while i < len {
            let b = bytes[i];
            if b == b'\\' {
                let next_len = raw_line[i + 1..].chars().next().map_or(0, char::len_utf8);
                i += 1 + next_len;
                continue;
            }
            if b == b'`' && math_delim == 0 {
                let run = bytes[i..].iter().take_while(|&&c| c == b'`').count();
                let mut k = i + run;
                let mut closed = None;
                while k < len {
                    if bytes[k] == b'`' {
                        let crun = bytes[k..].iter().take_while(|&&c| c == b'`').count();
                        if crun == run {
                            closed = Some(k + crun);
                            break;
                        }
                        k += crun;
                    } else {
                        k += 1;
                    }
                }
                i = closed.unwrap_or(i + run);
                continue;
            }
            if b == b'$' {
                let is_double = i + 1 < len && bytes[i + 1] == b'$';
                if math_delim == 0 {
                    math_delim = if is_double { 2 } else { 1 };
                    i += math_delim;
                    continue;
                } else if math_delim == 2 && is_double {
                    math_delim = 0;
                    i += 2;
                    continue;
                } else if math_delim == 1 && !is_double {
                    math_delim = 0;
                    i += 1;
                    continue;
                }
                i += 1;
                continue;
            }
            if math_delim == 0
                && b == b'['
                && i + 2 < len
                && bytes[i + 1] == b'?'
                && matches!(bytes[i + 2], b' ' | b']')
            {
                if bytes[i + 2] == b']' {
                    out.push("[?]".to_string());
                    i += 3;
                    continue;
                }
                let mut k = i + 2;
                let mut bracket_depth = 1usize;
                let mut inner_math = 0usize;
                let mut close_idx = None;
                while k < len {
                    let kb = bytes[k];
                    if kb == b'\\' {
                        let next_len = raw_line[k + 1..].chars().next().map_or(0, char::len_utf8);
                        k += 1 + next_len;
                        continue;
                    }
                    if kb == b'`' && inner_math == 0 {
                        let run = bytes[k..].iter().take_while(|&&c| c == b'`').count();
                        let mut ck = k + run;
                        let mut cclosed = None;
                        while ck < len {
                            if bytes[ck] == b'`' {
                                let crun = bytes[ck..].iter().take_while(|&&c| c == b'`').count();
                                if crun == run {
                                    cclosed = Some(ck + crun);
                                    break;
                                }
                                ck += crun;
                            } else {
                                ck += 1;
                            }
                        }
                        k = cclosed.unwrap_or(k + run);
                        continue;
                    }
                    if kb == b'$' {
                        let dbl = k + 1 < len && bytes[k + 1] == b'$';
                        if inner_math == 0 {
                            inner_math = if dbl { 2 } else { 1 };
                            k += inner_math;
                            continue;
                        } else if inner_math == 2 && dbl {
                            inner_math = 0;
                            k += 2;
                            continue;
                        } else if inner_math == 1 && !dbl {
                            inner_math = 0;
                            k += 1;
                            continue;
                        }
                        k += 1;
                        continue;
                    }
                    if inner_math == 0 {
                        if kb == b'[' {
                            bracket_depth += 1;
                        } else if kb == b']' {
                            bracket_depth -= 1;
                            if bracket_depth == 0 {
                                close_idx = Some(k);
                                break;
                            }
                        }
                    }
                    let ch_len = raw_line[k..].chars().next().map_or(1, char::len_utf8);
                    k += ch_len;
                }
                if let Some(end_bracket) = close_idx {
                    let end = end_bracket + 1;
                    let snippet = raw_line[i..end].trim();
                    if snippet.len() >= 3 {
                        out.push(snippet.to_string());
                    }
                    i = end;
                    continue;
                }
            }
            let ch_len = raw_line[i..].chars().next().map_or(1, char::len_utf8);
            i += ch_len;
        }
    }
    out
}
