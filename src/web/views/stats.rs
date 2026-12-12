use super::shell::{AccessMode, page_shell};
use crate::audit::{AuditReport, render_audit_markdown};
use crate::ledger::{
    AdvancedLedgerStats, LEDGER_SCHEMA_VERSION, StatsShareSnapshot, WorkspaceProgressStats,
    compute_advanced_ledger_stats, format_duration_ms, format_tokens, load_run_ledger,
    render_stats_markdown, summarize_ledger,
};
use crate::markdown::escape_html;
use crate::merkle::WorkspaceEvaluation;
use crate::workspace::{ThreadData, Workspace};
use chrono::Utc;
use std::collections::BTreeMap;

fn outcome_tone(outcome: &str) -> &'static str {
    match outcome.to_ascii_uppercase().as_str() {
        "PASS" | "OK" | "EQUIVALENT" => "success",
        "GAP" | "ABSTAIN" | "UNVERIFIABLE" | "NEEDS_REVISION" | "STRONGER" => "warning",
        "FAIL" | "ERROR" | "WEAKENED" | "DIFFERENT" | "PARSE_ERROR" => "error",
        _ => "muted",
    }
}

fn render_outcome_dots(outcomes: &BTreeMap<String, usize>) -> String {
    if outcomes.is_empty() {
        return r#"<span class="muted">&mdash;</span>"#.to_string();
    }
    let order = [
        "PASS",
        "EQUIVALENT",
        "STRONGER",
        "GAP",
        "ABSTAIN",
        "FAIL",
        "WEAKENED",
        "DIFFERENT",
        "NEEDS_REVISION",
        "PARSE_ERROR",
        "ok",
        "error",
    ];
    let mut keys: Vec<&String> = outcomes.keys().collect();
    keys.sort_by_key(|k| {
        order
            .iter()
            .position(|o| o.eq_ignore_ascii_case(k))
            .unwrap_or(order.len())
    });
    let mut parts = Vec::with_capacity(keys.len());
    for k in keys {
        let count = outcomes[k];
        let tone = outcome_tone(k);
        parts.push(format!(
            r#"<span class="stats-outcome"><span class="rr-dot {tone}"></span><span class="tabular">{count}</span> <span class="muted">{lbl}</span></span>"#,
            lbl = escape_html(k),
        ));
    }
    parts.join(" ")
}

fn safe_script_json(raw: &str) -> String {
    raw.replace("</", "<\\/")
}

