use crate::markdown::escape_html;
use crate::web::types::{AccessMode, percent_encode_query};

/// View parameters for a live job stream bar attached to a Workbench card.
#[derive(Debug, Clone, Copy)]
pub struct ActiveJobView<'a> {
    pub id: &'a str,
    pub auto_refresh: bool,
    pub cancellable: bool,
}

pub(super) fn render_workbench_job_stream(
    active_job: Option<ActiveJobView<'_>>,
    thread_slug: &str,
    card_id: &str,
    mode: AccessMode,
) -> String {
    let Some(job) = active_job else {
        return String::new();
    };
    let jid_esc = escape_html(&job.id.replace(['\r', '\n'], " "));
    let encoded_jid = percent_encode_query(job.id);
    let stream_url = escape_html(&format!("/api/jobs/{encoded_jid}/stream"));
    let card_url = escape_html(&format!(
        "/t/{}/c/{}",
        percent_encode_query(thread_slug),
        percent_encode_query(card_id)
    ));
    let slug_esc = escape_html(thread_slug);
    let cid_esc = escape_html(card_id);
    let auto_refresh_attr = if job.auto_refresh { "1" } else { "0" };
    let cancel_btn = if job.cancellable && !mode.is_read_only() {
        let cancel_url = escape_html(&format!("/api/jobs/{encoded_jid}/cancel"));
        format!(
            r#"<button type="button" id="job-live-cancel" class="btn-danger ctrl-sm" data-job-cancel-url="{cancel_url}">Cancel</button>"#
        )
    } else {
        String::new()
    };
    format!(
        r#"<div style="flex:0 0 auto;border-bottom:1px solid var(--border);background:var(--surface)">
  <div class="col-bar">
    <span>Live job stream (<code>{jid_esc}</code>)</span>
    <span style="display:inline-flex;align-items:center;gap:10px">
      <span id="job-live-status">Running...</span>
      {cancel_btn}
      <a id="job-live-refresh" class="btn ctrl-sm" href="/t/{slug_esc}/c/{cid_esc}" hidden>Refresh card</a>
    </span>
  </div>
  <pre id="job-live-log" class="log-out" style="min-height:80px;max-height:220px" data-job-stream-url="{stream_url}" data-job-auto-refresh="{auto_refresh_attr}" data-job-redirect-url="{card_url}"></pre>
</div>"#
    )
}
