use crate::drivers::{DriverInvocation, TokenUsage};
use anyhow::Result;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

pub const LEDGER_SCHEMA_VERSION: u32 = 1;

static RUN_SEQ: AtomicU64 = AtomicU64::new(1);

pub fn new_run_id() -> String {
    let seq = RUN_SEQ.fetch_add(1, Ordering::Relaxed);
    let ms = Utc::now().timestamp_millis();
    format!("{}-{seq}-{}", std::process::id(), ms % 1_000_000)
}

/// Compact, local-only per-invocation run record stored under gitignored `.ledger/runs/*.json`.
/// Captures raw per-request token counts and outcomes with zero dollar-cost assumptions.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RunLedgerEntry {
    pub schema_version: u32,
    pub run_id: String,
    pub recorded_at: DateTime<Utc>,
    /// e.g. `"referee" | "fix" | "develop" | "falsify" | "manuscript_verify"`
    pub task_type: String,
    pub role: String,
    pub thread: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim_hash_before: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub claim_hash_after: Option<String>,
    pub driver: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub effort: Option<String>,
    pub harness: String,
    #[serde(default)]
    pub requests: Vec<TokenUsage>,
    pub wall_ms: u64,
    pub raw_outcome: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub policy_flags: Vec<String>,
}

#[allow(clippy::too_many_arguments)]
pub fn build_ledger_entry(
    task_type: &str,
    role: &str,
    thread: &str,
    card: Option<&str>,
    claim_hash_before: Option<&str>,
    claim_hash_after: Option<&str>,
    driver: &str,
    effort: Option<&str>,
    raw_outcome: &str,
    inv: &DriverInvocation,
) -> RunLedgerEntry {
    RunLedgerEntry {
        schema_version: LEDGER_SCHEMA_VERSION,
        run_id: new_run_id(),
        recorded_at: Utc::now(),
        task_type: task_type.to_string(),
        role: role.to_string(),
        thread: thread.to_string(),
        card: card.map(|s| s.to_string()),
        claim_hash_before: claim_hash_before.map(|s| s.to_string()),
        claim_hash_after: claim_hash_after.map(|s| s.to_string()),
        driver: driver.to_string(),
        model: inv.model.clone(),
        effort: effort.map(|s| s.to_string()),
        harness: inv.harness.clone(),
        requests: inv.requests.clone(),
        wall_ms: inv.wall_ms,
        raw_outcome: raw_outcome.to_string(),
        policy_flags: inv.policy_flags.clone(),
    }
}

pub fn ledger_runs_dir(ws_root: &Path) -> PathBuf {
    ws_root.join(".ledger").join("runs")
}

/// Ensures `.ledger/` is listed in `.git/info/exclude` (local-only ignore) so existing repos
/// never show `.ledger/runs/*.json` as untracked in `git status`.
pub fn ensure_ledger_git_exclude(ws_root: &Path) {
    let info_dir = ws_root.join(".git").join("info");
    if !info_dir.is_dir() {
        return;
    }
    let exclude = info_dir.join("exclude");
    let existing = fs::read_to_string(&exclude).unwrap_or_default();
    if existing.lines().any(|l| l.trim() == ".ledger/") {
        return;
    }
    let mut updated = existing;
    if !updated.is_empty() && !updated.ends_with('\n') {
        updated.push('\n');
    }
    updated.push_str(".ledger/\n");
    let _ = fs::write(&exclude, updated);
}

pub fn write_run_ledger_entry(ws_root: &Path, entry: &RunLedgerEntry) -> Result<PathBuf> {
    let dir = ledger_runs_dir(ws_root);
    fs::create_dir_all(&dir)?;
    ensure_ledger_git_exclude(ws_root);
    let ts = entry.recorded_at.format("%Y%m%dT%H%M%SZ");
    let fname = format!("{ts}-{}.json", entry.run_id);
    let dest = dir.join(&fname);
    let tmp = dir.join(format!(".{fname}.tmp"));
    let body = serde_json::to_string_pretty(entry)?;
    fs::write(&tmp, body)?;
    fs::rename(&tmp, &dest)?;
    Ok(dest)
}

/// Best-effort ledger write: never fails a math verification command because local telemetry could not write.
pub fn record_run_ledger_best_effort(ws_root: &Path, entry: &RunLedgerEntry) {
    let _ = write_run_ledger_entry(ws_root, entry);
}