#[expect(
    clippy::too_many_lines,
    reason = "legacy view monolith; split incrementally"
)]
fn render_advanced_sections(
    ws_stats: &WorkspaceProgressStats,
    advanced: &AdvancedLedgerStats,
    total_runs: usize,
) -> String {
    let ck = &ws_stats.checks_by_kind;

    let mut left_rows = vec![
        (
            "Claim states",
            format!(
                "{} formal · {} human · {} refereed · {} flagged",
                ws_stats.formal_proved,
                ws_stats.human_verified,
                ws_stats.refereed_pass,
                ws_stats.passed_tainted,
            ),
        ),
        (
            "Queue breakdown",
            format!(
                "{} stale · {} awaiting referee · {} untested",
                ws_stats.stale, ws_stats.needs_referee, ws_stats.untested,
            ),
        ),
        (
            "Checks by scope",
            format!(
                "Formal {}/{} · Falsification {}/{} · Sanity {}/{}",
                ck.formal_passing,
                ck.formal_bound,
                ck.falsification_passing,
                ck.falsification_bound,
                ck.sanity_passing,
                ck.sanity_bound,
            ),
        ),
        (
            "Referee depth",
            format!(
                "{} multi-pass (2+) · {} current passes · {} waived gaps",
                ws_stats.multi_pass_refereed,
                ws_stats.total_current_referee_passes,
                ws_stats.waived_gaps,
            ),
        ),
    ];
    if ws_stats.stale_check_after_referee > 0 {
        left_rows.push((
            "Post-referee drift",
            format!(
                "{} card(s) with check modified since referee",
                ws_stats.stale_check_after_referee
            ),
        ));
    }

    let mut right_rows = vec![
        (
            "Conventions",
            format!(
                "{} shared · {} thread-local",
                ws_stats.conventions_shared, ws_stats.conventions_thread
            ),
        ),
        (
            "Dead ends",
            if ws_stats.routes_active + ws_stats.routes_succeeded + ws_stats.routes_parked > 0 {
                format!(
                    "{} DEAD cards · legacy routes {} active / {} succeeded / {} parked",
                    ws_stats.dead_ends,
                    ws_stats.routes_active,
                    ws_stats.routes_succeeded,
                    ws_stats.routes_parked,
                )
            } else {
                format!("{} pruned dead ends", ws_stats.routes_dead_end)
            },
        ),
        (
            "Library provenance",
            format!(
                "{} sources · {} verified · {} unverified excerpts",
                ws_stats.sources_count, ws_stats.excerpts_verified, ws_stats.excerpts_unverified,
            ),
        ),
    ];
    if total_runs > 0 {
        right_rows.push((
            "Wall time",
            format!(
                "total {} · p50 {} · p95 {} · max {}",
                format_duration_ms(advanced.latency.total_wall_ms),
                format_duration_ms(advanced.latency.p50_wall_ms),
                format_duration_ms(advanced.latency.p95_wall_ms),
                format_duration_ms(advanced.latency.max_wall_ms),
            ),
        ));
        if advanced.referee_runs > 0 {
            let rr = advanced.referee_runs as f64;
            let abst_part = if advanced.referee_abstain > 0 {
                format!(
                    " · {:.0}% ABSTAIN",
                    (advanced.referee_abstain as f64 * 100.0) / rr
                )
            } else {
                String::new()
            };
            right_rows.push((
                "Referee signal",
                format!(
                    "{:.0}% PASS · {:.0}% GAP{abst_part} · {:.0}% FAIL · {} retries",
                    (advanced.referee_pass as f64 * 100.0) / rr,
                    (advanced.referee_gap as f64 * 100.0) / rr,
                    (advanced.referee_fail as f64 * 100.0) / rr,
                    advanced.referee_retries,
                ),
            ));
        }
        if let (Some(all_per), Some(nc_per)) = (
            advanced.tokens_per_clean_claim,
            advanced.non_cached_tokens_per_clean_claim,
        ) {
            right_rows.push((
                "Tokens / clean claim",
                format!(
                    "{} total · {} non-cached (in+out)",
                    format_tokens(all_per),
                    format_tokens(nc_per),
                ),
            ));
        }
    }

    let render_kv = |rows: &[(&str, String)]| -> String {
        rows.iter()
            .map(|(k, v)| {
                format!(
                    r#"<div class="stats-kv-row"><span class="stats-kv-k">{k}</span><span class="stats-kv-v tabular">{v}</span></div>"#,
                    k = escape_html(k),
                    v = escape_html(v),
                )
            })
            .collect::<Vec<_>>()
            .join("\n")
    };

    let mut html = format!(
        r#"<div class="stats-section">
  <div class="stats-sec-head">
    <h2>Verification rigor &amp; provenance</h2>
    <span class="small muted">live workspace &amp; ledger diagnostics</span>
  </div>
  <div class="stats-kv-grid">
    <div class="stats-kv-col">
      {left}
    </div>
    <div class="stats-kv-col">
      {right}
    </div>
  </div>
</div>"#,
        left = render_kv(&left_rows),
        right = render_kv(&right_rows),
    );

    if ws_stats.per_thread.len() > 1 {
        let mut trows = String::new();
        for tr in &ws_stats.per_thread {
            trows.push_str(&format!(
                r#"<tr>
  <td><code>{thread}</code></td>
  <td>{mode}</td>
  <td class="num">{cards}</td>
  <td class="num">{cg}/{claims}</td>
  <td class="num">{tainted}</td>
  <td class="num">{gaps}</td>
  <td class="num">{cp}/{cb}</td>
  <td class="num">{runs}</td>
  <td class="num">{tok}</td>
</tr>"#,
                thread = escape_html(&tr.thread),
                mode = escape_html(&tr.mode),
                cards = tr.active_cards,
                cg = tr.clean_green,
                claims = tr.claims,
                tainted = tr.passed_tainted,
                gaps = tr.referee_gap,
                cp = tr.passing_checks,
                cb = tr.bound_checks,
                runs = tr.ledger_runs,
                tok = format_tokens(tr.total_tokens),
            ));
        }
        html.push_str(&format!(
            r#"<div class="stats-section">
  <div class="stats-sec-head">
    <h2>Per-thread breakdown</h2>
    <span class="small muted">{} threads</span>
  </div>
  <div class="stats-table-wrap">
    <table class="stats-table">
      <thead>
        <tr>
          <th>Thread</th>
          <th>Mode</th>
          <th class="num">Cards</th>
          <th class="num">Clean green</th>
          <th class="num">Flagged</th>
          <th class="num">Gaps</th>
          <th class="num">Checks</th>
          <th class="num">Runs</th>
          <th class="num">Tokens</th>
        </tr>
      </thead>
      <tbody>{trows}</tbody>
    </table>
  </div>
</div>"#,
            ws_stats.per_thread.len(),
        ));
    }

    if !advanced.by_task.is_empty() {
        let mut task_rows = String::new();
        for t in &advanced.by_task {
            task_rows.push_str(&format!(
                r#"<tr>
  <td>{task}</td>
  <td class="num">{runs}</td>
  <td class="num">{reqs}</td>
  <td class="num">{multi}</td>
  <td class="num">{cache_pct:.1}%</td>
  <td class="num">{total}</td>
  <td class="num">{p50}</td>
  <td class="num">{p95}</td>
  <td class="num">{inp}</td>
  <td class="num">{out}</td>
</tr>"#,
                task = escape_html(&t.task_type),
                runs = t.runs,
                reqs = t.requests,
                multi = t.multi_request_runs,
                cache_pct = t.cache_read_pct,
                total = format_duration_ms(t.latency.total_wall_ms),
                p50 = format_duration_ms(t.latency.p50_wall_ms),
                p95 = format_duration_ms(t.latency.p95_wall_ms),
                inp = format_tokens(t.input_tokens),
                out = format_tokens(t.output_tokens),
            ));
        }
        html.push_str(&format!(
            r#"<div class="stats-section">
  <div class="stats-sec-head">
    <h2>Task efficiency &amp; latency</h2>
    <span class="small muted">cache hit rate &amp; wall-time percentiles</span>
  </div>
  <div class="stats-table-wrap">
    <table class="stats-table">
      <thead>
        <tr>
          <th>Task</th>
          <th class="num">Runs</th>
          <th class="num">Reqs</th>
          <th class="num">Multi-req</th>
          <th class="num">Cache hit</th>
          <th class="num">Total wall</th>
          <th class="num">p50</th>
          <th class="num">p95</th>
          <th class="num">Input</th>
          <th class="num">Output</th>
        </tr>
      </thead>
      <tbody>{task_rows}</tbody>
    </table>
  </div>
</div>"#
        ));
    }

    if !advanced.card_hotspots.is_empty() {
        let shown = advanced.card_hotspots.len().min(10);
        let mut hrows = String::new();
        for c in advanced.card_hotspots.iter().take(10) {
            hrows.push_str(&format!(
                r#"<tr>
  <td><code>{target}</code></td>
  <td class="num">{runs}</td>
  <td class="num">{ref_r} / {dev_r}</td>
  <td class="num">{inp}</td>
  <td class="num">{cr}</td>
  <td class="num">{out}</td>
  <td class="num">{tot}</td>
  <td class="num">{wall}</td>
  <td>{outcomes}</td>
</tr>"#,
                target = escape_html(&c.target),
                runs = c.runs,
                ref_r = c.referee_runs,
                dev_r = c.dev_runs,
                inp = format_tokens(c.input_tokens),
                cr = format_tokens(c.cache_read_tokens),
                out = format_tokens(c.output_tokens),
                tot = format_tokens(c.total_tokens),
                wall = format_duration_ms(c.total_wall_ms),
                outcomes = render_outcome_dots(&c.outcomes),
            ));
        }
        html.push_str(&format!(
            r#"<div class="stats-section">
  <div class="stats-sec-head">
    <h2>Top card hotspots</h2>
    <span class="small muted">top {shown} of {} targets by total tokens</span>
  </div>
  <div class="stats-table-wrap">
    <table class="stats-table">
      <thead>
        <tr>
          <th>Target</th>
          <th class="num">Runs</th>
          <th class="num">Ref / Dev</th>
          <th class="num">Input</th>
          <th class="num">Cache R</th>
          <th class="num">Output</th>
          <th class="num">Total</th>
          <th class="num">Wall</th>
          <th>Outcomes</th>
        </tr>
      </thead>
      <tbody>{hrows}</tbody>
    </table>
  </div>
</div>"#,
            advanced.card_hotspots.len(),
        ));
    }

    if advanced.daily.len() > 1 {
        let mut drows = String::new();
        for d in &advanced.daily {
            drows.push_str(&format!(
                r#"<tr>
  <td class="tabular">{date}</td>
  <td class="num">{runs}</td>
  <td class="num">{inp}</td>
  <td class="num">{cw}</td>
  <td class="num">{cr}</td>
  <td class="num">{out}</td>
  <td class="num">{wall}</td>
</tr>"#,
                date = escape_html(&d.date_utc),
                runs = d.runs,
                inp = format_tokens(d.input_tokens),
                cw = format_tokens(d.cache_write_tokens),
                cr = format_tokens(d.cache_read_tokens),
                out = format_tokens(d.output_tokens),
                wall = format_duration_ms(d.total_wall_ms),
            ));
        }
        html.push_str(&format!(
            r#"<div class="stats-section">
  <div class="stats-sec-head">
    <h2>Daily activity (UTC)</h2>
    <span class="small muted">{} active days</span>
  </div>
  <div class="stats-table-wrap">
    <table class="stats-table">
      <thead>
        <tr>
          <th>Date</th>
          <th class="num">Runs</th>
          <th class="num">Input</th>
          <th class="num">Cache W</th>
          <th class="num">Cache R</th>
          <th class="num">Output</th>
          <th class="num">Wall</th>
        </tr>
      </thead>
      <tbody>{drows}</tbody>
    </table>
  </div>
</div>"#,
            advanced.daily.len(),
        ));
    }

    html
}

