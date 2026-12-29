//! Pure leaf web types, encoding helpers, and ETag matching with zero Axum or server-state
//! dependencies so `web::urls`, `web::assets`, and `web::views::*` stay strictly below
//! `web::state` and `web::http`.

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AccessMode {
    LocalEdit,
    ReadOnly,
    StaticExport {
        include_pdfs: bool,
        include_notes: bool,
    },
}

impl AccessMode {
    pub fn is_read_only(self) -> bool {
        matches!(self, AccessMode::ReadOnly | AccessMode::StaticExport { .. })
    }

    pub fn is_static_export(self) -> bool {
        matches!(self, AccessMode::StaticExport { .. })
    }

    pub fn static_omits_library_pdfs(self) -> bool {
        matches!(
            self,
            AccessMode::StaticExport {
                include_pdfs: false,
                ..
            }
        )
    }

    pub fn static_omits_notes(self) -> bool {
        matches!(
            self,
            AccessMode::StaticExport {
                include_notes: false,
                ..
            }
        )
    }
}

/// Compact SSR summary for the global `#swarm-strip` bar so active or undismissed cook/swarm
/// waves render pre-paint without shifting the workspace down after an async status fetch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwarmStripSummary {
    pub tone: &'static str,
    pub churning: bool,
    pub title: String,
    pub meta: String,
}

impl SwarmStripSummary {
    pub fn from_snapshot(run: &crate::swarm::SwarmRunSnapshot) -> Option<Self> {
        use crate::swarm::SwarmCardPhase as P;
        if run.cards.is_empty() {
            return None;
        }
        let total = run.cards.len();
        let (mut active_ct, mut done_ct, mut landed_ct, mut passed_ct, mut review_ct) =
            (0, 0, 0, 0, 0);
        let (
            mut gap_ct,
            mut abstained_ct,
            mut conflict_ct,
            mut falsified_ct,
            mut failed_ct,
            mut cancelled_ct,
        ) = (0, 0, 0, 0, 0, 0);
        for c in &run.cards {
            if c.phase.is_active() {
                active_ct += 1;
            } else {
                done_ct += 1;
                match c.phase {
                    P::Landed => landed_ct += 1,
                    P::Passed => passed_ct += 1,
                    P::ReviewRequired => review_ct += 1,
                    P::Gap => gap_ct += 1,
                    P::Abstained => abstained_ct += 1,
                    P::Conflict => conflict_ct += 1,
                    P::Falsified => falsified_ct += 1,
                    P::BudgetExhausted | P::Failed => failed_ct += 1,
                    P::Cancelled => cancelled_ct += 1,
                    _ => {}
                }
            }
        }
        let is_single = total == 1;
        let single_card = if is_single {
            if !run.cards[0].card.is_empty() {
                run.cards[0].card.as_str()
            } else if !run.cards[0].key.is_empty() {
                run.cards[0].key.as_str()
            } else {
                "card"
            }
        } else {
            ""
        };
        let single_open_up = is_single && !run.cards[0].open_upstream_deps.is_empty();
        if run.active {
            return Some(Self {
                tone: "live",
                churning: true,
                title: if is_single {
                    format!("Cooking {single_card}")
                } else {
                    "Cooking frontier".to_string()
                },
                meta: format!("{active_ct} active \u{00b7} {done_ct}/{total} done"),
            });
        }
        let ok_ct = landed_ct + passed_ct;
        if ok_ct == total {
            let meta = if landed_ct == total {
                if single_open_up {
                    "landed (DEPS)".to_string()
                } else {
                    format!("{landed_ct}/{total} landed")
                }
            } else if passed_ct == total {
                if single_open_up {
                    "passed (DEPS)".to_string()
                } else {
                    format!("{passed_ct}/{total} passed")
                }
            } else {
                format!("{landed_ct} landed \u{00b7} {passed_ct} passed")
            };
            return Some(Self {
                tone: "success",
                churning: false,
                title: if is_single {
                    format!("Cook complete \u{00b7} {single_card}")
                } else {
                    "Cook complete".to_string()
                },
                meta,
            });
        }
        let mut summary = Vec::new();
        for (n, lbl) in [
            (landed_ct, "landed"),
            (passed_ct, "passed"),
            (review_ct, "review"),
            (falsified_ct, "falsified"),
            (failed_ct, "failed"),
            (gap_ct, "gap"),
            (abstained_ct, "abstained"),
            (conflict_ct, "conflict"),
        ] {
            if n > 0 {
                summary.push(format!("{n} {lbl}"));
            }
        }
        if cancelled_ct > 0 && cancelled_ct < total {
            summary.push(format!("{cancelled_ct} cancelled"));
        }
        if failed_ct > 0 || falsified_ct > 0 {
            return Some(Self {
                tone: "error",
                churning: false,
                title: if is_single {
                    format!("Cook failed \u{00b7} {single_card}")
                } else {
                    "Cook failed".to_string()
                },
                meta: summary.join(" \u{00b7} "),
            });
        }
        if review_ct > 0 || gap_ct > 0 || abstained_ct > 0 || conflict_ct > 0 {
            let title = if review_ct > 0 {
                "Cook finished \u{00b7} review required"
            } else {
                "Cook finished \u{00b7} needs attention"
            };
            return Some(Self {
                tone: "warning",
                churning: false,
                title: title.to_string(),
                meta: summary.join(" \u{00b7} "),
            });
        }
        Some(Self {
            tone: "muted",
            churning: false,
            title: if is_single {
                format!("Cook cancelled \u{00b7} {single_card}")
            } else {
                "Cook cancelled".to_string()
            },
            meta: format!("{ok_ct}/{total} completed"),
        })
    }
}