pub fn load_run_ledger(ws_root: &Path, thread_filter: Option<&str>) -> Vec<RunLedgerEntry> {
    let dir = ledger_runs_dir(ws_root);
    let Ok(rd) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut entries = Vec::new();
    for item in rd.flatten() {
        let p = item.path();
        if p.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Ok(raw) = fs::read_to_string(&p) else {
            continue;
        };
        let Ok(entry) = serde_json::from_str::<RunLedgerEntry>(&raw) else {
            continue;
        };
        if thread_filter.is_some_and(|tf| entry.thread != tf) {
            continue;
        }
        entries.push(entry);
    }
    entries.sort_by_key(|e| e.recorded_at);
    entries
}

#[derive(Debug, Clone, Serialize)]
pub struct StatsBucket {
    pub task_type: String,
    pub model: String,
    pub effort: String,
    pub runs: usize,
    pub requests: usize,
    pub input_tokens: u64,
    pub cache_write_tokens: u64,
    pub cache_read_tokens: u64,
    pub output_tokens: u64,
    pub total_wall_ms: u64,
    pub outcomes: BTreeMap<String, usize>,
}

#[derive(Debug, Clone, Serialize)]
pub struct LedgerSummary {
    pub total_runs: usize,
    pub total_requests: usize,
    pub total_input_tokens: u64,
    pub total_cache_write_tokens: u64,
    pub total_cache_read_tokens: u64,
    pub total_output_tokens: u64,
    pub total_wall_ms: u64,
    pub buckets: Vec<StatsBucket>,
}

pub fn summarize_ledger(entries: &[RunLedgerEntry]) -> LedgerSummary {
    let mut map: BTreeMap<(String, String, String), StatsBucket> = BTreeMap::new();
    let mut total_requests = 0usize;
    let mut total_input = 0u64;
    let mut total_cache_w = 0u64;
    let mut total_cache_r = 0u64;
    let mut total_output = 0u64;
    let mut total_wall_ms = 0u64;

    for e in entries {
        let model_lbl = e
            .model
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("driver:{}", e.driver));
        let effort_lbl = e
            .effort
            .as_deref()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("default")
            .to_string();
        let key = (e.task_type.clone(), model_lbl.clone(), effort_lbl.clone());
        let bucket = map.entry(key).or_insert_with(|| StatsBucket {
            task_type: e.task_type.clone(),
            model: model_lbl,
            effort: effort_lbl,
            runs: 0,
            requests: 0,
            input_tokens: 0,
            cache_write_tokens: 0,
            cache_read_tokens: 0,
            output_tokens: 0,
            total_wall_ms: 0,
            outcomes: BTreeMap::new(),
        });
        bucket.runs += 1;
        bucket.requests += e.requests.len();
        bucket.total_wall_ms += e.wall_ms;
        *bucket.outcomes.entry(e.raw_outcome.clone()).or_insert(0) += 1;

        total_requests += e.requests.len();
        total_wall_ms += e.wall_ms;
        for req in &e.requests {
            bucket.input_tokens += req.input_tokens;
            bucket.cache_write_tokens += req.cache_write_tokens;
            bucket.cache_read_tokens += req.cache_read_tokens;
            bucket.output_tokens += req.output_tokens;
            total_input += req.input_tokens;
            total_cache_w += req.cache_write_tokens;
            total_cache_r += req.cache_read_tokens;
            total_output += req.output_tokens;
        }
    }

    LedgerSummary {
        total_runs: entries.len(),
        total_requests,
        total_input_tokens: total_input,
        total_cache_write_tokens: total_cache_w,
        total_cache_read_tokens: total_cache_r,
        total_output_tokens: total_output,
        total_wall_ms,
        buckets: map.into_values().collect(),
    }
}