#[expect(
    clippy::too_many_lines,
    reason = "legacy view monolith; split incrementally"
)]
pub fn render_stats_page(
    ws: &Workspace,
    td: &ThreadData,
    ws_eval: &WorkspaceEvaluation,
    audit_report: Option<&AuditReport>,
    scope_thread_only: bool,
    detailed_view: bool,
    csrf_token: &str,
) -> String {
    let slug_esc = escape_html(&td.slug);
    let thread_filter = if scope_thread_only {
        Some(td.slug.as_str())
    } else {
        None
    };

    let entries = load_run_ledger(&ws.root, thread_filter);
    let ws_stats = WorkspaceProgressStats::compute(ws, ws_eval, thread_filter, &entries);
    let summary = summarize_ledger(&entries);
    let advanced = compute_advanced_ledger_stats(&entries, &summary, &ws_stats);

    let scope_label = if scope_thread_only {
        format!("Thread: {}", td.slug)
    } else if ws_stats.threads == 1 {
        "All threads (1)".to_string()
    } else {
        format!("All threads ({})", ws_stats.threads)
    };
    let generated_date = Utc::now().format("%Y-%m-%d UTC").to_string();
    let date_span = match (entries.first(), entries.last()) {
        (Some(first), Some(last)) => {
            let d1 = first.recorded_at.format("%b %-d").to_string();
            let d2 = last.recorded_at.format("%b %-d").to_string();
            let runs_lbl = if entries.len() == 1 { "run" } else { "runs" };
            if d1 == d2 {
                format!("{d1} · {} {runs_lbl}", entries.len())
            } else {
                format!("{d1} – {d2} · {} {runs_lbl}", entries.len())
            }
        }
        _ => "No local runs recorded yet".to_string(),
    };

    // Copy Markdown and Copy JSON ALWAYS include the full advanced stats.
    let share_md = render_stats_markdown(
        &ws.config.name,
        &scope_label,
        &ws_stats,
        &summary,
        &advanced,
    );
    let share_snapshot = StatsShareSnapshot {
        schema_version: LEDGER_SCHEMA_VERSION,
        project: ws.config.name.clone(),
        scope: scope_label.clone(),
        generated_at: Utc::now().to_rfc3339(),
        workspace: ws_stats.clone(),
        ledger: summary.clone(),
        advanced: advanced.clone(),
    };
    let share_json =
        serde_json::to_string_pretty(&share_snapshot).unwrap_or_else(|_| "{}".to_string());
    let md_script_payload = safe_script_json(&serde_json::to_string(&share_md).unwrap_or_default());
    let json_script_payload = safe_script_json(&share_json);

    let scope_param = if scope_thread_only { "thread" } else { "all" };
    let detail_param = if detailed_view { "full" } else { "summary" };
    let all_cls = if !scope_thread_only { "active" } else { "" };
    let th_cls = if scope_thread_only { "active" } else { "" };
    let sum_cls = if !detailed_view { "active" } else { "" };
    let det_cls = if detailed_view { "active" } else { "" };

    // Progress bar segments across active claims
    let bar_html = if ws_stats.claims > 0 {
        let total = ws_stats.claims as f64;
        let clean = ws_stats.clean_green;
        let fail = ws_stats.falsified;
        let warn = ws_stats
            .referee_gap
            .saturating_add(ws_stats.referee_abstain)
            .saturating_add(ws_stats.stale)
            .saturating_add(ws_stats.passed_tainted);
        let rest = ws_stats
            .claims
            .saturating_sub(clean.saturating_add(fail).saturating_add(warn));
        let seg = |count: usize, cls: &str, title: &str| -> String {
            if count == 0 {
                return String::new();
            }
            let pct = (count as f64 * 100.0) / total;
            format!(
                r#"<span class="stats-bar-seg {cls}" style="width:{pct:.2}%" title="{count} {title}"></span>"#
            )
        };
        format!(
            r#"<div class="stats-bar" aria-label="Claim progress breakdown">{}{}{}{}</div>"#,
            seg(clean, "success", "clean green"),
            seg(warn, "warning", "gap, stale, or flagged"),
            seg(fail, "error", "falsified or cycle"),
            seg(rest, "muted", "untested or awaiting referee"),
        )
    } else {
        String::new()
    };

    let clean_tone = if ws_stats.clean_green > 0 {
        "success"
    } else {
        ""
    };
    let gap_tone = if ws_stats.referee_gap + ws_stats.referee_abstain > 0 {
        "warning"
    } else {
        ""
    };
    let broken_count = ws_stats.falsified + ws_stats.broken_locks;
    let broken_tone = if broken_count > 0 { "error" } else { "" };
    let queue_count = ws_stats.stale + ws_stats.untested + ws_stats.needs_referee;

    let broken_sub = if ws_stats.broken_locks > 0 {
        format!(
            "{} falsified · {} broken locks",
            ws_stats.falsified, ws_stats.broken_locks
        )
    } else {
        "falsified or cycle".to_string()
    };

    let cards_sub = if ws_stats.dead_ends > 0 {
        format!(
            "{} claims · {} defs · {} examples · {} dead ends",
            ws_stats.claims, ws_stats.definitions, ws_stats.examples, ws_stats.dead_ends
        )
    } else {
        format!(
            "{} claims · {} defs · {} examples",
            ws_stats.claims, ws_stats.definitions, ws_stats.examples
        )
    };
    let clean_sub = if ws_stats.claims > 0 {
        let pct = (ws_stats.clean_green as f64 * 100.0) / ws_stats.claims as f64;
        if ws_stats.passed_tainted > 0 {
            format!(
                "of {} ({pct:.0}% · {} flagged)",
                ws_stats.claims, ws_stats.passed_tainted
            )
        } else {
            format!("of {} claims ({pct:.0}%)", ws_stats.claims)
        }
    } else {
        "no claims yet".to_string()
    };
    let checks_sub = format!("{} locked", ws_stats.locked_statements);

    // Driver & token ledger section
    let ledger_section = if summary.total_runs == 0 {
        r#"<div class="stats-section">
  <div class="stats-sec-head">
    <h2>Driver &amp; token ledger</h2>
    <span class="small muted">.ledger/runs/ (local · gitignored)</span>
  </div>
  <div class="stats-empty">
    <p>No local driver runs recorded for this scope yet.</p>
    <p class="small muted">Runs from <code>autocrank referee run</code>, Workbench <strong>Run referee</strong>, <code>autocrank cook</code>, and <code>autocrank manuscript verify</code> log raw token counts here automatically (no dollar-cost assumptions).</p>
  </div>
</div>"#
            .to_string()
    } else {
        let cache_denom = summary.total_input_tokens + summary.total_cache_read_tokens;
        let cache_sub = if summary.total_cache_read_tokens > 0 && cache_denom > 0 {
            let pct = (summary.total_cache_read_tokens as f64 * 100.0) / cache_denom as f64;
            format!("{pct:.0}% of prompt")
        } else {
            "uncached".to_string()
        };
        let mut total_outcomes: BTreeMap<String, usize> = BTreeMap::new();
        for b in &summary.buckets {
            for (k, v) in &b.outcomes {
                *total_outcomes.entry(k.clone()).or_insert(0) += *v;
            }
        }
        let total_outcomes_html = render_outcome_dots(&total_outcomes);

        let mut rows_html = String::new();
        for b in &summary.buckets {
            let b_avg = if b.runs > 0 {
                b.total_wall_ms / b.runs as u64
            } else {
                0
            };
            rows_html.push_str(&format!(
                r#"<tr>
  <td>{task}</td>
  <td><code>{model}</code></td>
  <td>{effort}</td>
  <td class="num">{runs}</td>
  <td class="num">{reqs}</td>
  <td class="num">{inp}</td>
  <td class="num">{cw}</td>
  <td class="num">{cr}</td>
  <td class="num">{out}</td>
  <td class="num">{avg}</td>
  <td>{outcomes}</td>
</tr>"#,
                task = escape_html(&b.task_type),
                model = escape_html(&b.model),
                effort = escape_html(&b.effort),
                runs = b.runs,
                reqs = b.requests,
                inp = format_tokens(b.input_tokens),
                cw = format_tokens(b.cache_write_tokens),
                cr = format_tokens(b.cache_read_tokens),
                out = format_tokens(b.output_tokens),
                avg = format_duration_ms(b_avg),
                outcomes = render_outcome_dots(&b.outcomes),
            ));
        }

        format!(
            r#"<div class="stats-section">
  <div class="stats-sec-head">
    <h2>Driver &amp; token ledger</h2>
    <span class="small muted">{date_span}</span>
  </div>
  <div class="stats-kpi-grid">
    <div class="stats-kpi">
      <div class="stats-kpi-lbl">Runs</div>
      <div class="stats-kpi-val tabular">{runs}</div>
      <div class="stats-kpi-sub tabular">{reqs} reqs · p50 {p50}</div>
    </div>
    <div class="stats-kpi">
      <div class="stats-kpi-lbl">Input tokens</div>
      <div class="stats-kpi-val tabular">{inp}</div>
      <div class="stats-kpi-sub">non-cached prompt</div>
    </div>
    <div class="stats-kpi">
      <div class="stats-kpi-lbl">Cache write</div>
      <div class="stats-kpi-val tabular">{cw}</div>
      <div class="stats-kpi-sub">cache creation</div>
    </div>
    <div class="stats-kpi">
      <div class="stats-kpi-lbl">Cache read</div>
      <div class="stats-kpi-val tabular">{cr}</div>
      <div class="stats-kpi-sub tabular">{cache_sub}</div>
    </div>
    <div class="stats-kpi">
      <div class="stats-kpi-lbl">Output tokens</div>
      <div class="stats-kpi-val tabular">{out}</div>
      <div class="stats-kpi-sub">generated</div>
    </div>
    <div class="stats-kpi">
      <div class="stats-kpi-lbl">Outcomes</div>
      <div class="stats-kpi-outcomes">{total_outcomes_html}</div>
      <div class="stats-kpi-sub">across all tasks</div>
    </div>
  </div>
  <div class="stats-table-wrap">
    <table class="stats-table">
      <thead>
        <tr>
          <th>Task</th>
          <th>Model</th>
          <th>Effort</th>
          <th class="num">Runs</th>
          <th class="num">Reqs</th>
          <th class="num">Input</th>
          <th class="num">Cache W</th>
          <th class="num">Cache R</th>
          <th class="num">Output</th>
          <th class="num">Avg</th>
          <th>Outcomes</th>
        </tr>
      </thead>
      <tbody>{rows_html}</tbody>
    </table>
  </div>
</div>"#,
            runs = summary.total_runs,
            reqs = summary.total_requests,
            p50 = format_duration_ms(advanced.latency.p50_wall_ms),
            inp = format_tokens(summary.total_input_tokens),
            cw = format_tokens(summary.total_cache_write_tokens),
            cr = format_tokens(summary.total_cache_read_tokens),
            out = format_tokens(summary.total_output_tokens),
        )
    };

    let advanced_html = if detailed_view {
        render_advanced_sections(&ws_stats, &advanced, summary.total_runs)
    } else {
        String::new()
    };

    let copy_hint = if detailed_view {
        String::new()
    } else {
        format!(
            r#"<p class="stats-copy-hint small muted">Copy Markdown and Copy JSON include all advanced metrics (check scopes, multi-pass depth, latency percentiles, and card hotspots). <a href="/stats?t={slug_esc}&amp;scope={scope_param}&amp;detail=full">Show Detailed view</a>.</p>"#
        )
    };

    // Collapsible recent runs table BELOW the screenshot share frame
    let recent_html = if entries.is_empty() {
        String::new()
    } else {
        let mut rrows = String::new();
        for e in entries.iter().rev().take(25) {
            let mut inp = 0u64;
            let mut cr = 0u64;
            let mut out = 0u64;
            for req in &e.requests {
                inp += req.input_tokens;
                cr += req.cache_read_tokens;
                out += req.output_tokens;
            }
            let target = match e.card.as_deref() {
                Some(c) => format!("{}/{c}", e.thread),
                None => e.thread.clone(),
            };
            let model_disp = e
                .model
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(|s| s.to_string())
                .unwrap_or_else(|| format!("driver:{}", e.driver));
            let tone = outcome_tone(&e.raw_outcome);
            rrows.push_str(&format!(
                r#"<tr>
  <td class="tabular muted">{ts}</td>
  <td>{task}</td>
  <td><code>{target}</code></td>
  <td><code>{model}</code></td>
  <td>{effort}</td>
  <td class="num">{inp}</td>
  <td class="num">{cr}</td>
  <td class="num">{out}</td>
  <td class="num">{wall}</td>
  <td><span class="rr-status-inline {tone}"><span class="rr-dot {tone}"></span>{outcome}</span></td>
</tr>"#,
                ts = e.recorded_at.format("%m-%d %H:%M"),
                task = escape_html(&e.task_type),
                target = escape_html(&target),
                model = escape_html(&model_disp),
                effort = escape_html(e.effort.as_deref().unwrap_or("default")),
                inp = format_tokens(inp),
                cr = format_tokens(cr),
                out = format_tokens(out),
                wall = format_duration_ms(e.wall_ms),
                outcome = escape_html(&e.raw_outcome),
            ));
        }
        format!(
            r#"<details class="stats-recent">
  <summary>Recent runs (showing latest {} of {})</summary>
  <div class="stats-table-wrap">
    <table class="stats-table">
      <thead>
        <tr>
          <th>Time (UTC)</th>
          <th>Task</th>
          <th>Target</th>
          <th>Model</th>
          <th>Effort</th>
          <th class="num">Input</th>
          <th class="num">Cache R</th>
          <th class="num">Output</th>
          <th class="num">Wall</th>
          <th>Outcome</th>
        </tr>
      </thead>
      <tbody>{rrows}</tbody>
    </table>
  </div>
</details>"#,
            entries.len().min(25),
            entries.len(),
        )
    };

    let (audit_bar_html, audit_scripts_html) = if let Some(rep) = audit_report {
        let audit_md = render_audit_markdown(rep);
        let audit_md_payload =
            safe_script_json(&serde_json::to_string(&audit_md).unwrap_or_else(|_| "\"\"".into()));
        let audit_json_payload =
            safe_script_json(&serde_json::to_string_pretty(rep).unwrap_or_else(|_| "{}".into()));
        let blocker_ct = rep.integrity_errors.len() + rep.open_blockers.len();
        let status_tone = if blocker_ct > 0 { "warning" } else { "success" };
        let blocker_lbl = if blocker_ct == 1 {
            "1 open blocker".to_string()
        } else {
            format!("{blocker_ct} open blockers")
        };
        let bar = format!(
            r#"<div class="stats-audit-bar" aria-label="Hand-off audit dossier">
      <div class="stats-audit-meta">
        <span class="rr-status-inline {status_tone}"><span class="rr-dot {status_tone}"></span>Hand-off audit</span>
        <span class="small muted tabular">{hv}/{total} human-verified &middot; {blocker_lbl} &middot; commit <code>{git}</code> &middot; root <code>{root}</code></span>
      </div>
      <div class="stats-actions">
        <button type="button" title="Copy Merkle-bound hand-off audit dossier (Markdown)" onclick="copyStatsPayload(this, 'stats-audit-md-payload', true)">Copy Audit Markdown</button>
        <button type="button" title="Copy Merkle-bound hand-off audit dossier (JSON)" onclick="copyStatsPayload(this, 'stats-audit-json-payload', false)">Copy Audit JSON</button>
      </div>
    </div>"#,
            hv = rep.counts.tier_2_clean_human_verified,
            total = rep.counts.total_active_claims,
            git = escape_html(&rep.git.summary),
            root = escape_html(&rep.short_math_root),
        );
        let scripts = format!(
            r#"<script type="application/json" id="stats-audit-md-payload">{audit_md_payload}</script>
  <script type="application/json" id="stats-audit-json-payload">{audit_json_payload}</script>"#
        );
        (bar, scripts)
    } else {
        (String::new(), String::new())
    };

    let body = format!(
        r#"<main class="stats-shell">
  <div class="stats-inner">
    <div class="stats-toolbar">
      <div class="stats-toolbar-left">
        <div class="settings-scope-bar" aria-label="Stats scope">
          <a href="/stats?t={slug_esc}&amp;scope=all&amp;detail={detail_param}" class="{all_cls}">All threads ({n_threads})</a>
          <a href="/stats?t={slug_esc}&amp;scope=thread&amp;detail={detail_param}" class="{th_cls}">This thread ({slug_esc})</a>
        </div>
        <div class="settings-scope-bar" aria-label="Detail level">
          <a href="/stats?t={slug_esc}&amp;scope={scope_param}&amp;detail=summary" class="{sum_cls}">Summary</a>
          <a href="/stats?t={slug_esc}&amp;scope={scope_param}&amp;detail=full" class="{det_cls}">Detailed</a>
        </div>
      </div>
      <div class="stats-actions">
        <button type="button" title="Copy full Markdown report including advanced metrics" onclick="copyStatsPayload(this, 'stats-md-payload', true)">Copy Markdown</button>
        <button type="button" title="Copy full JSON snapshot including advanced metrics" onclick="copyStatsPayload(this, 'stats-json-payload', false)">Copy JSON</button>
      </div>
    </div>

    <section class="stats-share-frame" aria-label="Shareable stats snapshot">
      <div class="stats-frame-head">
        <div>
          <h1>{proj}</h1>
          <p>{scope_esc} &middot; {generated_date}</p>
        </div>
        <span class="stats-frame-mark small muted">autocrank</span>
      </div>

      <div class="stats-section">
        <div class="stats-sec-head">
          <h2>Epistemic progress</h2>
          <span class="small muted">{cards_sub}</span>
        </div>
        <div class="stats-kpi-grid">
          <div class="stats-kpi">
            <div class="stats-kpi-lbl">Active cards</div>
            <div class="stats-kpi-val tabular">{active_cards}</div>
            <div class="stats-kpi-sub">{claims} claims</div>
          </div>
          <div class="stats-kpi">
            <div class="stats-kpi-lbl">Clean green</div>
            <div class="stats-kpi-val tabular {clean_tone}">{clean_green}</div>
            <div class="stats-kpi-sub tabular">{clean_sub}</div>
          </div>
          <div class="stats-kpi">
            <div class="stats-kpi-lbl">Referee gaps</div>
            <div class="stats-kpi-val tabular {gap_tone}">{ref_gap}</div>
            <div class="stats-kpi-sub">open on current hash</div>
          </div>
          <div class="stats-kpi">
            <div class="stats-kpi-lbl">Falsified / broken</div>
            <div class="stats-kpi-val tabular {broken_tone}">{broken_count}</div>
            <div class="stats-kpi-sub">{broken_sub}</div>
          </div>
          <div class="stats-kpi">
            <div class="stats-kpi-lbl">In queue</div>
            <div class="stats-kpi-val tabular">{queue_count}</div>
            <div class="stats-kpi-sub">pending verification</div>
          </div>
          <div class="stats-kpi">
            <div class="stats-kpi-lbl">Passing checks</div>
            <div class="stats-kpi-val tabular">{passing_checks}/{bound_checks}</div>
            <div class="stats-kpi-sub tabular">{checks_sub}</div>
          </div>
        </div>
        {bar_html}
      </div>

      {ledger_section}
      {advanced_html}
    </section>

    {audit_bar_html}
    {copy_hint}
    {recent_html}
  </div>
  <script type="application/json" id="stats-md-payload">{md_script_payload}</script>
  <script type="application/json" id="stats-json-payload">{json_script_payload}</script>
  {audit_scripts_html}
  <script>
    function copyStatsPayload(btn, id, unwrapJsonString) {{
      var el = document.getElementById(id);
      if (!el) return;
      var text = el.textContent || "";
      if (unwrapJsonString) {{
        try {{ text = JSON.parse(text); }} catch (_) {{}}
      }}
      var orig = btn.textContent;
      function done() {{
        btn.textContent = "Copied";
        setTimeout(function () {{ btn.textContent = orig; }}, 1600);
      }}
      if (navigator.clipboard && typeof navigator.clipboard.writeText === "function") {{
        navigator.clipboard.writeText(text).then(done, function () {{
          fallbackCopy(text); done();
        }});
      }} else {{
        fallbackCopy(text); done();
      }}
      function fallbackCopy(val) {{
        var ta = document.createElement("textarea");
        ta.value = val;
        ta.style.position = "fixed";
        ta.style.opacity = "0";
        document.body.appendChild(ta);
        ta.select();
        try {{ document.execCommand("copy"); }} catch (_) {{}}
        document.body.removeChild(ta);
      }}
    }}
  </script>
</main>"#,
        n_threads = ws.threads.len(),
        proj = escape_html(&ws.config.name),
        scope_esc = escape_html(&scope_label),
        active_cards = ws_stats.active_cards,
        claims = ws_stats.claims,
        clean_green = ws_stats.clean_green,
        ref_gap = ws_stats.referee_gap,
        passing_checks = ws_stats.passing_checks,
        bound_checks = ws_stats.bound_checks,
    );

    page_shell(
        ws,
        td,
        "stats",
        &format!("Stats · {}", ws.config.name),
        AccessMode::LocalEdit,
        csrf_token,
        &body,
    )
}
