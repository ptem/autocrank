use super::{
    RowOverrideState, fmt_effort, radio_opt, render_char_cap_ctrl, render_env_char_cap_notice,
    render_inline_row,
};
use crate::manuscript::{
    BibStyle, EqNumbering, ManuscriptFormatConfig, PaperFontSize, PaperMargins, PaperPreset,
    ThmNumbering, load_global_manuscript_format, resolve_manuscript_format,
};
use crate::markdown::escape_html;
use crate::model::{EffortLevel, VerificationMode};
use crate::settings::{
    DriverProbe, format_command_vec, inspect_env_tools, inspect_flake_nix, normalize_theme,
};
use crate::workspace::{ThreadData, Workspace};

fn render_manuscript_format_settings_block(ws: &Workspace, slug: &str, csrf: &str) -> String {
    let global_cfg = load_global_manuscript_format();
    let proj_cfg = ws.config.manuscript_format.clone().unwrap_or_default();
    let eff_global = resolve_manuscript_format(&global_cfg, None, None);

    let build_form = |scope: &str,
                      heading: &str,
                      hint: &str,
                      cfg: &ManuscriptFormatConfig,
                      inh: &crate::manuscript::ResolvedManuscriptFormat|
     -> String {
        let sel = |cur: Option<&str>, v: &str, lbl: &str| -> String {
            let s = if cur == Some(v) { " selected" } else { "" };
            format!(r#"<option value="{v}"{s}>{lbl}</option>"#)
        };
        let p_opts = format!(
            r#"<option value="inherit"{}>Inherit ({})</option>{}{}{}{}"#,
            if cfg.preset.is_none() {
                " selected"
            } else {
                ""
            },
            escape_html(inh.preset.label()),
            sel(
                cfg.preset.map(PaperPreset::as_str),
                "amsart",
                "AMS preprint (arXiv)"
            ),
            sel(
                cfg.preset.map(PaperPreset::as_str),
                "amsjournal",
                "AMS journal (strict)"
            ),
            sel(
                cfg.preset.map(PaperPreset::as_str),
                "article",
                "Standard article"
            ),
            sel(
                cfg.preset.map(PaperPreset::as_str),
                "custom",
                "Custom preamble"
            ),
        );
        let f_opts = format!(
            r#"<option value="inherit"{}>Inherit ({})</option>{}{}{}"#,
            if cfg.font_size.is_none() {
                " selected"
            } else {
                ""
            },
            inh.font_size.as_str(),
            sel(cfg.font_size.map(PaperFontSize::as_str), "10pt", "10pt"),
            sel(cfg.font_size.map(PaperFontSize::as_str), "11pt", "11pt"),
            sel(cfg.font_size.map(PaperFontSize::as_str), "12pt", "12pt"),
        );
        let m_opts = format!(
            r#"<option value="inherit"{}>Inherit ({})</option>{}{}{}{}"#,
            if cfg.margins.is_none() {
                " selected"
            } else {
                ""
            },
            escape_html(inh.margins.label()),
            sel(
                cfg.margins.map(PaperMargins::as_str),
                "default",
                "Preset default"
            ),
            sel(
                cfg.margins.map(PaperMargins::as_str),
                "1in",
                "1 in (6.5 in text)"
            ),
            sel(
                cfg.margins.map(PaperMargins::as_str),
                "1.25in",
                "1.25 in (6.0 in text)"
            ),
            sel(
                cfg.margins.map(PaperMargins::as_str),
                "0.75in",
                "0.75 in (7.0 in text)"
            ),
        );
        let e_opts = format!(
            r#"<option value="inherit"{}>Inherit ({})</option>{}{}"#,
            if cfg.eq_numbering.is_none() {
                " selected"
            } else {
                ""
            },
            inh.eq_numbering.as_str(),
            sel(
                cfg.eq_numbering.map(EqNumbering::as_str),
                "reqno",
                "Right (reqno)"
            ),
            sel(
                cfg.eq_numbering.map(EqNumbering::as_str),
                "leqno",
                "Left (leqno)"
            ),
        );
        let t_opts = format!(
            r#"<option value="inherit"{}>Inherit ({})</option>{}{}{}"#,
            if cfg.thm_numbering.is_none() {
                " selected"
            } else {
                ""
            },
            inh.thm_numbering.as_str(),
            sel(
                cfg.thm_numbering.map(ThmNumbering::as_str),
                "section",
                "By section"
            ),
            sel(
                cfg.thm_numbering.map(ThmNumbering::as_str),
                "subsection",
                "By subsection"
            ),
            sel(
                cfg.thm_numbering.map(ThmNumbering::as_str),
                "global",
                "Global"
            ),
        );
        let b_opts = format!(
            r#"<option value="inherit"{}>Inherit ({})</option>{}{}{}{}"#,
            if cfg.bib_style.is_none() {
                " selected"
            } else {
                ""
            },
            inh.bib_style.as_str(),
            sel(cfg.bib_style.map(BibStyle::as_str), "amsalpha", "amsalpha"),
            sel(cfg.bib_style.map(BibStyle::as_str), "amsplain", "amsplain"),
            sel(cfg.bib_style.map(BibStyle::as_str), "alpha", "alpha"),
            sel(cfg.bib_style.map(BibStyle::as_str), "plain", "plain"),
        );
        let extra = escape_html(cfg.extra_preamble.as_deref().unwrap_or(""));
        format!(
            r#"<form method="post" action="/settings/manuscript-format" class="settings-stack-row" data-shared-form="manuscript-{scope}" data-no-dirty="1" data-search-item="1" data-search-terms="manuscript paper formatting latex tex header preamble amsart article margins page width font size bibliography equation theorem numbering {scope} project.toml global">
  <input type="hidden" name="csrf" value="{csrf}" />
  <input type="hidden" name="thread" value="{slug}" />
  <input type="hidden" name="scope" value="{scope}" />
  <div class="settings-subhead-row">
    <strong class="small">{heading}</strong>
    <span class="small muted">{hint}</span>
  </div>
  <div class="settings-grid-2">
    <label class="settings-field"><span>Document class preset</span><select name="preset">{p_opts}</select></label>
    <label class="settings-field"><span>Font size</span><select name="font_size">{f_opts}</select></label>
    <label class="settings-field"><span>Page margins</span><select name="margins">{m_opts}</select></label>
    <label class="settings-field"><span>Equation numbering</span><select name="eq_numbering">{e_opts}</select></label>
    <label class="settings-field"><span>Theorem numbering</span><select name="thm_numbering">{t_opts}</select></label>
    <label class="settings-field"><span>Bibliography style</span><select name="bib_style">{b_opts}</select></label>
  </div>
  <label class="settings-field"><span>Extra preamble lines</span><textarea name="extra_preamble" rows="2" class="mono" placeholder="\usepackage{{microtype}}">{extra}</textarea></label>
  <div class="settings-shared-actions">
    <button type="button" data-settings-discard="manuscript-{scope}" hidden>Discard</button>
    <button type="submit">Save {scope} formatting</button>
  </div>
</form>"#
        )
    };

    let builtin_defaults = crate::manuscript::ResolvedManuscriptFormat::default();
    let proj_form = build_form(
        "project",
        "Project default (project.toml)",
        "Shared in Git across collaborators; overrides personal global defaults.",
        &proj_cfg,
        &eff_global,
    );
    let global_form = build_form(
        "global",
        "Personal global default (~/.config/autocrank/manuscript.toml)",
        "Used whenever project.toml and paper.toml leave a formatting field unset.",
        &global_cfg,
        &builtin_defaults,
    );

    format!(
        r#"  <div class="settings-group-block" data-search-group="1">
    <div class="settings-subhead">Paper formatting <code class="settings-subhead-code">TeX &amp; Typst</code></div>
    {proj_form}
    {global_form}
  </div>"#
    )
}

pub(super) fn render_workspace_panel(
    ws: &Workspace,
    drivers: &[DriverProbe],
    slug: &str,
    csrf: &str,
    is_active: bool,
) -> String {
    let hidden = if is_active { "" } else { " hidden" };
    let ws_theme = normalize_theme(ws.config.theme.as_deref()).unwrap_or_else(|| "default".into());
    let ws_theme_ctrl = format!(
        r#"<div class="settings-radio-group">{}{}</div>"#,
        radio_opt("theme", "default", "Default", ws_theme != "balmer", None),
        radio_opt(
            "theme",
            "balmer",
            "Hydrogen Balmer",
            ws_theme == "balmer",
            None
        ),
    );
    let build_ws_drv_opts = |sel_name: Option<&str>| -> String {
        let mut out = format!(
            r#"<option value=""{}>None</option>"#,
            if sel_name.is_none() { " selected" } else { "" }
        );
        let mut found = sel_name.is_none();
        for d in drivers {
            let is_sel = sel_name == Some(d.name.as_str());
            if is_sel {
                found = true;
            }
            let sel = if is_sel { " selected" } else { "" };
            out.push_str(&format!(
                r#"<option value="{n}"{sel}>{n} ({st})</option>"#,
                n = escape_html(&d.name),
                st = escape_html(&d.status_label)
            ));
        }
        if !found && let Some(n) = sel_name {
            out.push_str(&format!(
                r#"<option value="{n}" selected>{n} (configured)</option>"#,
                n = escape_html(n)
            ));
        }
        out
    };
    let ws_dev_opts = build_ws_drv_opts(ws.config.default_dev_driver.as_deref());
    let ws_ref_opts = build_ws_drv_opts(ws.config.default_referee_driver.as_deref());
    let build_ws_effort = |field: &str, cur: Option<EffortLevel>| -> String {
        let eff_cur = cur.unwrap_or(EffortLevel::High);
        let radios: String = [
            EffortLevel::Low,
            EffortLevel::Medium,
            EffortLevel::High,
            EffortLevel::Max,
        ]
        .into_iter()
        .map(|ef| radio_opt(field, ef.as_str(), fmt_effort(ef), eff_cur == ef, None))
        .collect();
        format!(r#"<div class="settings-radio-group">{radios}</div>"#)
    };
    let ws_dev_effort = build_ws_effort("default_dev_effort", ws.config.default_dev_effort);
    let ws_ref_effort = build_ws_effort("default_referee_effort", ws.config.default_referee_effort);
    let pdf_cmd = ws
        .config
        .pdf_compiler
        .as_deref()
        .map(format_command_vec)
        .unwrap_or_default();

    let runner_rows: String = ws
        .config
        .runners
        .iter()
        .map(|(ext, cmd)| {
            let cmd_str = format_command_vec(cmd);
            format!(
                r#"<div class="settings-runner-row" data-search-item="1" data-search-terms="{terms}">
  <code class="settings-runner-ext">.{ext}</code>
  <code class="settings-runner-cmd">{cmd}</code>
  <form method="post" action="/settings/runner" class="rr-inline-form" data-settings-ajax-form="runner" data-no-dirty="1">
    <input type="hidden" name="csrf" value="{csrf}" />
    <input type="hidden" name="thread" value="{slug}" />
    <input type="hidden" name="op" value="remove" />
    <input type="hidden" name="ext" value="{ext}" />
    <button type="submit" class="rr-link-btn warn">Remove</button>
  </form>
</div>"#,
                terms = escape_html(&format!("runner check extension .{ext} {cmd_str} project.toml")),
                ext = escape_html(ext),
                cmd = escape_html(&cmd_str),
            )
        })
        .collect();

    let r_ws_theme = render_inline_row(
        None,
        RowOverrideState::None,
        "Default workspace theme",
        Some("Fallback theme used for static exports and collaborators without local overrides."),
        &ws_theme_ctrl,
        "workspace default fallback theme project.toml balmer static export",
        "",
    );
    let r_ws_dev_eff = render_inline_row(
        None,
        RowOverrideState::None,
        "Fallback dev effort",
        None,
        &ws_dev_effort,
        "workspace fallback dev effort project.toml",
        "",
    );
    let r_ws_ref_eff = render_inline_row(
        None,
        RowOverrideState::None,
        "Fallback referee effort",
        None,
        &ws_ref_effort,
        "workspace fallback referee effort project.toml",
        "",
    );
    let ws_cap_ctrl = render_char_cap_ctrl(
        None,
        ws.config.manuscript_char_cap,
        "Default (700k)",
        "700000",
    );
    let ws_cap_env = render_env_char_cap_notice();
    let r_ws_cap = render_inline_row(
        None,
        RowOverrideState::None,
        "Fallback Seam Audit char cap",
        Some(
            "Shared whole-manuscript Seam Audit cap in <code>project.toml</code> (<code>0</code> = unlimited). Local or Global settings override this.",
        ),
        &ws_cap_ctrl,
        "workspace fallback manuscript seam audit char cap limit budget oversized unlimited project.toml",
        &ws_cap_env,
    );

    format!(
        r#"<section class="settings-panel" data-settings-panel="workspace" data-panel-label="Workspace"{hidden}>
  <div class="settings-head" data-panel-head="1">
    <div>
      <h2 class="settings-pane-title">Workspace</h2>
      <p>Writes to Git-tracked <code>project.toml</code>. Changes sync across all collaborators.</p>
    </div>
  </div>

  <form method="post" action="/settings/workspace" data-save-form="1" data-shared-form="workspace" data-no-dirty="1">
    <input type="hidden" name="csrf" value="{csrf}" />
    <input type="hidden" name="thread" value="{slug}" />

    <div class="settings-group-block" data-search-group="1">
      <div class="settings-subhead">Identity &amp; Compilation</div>
      <div class="settings-stack-row" data-search-item="1" data-search-terms="project name description identity pdf compiler pdflatex typst project.toml">
        <div class="settings-grid-2">
          <label class="settings-field">
            <span>Project name</span>
            <input type="text" name="name" value="{pname}" required />
          </label>
          <label class="settings-field">
            <span>PDF compiler command</span>
            <input type="text" name="pdf_compiler" value="{pdf_cmd}" placeholder="pdflatex -no-shell-escape -interaction=nonstopmode -halt-on-error" />
          </label>
        </div>
        <label class="settings-field">
          <span>Description</span>
          <textarea name="description" rows="2">{pdesc}</textarea>
        </label>
      </div>
    </div>

    <div class="settings-group-block" data-search-group="1">
      <div class="settings-subhead">Shared Fallback Defaults</div>
      {r_ws_theme}
      <div class="settings-stack-row" data-search-item="1" data-search-terms="fallback dev referee driver workspace project.toml">
        <div class="settings-grid-2">
          <label class="settings-field">
            <span>Fallback dev driver</span>
            <select name="default_dev_driver">{ws_dev_opts}</select>
          </label>
          <label class="settings-field">
            <span>Fallback referee driver</span>
            <select name="default_referee_driver">{ws_ref_opts}</select>
          </label>
        </div>
      </div>
      {r_ws_dev_eff}
      {r_ws_ref_eff}
      {r_ws_cap}
    </div>

    <div class="settings-shared-footer" data-shared-footer="workspace">
      <span class="small muted">Unsaved edits to <code>project.toml</code></span>
      <div class="settings-shared-actions">
        <button type="button" data-settings-discard="workspace" hidden>Discard</button>
        <button type="submit" class="primary">Save project.toml</button>
      </div>
    </div>
  </form>

  <div class="settings-group-block settings-runners-block" data-search-group="1">
    <div class="settings-subhead-row">
      <div class="settings-subhead">Check runners <code class="settings-subhead-code">project.toml</code></div>
      <span class="small muted">Maps card check extensions to commands invoked by <code>autocrank run-check</code>.</span>
    </div>
    <div class="settings-list">{runner_rows}</div>
    <form method="post" action="/settings/runner" class="settings-inline-add" data-settings-ajax-form="runner" data-no-dirty="1" data-search-item="1" data-search-terms="add update check runner extension julia python lean sage">
      <input type="hidden" name="csrf" value="{csrf}" />
      <input type="hidden" name="thread" value="{slug}" />
      <input type="hidden" name="op" value="upsert" />
      <input type="text" name="ext" aria-label="Check runner file extension" placeholder="jl" style="width:72px" required />
      <input type="text" name="cmd" aria-label="Check runner command" placeholder="julia --project=." style="flex:1;min-width:180px" required />
      <button type="submit">Add / update runner</button>
    </form>
  </div>
  {ms_fmt_block}
</section>"#,
        ms_fmt_block = render_manuscript_format_settings_block(ws, slug, csrf),
        pname = escape_html(&ws.config.name),
        pdesc = escape_html(&ws.config.description),
        pdf_cmd = escape_html(&pdf_cmd),
    )
}

pub(super) fn render_thread_panel(
    td: &ThreadData,
    slug: &str,
    csrf: &str,
    is_active: bool,
) -> String {
    let hidden = if is_active { "" } else { " hidden" };
    let modes = [
        (
            VerificationMode::Informal,
            "informal",
            "Computational falsification checks + blind refereeing.",
        ),
        (
            VerificationMode::Hybrid,
            "hybrid",
            "Computational checks plus optional Lean 4 formal targets on key lemmas.",
        ),
        (
            VerificationMode::Formal,
            "formal",
            "Lean 4 formal proof check required on every active claim card.",
        ),
    ];
    let mode_radios: String = modes
        .iter()
        .map(|(m, val, desc)| {
            let chk = if td.config.mode == *m { " checked" } else { "" };
            format!(
                r#"<label class="settings-mode-item">
  <input type="radio" name="mode" value="{val}"{chk} />
  <div>
    <div><code><strong>{val}</strong></code></div>
    <div class="small muted">{desc}</div>
  </div>
</label>"#
            )
        })
        .collect();

    format!(
        r#"<section class="settings-panel" data-settings-panel="thread" data-panel-label="Active thread"{hidden}>
  <div class="settings-head" data-panel-head="1">
    <div>
      <h2 class="settings-pane-title">Active thread &middot; <code>{slug}</code></h2>
      <p>Writes to Git-tracked <code>threads/{slug}/thread.toml</code>. Switch threads in the topbar to edit another thread.</p>
    </div>
  </div>

  <form method="post" action="/settings/thread" data-save-form="1" data-shared-form="thread" data-no-dirty="1">
    <input type="hidden" name="csrf" value="{csrf}" />
    <input type="hidden" name="thread" value="{slug}" />

    <div class="settings-group-block" data-search-group="1">
      <div class="settings-subhead">Thread Metadata</div>
      <div class="settings-stack-row" data-search-item="1" data-search-terms="thread title research question metadata thread.toml">
        <label class="settings-field">
          <span>Title</span>
          <input type="text" name="title" value="{ttitle}" required />
        </label>
        <label class="settings-field">
          <span>Research question</span>
          <textarea name="question" rows="3">{tq}</textarea>
        </label>
      </div>
    </div>

    <div class="settings-group-block" data-search-group="1">
      <div class="settings-subhead">Verification Mode</div>
      <div class="settings-stack-row" data-search-item="1" data-search-terms="verification mode informal hybrid formal lean 4 precheck thread.toml">
        <div class="settings-mode-list">{mode_radios}</div>
      </div>
    </div>

    <div class="settings-shared-footer" data-shared-footer="thread">
      <span class="small muted">Unsaved edits to <code>threads/{slug}/thread.toml</code></span>
      <div class="settings-shared-actions">
        <button type="button" data-settings-discard="thread" hidden>Discard</button>
        <button type="submit" class="primary">Save thread.toml</button>
      </div>
    </div>
  </form>
</section>"#,
        ttitle = escape_html(&td.config.title),
        tq = escape_html(&td.config.question),
    )
}

pub(super) fn render_env_panel(ws: &Workspace, is_active: bool) -> String {
    let hidden = if is_active { "" } else { " hidden" };
    let tools = inspect_env_tools();
    let tool_items: String = tools
        .iter()
        .map(|t| {
            let (tone, st_lbl) = if t.installed {
                ("success", "available")
            } else {
                ("muted", "not found")
            };
            format!(
                r#"<div class="settings-tool-item" data-search-item="1" data-search-terms="{terms}">
  <div style="min-width:0">
    <code><strong>{n}</strong></code>
    <div class="settings-tool-path" title="{d}">{d}</div>
  </div>
  <span class="rr-status-inline {tone}"><span class="rr-dot {tone}"></span>{st_lbl}</span>
</div>"#,
                terms = escape_html(&format!("environment tool path {} {}", t.name, t.detail)),
                n = t.name,
                d = escape_html(&t.detail),
            )
        })
        .collect();

    let flake = inspect_flake_nix(&ws.root);
    let flake_block = if flake.present {
        let tools_summary = if flake.tools.is_empty() {
            "custom flake (no standard `tools = [...]` list detected)".to_string()
        } else {
            format!(
                "Active <code>mkResearchShell</code> tools: <code>{}</code>",
                escape_html(&flake.tools.join(", "))
            )
        };
        format!(
            r#"<div class="rr-actions-meta">
  <span class="muted">{tools_summary}</span>
  <button type="button" class="btn-link" data-copy-flake="1">Copy flake.nix</button>
</div>
<pre data-flake-preview="1" class="settings-flake-pre">{raw}</pre>"#,
            raw = escape_html(flake.raw_preview.trim()),
        )
    } else {
        r#"<div class="small muted">No <code>flake.nix</code> in this workspace. Run <code>autocrank init</code> or add a Nix devShell to pin Python, Sage, PARI/GP, Lean 4, LaTeX, or Typst across machines.</div>
<pre data-flake-preview="1" class="settings-flake-pre">devShells.x86_64-linux.default = autocrank.lib.mkResearchShell {
  system = "x86_64-linux";
  tools = [ "python" "mpmath" "sympy" "lean4" ];
};</pre>"#
            .to_string()
    };

    format!(
        r#"<section class="settings-panel" data-settings-panel="env" data-panel-label="Environment"{hidden}>
  <div class="settings-head" data-panel-head="1">
    <div>
      <h2 class="settings-pane-title">Environment</h2>
      <p>Read-only diagnostics for the running <code>autocrank serve</code> process (mirrors <code>autocrank doctor</code>).</p>
    </div>
  </div>

  <div class="settings-group-block" data-search-group="1">
    <div class="settings-subhead">Tools on <code>PATH</code></div>
    <div class="settings-tool-grid">{tool_items}</div>
  </div>

  <div class="settings-group-block" data-search-group="1" data-search-item="1" data-search-terms="flake.nix nix shell mkResearchShell direnv python lean4 sage pari typst tex">
    <div class="settings-subhead"><code>flake.nix</code> shell</div>
    <div class="settings-stack-row">{flake_block}</div>
  </div>
</section>"#
    )
}