fn fmt_tok(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.2}M", n as f64 / 1_000_000.0)
    } else if n >= 10_000 {
        format!("{:.1}k", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

pub fn render_stats_table(summary: &LedgerSummary, thread_filter: Option<&str>) -> String {
    if summary.total_runs == 0 {
        return match thread_filter {
            Some(t) => {
                format!("No local run ledger entries found for thread `{t}` in `.ledger/runs/`.\n")
            }
            None => "No local run ledger entries found in `.ledger/runs/` yet.\n".to_string(),
        };
    }

    let mut out = String::new();
    match thread_filter {
        Some(t) => out.push_str(&format!("== Local run stats (thread `{t}`) ==\n")),
        None => out.push_str("== Local run stats (.ledger/runs/) ==\n"),
    }
    out.push_str(&format!(
        "{:<18} {:<24} {:<8} {:>4} {:>4} {:>8} {:>8} {:>8} {:>8} {:>7}  {}\n",
        "TASK",
        "MODEL",
        "EFFORT",
        "RUNS",
        "REQS",
        "INPUT",
        "CACHE_W",
        "CACHE_R",
        "OUTPUT",
        "AVG_MS",
        "OUTCOMES"
    ));
    for b in &summary.buckets {
        let avg_ms = if b.runs > 0 {
            b.total_wall_ms / b.runs as u64
        } else {
            0
        };
        let outcomes = b
            .outcomes
            .iter()
            .map(|(k, v)| format!("{k}:{v}"))
            .collect::<Vec<_>>()
            .join(" ");
        out.push_str(&format!(
            "{:<18} {:<24} {:<8} {:>4} {:>4} {:>8} {:>8} {:>8} {:>8} {:>7}  {}\n",
            b.task_type,
            b.model,
            b.effort,
            b.runs,
            b.requests,
            fmt_tok(b.input_tokens),
            fmt_tok(b.cache_write_tokens),
            fmt_tok(b.cache_read_tokens),
            fmt_tok(b.output_tokens),
            avg_ms,
            outcomes
        ));
    }
    let avg_total_ms = if summary.total_runs > 0 {
        summary.total_wall_ms / summary.total_runs as u64
    } else {
        0
    };
    out.push_str(&format!(
        "Total: {} run(s), {} request(s), input={}, cache_write={}, cache_read={}, output={}, avg={}ms\n",
        summary.total_runs,
        summary.total_requests,
        fmt_tok(summary.total_input_tokens),
        fmt_tok(summary.total_cache_write_tokens),
        fmt_tok(summary.total_cache_read_tokens),
        fmt_tok(summary.total_output_tokens),
        avg_total_ms
    ));
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn writes_loads_and_summarizes_local_run_ledger() {
        let dir = tempdir().unwrap();
        let git_info = dir.path().join(".git/info");
        fs::create_dir_all(&git_info).unwrap();

        let inv1 = DriverInvocation {
            text: String::new(),
            requests: vec![TokenUsage {
                input_tokens: 1800,
                cache_write_tokens: 0,
                cache_read_tokens: 0,
                output_tokens: 420,
            }],
            model: Some("claude-opus-4-6".into()),
            harness: "cli:claude".into(),
            wall_ms: 4200,
            warnings: Vec::new(),
            policy_flags: vec![
                "locked_down_referee".into(),
                "disable_prompt_caching".into(),
            ],
        };
        let e1 = build_ledger_entry(
            "referee",
            "referee",
            "t1",
            Some("c1"),
            Some("h1"),
            Some("h1"),
            "claude-code",
            Some("high"),
            "PASS",
            &inv1,
        );
        let p1 = write_run_ledger_entry(dir.path(), &e1).unwrap();
        assert!(p1.is_file());

        // .git/info/exclude must contain .ledger/ automatically
        let exclude = fs::read_to_string(git_info.join("exclude")).unwrap();
        assert!(exclude.lines().any(|l| l.trim() == ".ledger/"));

        let inv2 = DriverInvocation {
            text: String::new(),
            requests: vec![
                TokenUsage {
                    input_tokens: 2000,
                    cache_write_tokens: 0,
                    cache_read_tokens: 0,
                    output_tokens: 300,
                },
                TokenUsage {
                    input_tokens: 500,
                    cache_write_tokens: 0,
                    cache_read_tokens: 0,
                    output_tokens: 100,
                },
            ],
            model: Some("claude-opus-4-6".into()),
            harness: "cli:claude".into(),
            wall_ms: 5800,
            warnings: Vec::new(),
            policy_flags: vec!["parse_retry".into()],
        };
        let e2 = build_ledger_entry(
            "referee",
            "referee",
            "t2",
            Some("c2"),
            Some("h2"),
            Some("h2"),
            "claude-code",
            Some("high"),
            "GAP",
            &inv2,
        );
        write_run_ledger_entry(dir.path(), &e2).unwrap();

        let all = load_run_ledger(dir.path(), None);
        assert_eq!(all.len(), 2);
        let sum = summarize_ledger(&all);
        assert_eq!(sum.total_runs, 2);
        assert_eq!(sum.total_requests, 3);
        assert_eq!(sum.total_input_tokens, 4300);
        assert_eq!(sum.total_output_tokens, 820);
        assert_eq!(sum.buckets.len(), 1);
        assert_eq!(sum.buckets[0].outcomes.get("PASS"), Some(&1));
        assert_eq!(sum.buckets[0].outcomes.get("GAP"), Some(&1));

        let table = render_stats_table(&sum, None);
        assert!(table.contains("claude-opus-4-6"));
        assert!(table.contains("PASS:1"));
        assert!(table.contains("GAP:1"));
        assert!(
            !table.contains('$'),
            "stats table must be token-first, no dollar costs"
        );

        let t1_only = load_run_ledger(dir.path(), Some("t1"));
        assert_eq!(t1_only.len(), 1);
        assert_eq!(t1_only[0].card.as_deref(), Some("c1"));
    }
}