/// Per-request shell chrome passed into full-page SSR renderers so `page_shell`
/// stays pure with zero blocking Git subprocesses on Tokio worker threads.
#[derive(Debug, Clone)]
pub struct PageChrome<'a> {
    pub mode: AccessMode,
    pub csrf_token: &'a str,
    pub sync_indicator: crate::sync::SyncNavIndicator,
    pub swarm_strip: Option<SwarmStripSummary>,
    pub board_attention: Option<String>,
}

impl<'a> PageChrome<'a> {
    pub const fn new(
        mode: AccessMode,
        csrf_token: &'a str,
        sync_indicator: crate::sync::SyncNavIndicator,
    ) -> Self {
        Self {
            mode,
            csrf_token,
            sync_indicator,
            swarm_strip: None,
            board_attention: None,
        }
    }

    pub fn with_swarm_strip(mut self, swarm_strip: Option<SwarmStripSummary>) -> Self {
        self.swarm_strip = swarm_strip;
        self
    }

    pub fn with_board_attention(mut self, summary: Option<String>) -> Self {
        self.board_attention = summary;
        self
    }

    pub fn with_thread_board_attention(
        self,
        thread_slug: &str,
        ws_eval: &crate::merkle::WorkspaceEvaluation,
    ) -> Self {
        let summary = thread_board_attention_summary(thread_slug, ws_eval);
        self.with_board_attention(summary)
    }

    pub const fn local_edit(
        csrf_token: &'a str,
        sync_indicator: crate::sync::SyncNavIndicator,
    ) -> Self {
        Self::new(AccessMode::LocalEdit, csrf_token, sync_indicator)
    }

    #[cfg(test)]
    pub const fn static_export(include_pdfs: bool) -> Self {
        Self::static_export_with_notes(include_pdfs, false)
    }

    pub const fn static_export_with_notes(include_pdfs: bool, include_notes: bool) -> Self {
        Self::new(
            AccessMode::StaticExport {
                include_pdfs,
                include_notes,
            },
            "",
            crate::sync::SyncNavIndicator::Clean,
        )
    }
}

/// Summarize Board attention items (failed checks/gaps, stale claims, suspect sources) for a
/// thread so the topbar `Board` link can display a quiet ambient dot without loud banners.
pub fn thread_board_attention_summary(
    thread_slug: &str,
    ws_eval: &crate::merkle::WorkspaceEvaluation,
) -> Option<String> {
    use crate::model::{EpistemicState, TaintCategory};
    let te = ws_eval.threads.get(thread_slug)?;
    let mut stale = 0usize;
    let mut failed = 0usize;
    let mut suspect = 0usize;
    for st in te.states.values() {
        if st.state == EpistemicState::Stale {
            stale += 1;
        }
        if st.has_failed_check
            || matches!(
                st.state,
                EpistemicState::Falsified | EpistemicState::RefereeGap | EpistemicState::Cycle
            )
        {
            failed += 1;
        }
        if st
            .taint_entries
            .iter()
            .any(|t| t.category == TaintCategory::SuspectSource)
        {
            suspect += 1;
        }
    }
    let mut parts = Vec::new();
    if failed > 0 {
        parts.push(format!("{failed} gap/failed"));
    }
    if stale > 0 {
        parts.push(format!("{stale} stale"));
    }
    if suspect > 0 {
        parts.push(format!("{suspect} suspect"));
    }
    if parts.is_empty() {
        None
    } else {
        Some(format!("Board attention: {}", parts.join(" · ")))
    }
}

