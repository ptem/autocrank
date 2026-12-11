use super::shell::{AccessMode, page_shell};
use crate::drivers::{
    DriverConfig, DriversFile, dev_driver_unattended_flag_description, runnable_drivers,
};
use crate::markdown::escape_html;
use crate::model::Lifecycle;
use crate::workspace::{ThreadData, Workspace};

pub fn render_runs_page(
    ws: &Workspace,
    td: &ThreadData,
    drivers: &DriversFile,
    active_job_id: Option<&str>,
    mode: AccessMode,
    csrf_token: &str,
) -> String {
    let slug = escape_html(&td.slug);
    let mut claim_opts = format!(r#"<option value="">Auto-select in thread ({slug})</option>"#);
    for (id, doc) in &td.claims {
        if doc.frontmatter.lifecycle == Lifecycle::Active {
            claim_opts.push_str(&format!(
                r#"<option value="{id}">Single claim: {title}</option>"#,
                id = escape_html(id),
                title = escape_html(&doc.frontmatter.title)
            ));
        }
    }

    let runnable = runnable_drivers(drivers);
    let eff = crate::settings::load_effective_settings(ws);
    let default_dev = eff.default_dev_driver.as_deref().unwrap_or("");
    let default_ref = eff.default_referee_driver.as_deref().unwrap_or("");
    let mut cli_opts = String::new();
    let mut ref_opts = String::new();
    for (name, cfg) in &runnable {
        let ne = escape_html(name);
        let dev_sel = if *name == default_dev {
            " selected"
        } else {
            ""
        };
        let ref_sel = if *name == default_ref {
            " selected"
        } else {
            ""
        };
        match cfg {
            DriverConfig::Cli { .. } => {
                let flag_attr = dev_driver_unattended_flag_description(cfg)
                    .map(|f| format!(r#" data-unattended-flag="{}""#, escape_html(f)))
                    .unwrap_or_default();
                cli_opts.push_str(&format!(
                    r#"<option value="{ne}"{flag_attr}{dev_sel}>{ne} (official CLI)</option>"#
                ));
                ref_opts.push_str(&format!(
                    r#"<option value="{ne}"{ref_sel}>{ne} (official CLI)</option>"#
                ));
            }
            DriverConfig::OpenAiCompat {
                base_url, model, ..
            } => {
                ref_opts.push_str(&format!(
                    r#"<option value="{ne}"{ref_sel}>{ne} ({model} @ {base_url})</option>"#,
                    model = escape_html(model),
                    base_url = escape_html(base_url)
                ));
            }
            DriverConfig::Anthropic { model, .. } => {
                ref_opts.push_str(&format!(
                    r#"<option value="{ne}"{ref_sel}>{ne} ({model})</option>"#,
                    model = escape_html(model)
                ));
            }
        }
    }

    let cook_launch_body = if cli_opts.is_empty() || ref_opts.is_empty() {
        r#"<div class="small muted" style="line-height:1.6">
  <p style="margin:0 0 8px">No runnable CLI driver detected in <code>PATH</code> (expected <code>claude</code>, <code>codex</code>, <code>agy</code>, or <code>gemini</code>).</p>
  <p style="margin:0">Run <code>autocrank doctor</code> to inspect available drivers, or work interactively by pointing Claude Code or Antigravity at this repository.</p>
</div>"#
            .to_string()
    } else {
        let consent_block = if eff.allow_unattended_workers {
            String::new()
        } else {
            r#"<div id="cook-consent-box" class="cb-worker-consent" hidden>
            <label class="cb-worker-consent-label">
              <input type="checkbox" id="cook-consent-chk" name="allow_unattended" value="1" />
              <span>Allow unattended worker edits &amp; shell checks in isolated git worktrees for this workspace</span>
            </label>
            <div id="cook-consent-detail" class="cb-worker-consent-detail"></div>
          </div>
          <script>
            (function () {
              var sel = document.getElementById("cook-dev-driver");
              var box = document.getElementById("cook-consent-box");
              var chk = document.getElementById("cook-consent-chk");
              var det = document.getElementById("cook-consent-detail");
              var btn = document.getElementById("cook-submit-btn");
              function sync() {
                if (!sel || !box) return;
                var opt = sel.options[sel.selectedIndex];
                var flag = opt ? (opt.getAttribute("data-unattended-flag") || "") : "";
                var need = Boolean(flag);
                box.hidden = !need;
                if (need && det) {
                  det.textContent = "Passes `" + flag + "`. Saved locally in .autocrank/local.toml (not committed); revoke anytime in Settings.";
                }
                if (btn) btn.disabled = need && !(chk && chk.checked);
              }
              if (sel) sel.addEventListener("change", sync);
              if (chk) chk.addEventListener("change", sync);
              sync();
            })();
          </script>"#
                .to_string()
        };
        format!(
            r#"<form method="post" action="/t/{slug}/cook" class="form-stack">
          <input type="hidden" name="csrf" value="{csrf}" />
          <label>Target scope
            <select name="claim">{claim_opts}</select>
          </label>
          <label>Max steps (1-12)
            <input type="number" name="max_steps" min="1" max="12" value="4" />
          </label>
          <label>Per-step timeout (minutes)
            <input type="number" name="timeout_mins" min="1" max="60" value="20" />
          </label>
          <label>Develop / falsify driver (official CLI)
            <select name="dev_driver" id="cook-dev-driver">{cli_opts}</select>
          </label>
          <label>Referee driver (fresh context; CLI, API, or local Ollama)
            <select name="referee_driver">{ref_opts}</select>
          </label>
          {consent_block}
          <button type="submit" id="cook-submit-btn" class="primary">Start bounded cook run</button>
        </form>"#,
            csrf = escape_html(csrf_token)
        )
    };

    let stream_js = if let Some(jid) = active_job_id {
        format!(
            r#"<script>
  (function () {{
    var pre = document.getElementById("cook-stream-log");
    var st = document.getElementById("cook-stream-status");
    var es = new EventSource("/api/jobs/{jid}/stream");
    es.onmessage = function (e) {{
      pre.textContent += e.data + "\n";
      pre.scrollTop = pre.scrollHeight;
      if (e.data.indexOf("[done]") === 0) {{
        if (st) st.textContent = "Finished";
        es.close();
      }} else if (e.data.indexOf("[error]") === 0) {{
        if (st) st.textContent = "Failed";
        es.close();
      }}
    }};
    es.onerror = function () {{
      es.close();
      if (st && st.textContent.indexOf("Streaming") === 0) st.textContent = "Stream closed";
    }};
  }})();
</script>"#,
            jid = escape_html(jid)
        )
    } else {
        String::new()
    };

    let body_inner = format!(
        r#"<div class="wide-page"><div class="wide-inner">
  <div style="display:flex;justify-content:space-between;align-items:baseline;margin-bottom:14px">
    <h1 style="font-size:17px;margin:0">Bounded cook runner</h1>
    <span class="small muted">Isolated git worktree; forced checks + fresh-context referee after every develop step.</span>
  </div>
  <div class="cook-grid">
    <div class="pane">
      <div class="pane-head"><span>Runner stream (SSE)</span><span id="cook-stream-status" class="muted">{job_status}</span></div>
      <pre id="cook-stream-log" class="log-out" style="min-height:360px">{initial_msg}</pre>
    </div>
    <div class="pane">
      <div class="pane-head"><span>Launch bounded run</span></div>
      <div class="pane-body">
        {cook_launch_body}
      </div>
    </div>
  </div>
  {stream_js}
</div></div>"#,
        job_status = active_job_id.map_or_else(
            || "Idle".into(),
            |j| format!("Streaming {}", escape_html(j))
        ),
        initial_msg = if active_job_id.is_some() {
            "Connecting to live job stream...\n"
        } else {
            "No active cook job.\n"
        },
    );

    page_shell(
        ws,
        td,
        "runs",
        &format!("{} — Cook", td.slug),
        mode,
        csrf_token,
        &body_inner,
    )
}