#[derive(Debug, Clone)]
pub struct SyncWebReport {
    pub ok: bool,
    pub paused_on_conflict: bool,
    pub headline: String,
    pub committed_message: Option<String>,
    pub auto_resolved: Vec<String>,
    pub warnings: Vec<String>,
    pub skipped_files: Vec<(String, String)>,
    pub changelog: crate::sync::SyncChangelog,
}

#[derive(Debug, Clone, serde::Serialize)]
pub struct ActiveJobInfo {
    pub job_id: String,
    /// Mono stage code (e.g. `"REF"`, `"REF 2"`, `"CHK"`).
    pub stage_code: String,
    /// Raw driver or model identifier (formatted short vs full at view time).
    pub model_raw: String,
    /// Unix epoch milliseconds when the job started.
    pub started_ms: i64,
}

impl ActiveJobInfo {
    pub fn new(job_id: String, stage_code: String, model_raw: String) -> Self {
        Self {
            job_id,
            stage_code,
            model_raw,
            started_ms: chrono::Utc::now().timestamp_millis(),
        }
    }
}

impl From<String> for ActiveJobInfo {
    fn from(job_id: String) -> Self {
        Self::new(job_id, "REF".to_string(), "referee".to_string())
    }
}

impl From<&str> for ActiveJobInfo {
    fn from(job_id: &str) -> Self {
        Self::from(job_id.to_string())
    }
}

pub(crate) fn percent_encode_query(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// Escape serialized JSON for safe embedding inside `<script>` elements (blocking `</script>`,
/// `<!--`, and ES5 line-separator syntax breaks).
pub(crate) fn escape_json_for_script(raw: &str) -> String {
    raw.replace('<', "\\u003c")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

/// Serialize `value` as JSON safe for direct embedding inside `<script>` tags.
pub(crate) fn json_for_script<T: serde::Serialize>(value: &T) -> String {
    let raw = serde_json::to_string(value).unwrap_or_else(|_| "null".into());
    escape_json_for_script(&raw)
}

pub(crate) fn etag_matches(if_none_match: &str, etag: &str) -> bool {
    fn norm(s: &str) -> &str {
        let t = s.trim();
        t.strip_prefix("W/").unwrap_or(t)
    }
    let target = norm(etag);
    if_none_match
        .split(',')
        .any(|part| part.trim() == "*" || norm(part) == target)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LabTouchpointKind {
    Warning,
    Card,
    Notation,
}

#[derive(Debug, Clone)]
pub struct LabTouchpointItem {
    pub kind: LabTouchpointKind,
    pub key: String,
    pub label: String,
    pub meta: String,
    pub href: String,
    pub peek_url: Option<String>,
    pub tone: &'static str,
}

#[derive(Debug, Clone)]
pub struct LabAssetItem {
    pub rel: String,
    pub ext: String,
    pub mtime_ms: u64,
    pub size_bytes: u64,
    pub referenced: bool,
    pub rev_count: usize,
    pub can_revert: bool,
}

#[derive(Debug, Clone)]
pub struct LabScriptItem {
    pub rel: String,
    pub ext: String,
    pub size_bytes: u64,
    pub preview: String,
    pub run_cmd: String,
    pub runnable: bool,
}

#[derive(Debug, Clone)]
pub struct LabStagedBanner {
    pub row_count: usize,
    pub plan_json: String,
    pub preview_json: Option<String>,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct ActiveCardJob {
    pub job_id: String,
    pub label: String,
    pub cancellable: bool,
}

#[derive(Debug, Clone, Default, serde::Serialize)]
pub struct CardModalActiveJobs {
    pub referee: Option<ActiveCardJob>,
    pub fidelity: Option<ActiveCardJob>,
    pub checks: std::collections::BTreeMap<String, String>,
}
