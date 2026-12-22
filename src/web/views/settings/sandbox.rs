use super::local::{LOCAL_FORM_ID, LocalRenderCtx, scope_subtitle};
use super::{RowOverrideState, radio_opt, render_inline_row};
use crate::markdown::escape_html;
use crate::sandbox::{
    ResolvedSandboxConfig, SandboxBackendChoice, SandboxConfigFile, SandboxSurfacePolicy,
    SandboxUnavailablePolicy,
};
use crate::settings::SettingsScope;

fn select_surface_policy(
    field: &str,
    is_repo: bool,
    active_val: Option<SandboxSurfacePolicy>,
    inherited_val: SandboxSurfacePolicy,
    allow_network_opt: bool,
) -> String {
    let mut opts = String::new();
    if is_repo {
        let sel = if active_val.is_none() {
            " selected"
        } else {
            ""
        };
        opts.push_str(&format!(
            r#"<option value="inherit"{sel}>Inherit ({})</option>"#,
            escape_html(inherited_val.display_label())
        ));
    }
    let choices: &[SandboxSurfacePolicy] = if allow_network_opt {
        &[
            SandboxSurfacePolicy::Strict,
            SandboxSurfacePolicy::Network,
            SandboxSurfacePolicy::Off,
        ]
    } else {
        &[SandboxSurfacePolicy::Strict, SandboxSurfacePolicy::Off]
    };
    let norm_val = active_val.map(|p| {
        if !allow_network_opt && p == SandboxSurfacePolicy::Network {
            SandboxSurfacePolicy::Strict
        } else {
            p
        }
    });
    let eff = norm_val.unwrap_or(SandboxSurfacePolicy::Strict);
    for &pol in choices {
        let sel = if is_repo {
            norm_val == Some(pol)
        } else {
            eff == pol
        };
        let sel_attr = if sel { " selected" } else { "" };
        opts.push_str(&format!(
            r#"<option value="{v}"{sel_attr}>{lbl}</option>"#,
            v = pol.as_str(),
            lbl = escape_html(pol.display_label())
        ));
    }
    format!(
        r#"<select class="settings-select" name="{field}" form="settings-local-form" aria-label="{field}">{opts}</select>"#
    )
}

fn render_extra_paths_ctrl(
    kind: &str,
    mode_field: &str,
    paths_field: &str,
    is_repo: bool,
    active_paths: Option<&[String]>,
    inherited_paths: &[String],
) -> String {
    let is_custom = if is_repo {
        active_paths.is_some()
    } else {
        active_paths.is_some_and(|v| !v.is_empty())
    };
    let default_lbl = if is_repo { "Inherit global" } else { "None" };
    let default_val = if is_repo { "inherit" } else { "none" };
    let radios = format!(
        r#"<div class="settings-radio-group">{}{}</div>"#,
        radio_opt(
            mode_field,
            default_val,
            default_lbl,
            !is_custom,
            LOCAL_FORM_ID
        ),
        radio_opt(mode_field, "custom", "Custom", is_custom, LOCAL_FORM_ID),
    );

    let inherited_summary = if inherited_paths.is_empty() {
        "None".to_string()
    } else {
        inherited_paths
            .iter()
            .map(|p| format!("<code>{}</code>", escape_html(p)))
            .collect::<Vec<_>>()
            .join(", ")
    };
    let inh_block = if is_repo {
        let inh_hidden = if is_custom { " hidden" } else { "" };
        format!(
            r#"<div class="small muted" data-sandbox-paths-inherited="{kind}"{inh_hidden}>Inherited: {inherited_summary}</div>"#
        )
    } else {
        String::new()
    };

    let ta_val = active_paths.map(|v| v.join("\n")).unwrap_or_default();
    let ta_hidden = if is_custom { "" } else { " hidden" };
    let aria_lbl = if kind == "rw" {
        "Extra writable folders"
    } else {
        "Extra readable folders"
    };
    let ta_block = format!(
        r#"<div class="settings-sb-paths-wrap" data-sandbox-paths-wrap="{kind}"{ta_hidden}>
  <textarea name="{paths_field}" form="settings-local-form" rows="3" class="mono settings-sb-paths-input" data-sandbox-paths-input="1" aria-label="{aria_lbl}" placeholder="/path/to/datasets (one folder per line)">{val}</textarea>
</div>"#,
        val = escape_html(&ta_val)
    );

    format!(
        r#"<div class="form-stack settings-sb-paths-stack">{radios}{inh_block}{ta_block}</div>"#
    )
}

fn render_advanced_sandbox_details(
    active_sb: &SandboxConfigFile,
    repo_sb: &SandboxConfigFile,
    inh_sb: &ResolvedSandboxConfig,
    is_repo: bool,
) -> String {
    let lab_ctrl = select_surface_policy(
        "sandbox_lab_scripts",
        is_repo,
        active_sb.lab_scripts,
        inh_sb.lab_scripts,
        true,
    );
    let comp_ctrl = select_surface_policy(
        "sandbox_pdf_compilers",
        is_repo,
        active_sb.pdf_compilers,
        inh_sb.pdf_compilers,
        true,
    );
    let chk_ctrl = select_surface_policy(
        "sandbox_checks",
        is_repo,
        active_sb.checks,
        inh_sb.checks,
        true,
    );
    let pdf_ctrl = select_surface_policy(
        "sandbox_pdf_parsers",
        is_repo,
        active_sb.pdf_parsers,
        inh_sb.pdf_parsers,
        false,
    );
    let rw_ctrl = render_extra_paths_ctrl(
        "rw",
        "sandbox_extra_rw_mode",
        "sandbox_extra_rw_paths",
        is_repo,
        active_sb.extra_rw_paths.as_deref(),
        &inh_sb.extra_rw_paths,
    );

    let mut unavail_opts = String::new();
    if is_repo {
        let sel = if active_sb.on_unavailable.is_none() {
            " selected"
        } else {
            ""
        };
        unavail_opts.push_str(&format!(
            r#"<option value="inherit"{sel}>Inherit ({})</option>"#,
            escape_html(inh_sb.on_unavailable.display_label())
        ));
    }
    let eff_unavail = active_sb.on_unavailable.unwrap_or_default();
    for pol in [
        SandboxUnavailablePolicy::BlockLabWarnOthers,
        SandboxUnavailablePolicy::FailClosed,
        SandboxUnavailablePolicy::WarnAndRun,
    ] {
        let sel = if is_repo {
            active_sb.on_unavailable == Some(pol)
        } else {
            eff_unavail == pol
        };
        let sel_attr = if sel { " selected" } else { "" };
        unavail_opts.push_str(&format!(
            r#"<option value="{v}"{sel_attr}>{lbl}</option>"#,
            v = pol.as_str(),
            lbl = escape_html(pol.display_label())
        ));
    }
    let unavail_ctrl = format!(
        r#"<select class="settings-select" name="sandbox_on_unavailable" form="settings-local-form" aria-label="If OS sandboxing is unavailable">{unavail_opts}</select>"#
    );

    let r_lab = render_inline_row(
        Some("sandbox_lab_scripts"),
        RowOverrideState::for_local(is_repo, repo_sb.lab_scripts.is_some()),
        "Lab scripts (notes/scripts/)",
        Some(
            "Repository is read-only; scripts can only save outputs to <code>notes/figures/</code> and temporary scratch space.",
        ),
        &lab_ctrl,
        "sandbox lab scripts notes offline network off figures isolation",
        "",
    );
    let r_comp = render_inline_row(
        Some("sandbox_pdf_compilers"),
        RowOverrideState::for_local(is_repo, repo_sb.pdf_compilers.is_some()),
        "PDF & manuscript builds (LaTeX / Typst)",
        Some(
            "Limits compilers to the build folder. Choose <code>Allow network</code> if Typst needs to download a new package.",
        ),
        &comp_ctrl,
        "sandbox pdf manuscript latex pdflatex typst builds compiler offline network off",
        "",
    );
    let r_chk = render_inline_row(
        Some("sandbox_checks"),
        RowOverrideState::for_local(is_repo, repo_sb.checks.is_some()),
        "Verification checks (checks/)",
        Some("Runs Python, Sage, and PARI/GP checks with the repository read-only."),
        &chk_ctrl,
        "sandbox verification checks python sage pari offline network off",
        "",
    );
    let r_pdf = render_inline_row(
        Some("sandbox_pdf_parsers"),
        RowOverrideState::for_local(is_repo, repo_sb.pdf_parsers.is_some()),
        "PDF import tools",
        Some(
            "Isolates local PDF text and page extraction tools (<code>pdftoppm</code>, <code>pdftotext</code>, <code>gunzip</code>).",
        ),
        &pdf_ctrl,
        "sandbox pdf import tools pdftoppm pdftotext gunzip poppler offline off",
        "",
    );
    let r_rw = render_inline_row(
        Some("sandbox_extra_rw_paths"),
        RowOverrideState::for_local(is_repo, repo_sb.extra_rw_paths.is_some()),
        "Extra writable folders",
        Some(
            "Extra folders outside the repository where Lab scripts and checks may write temporary output.",
        ),
        &rw_ctrl,
        "sandbox extra writable folders paths scratch output directories",
        "",
    );
    let r_unavail = render_inline_row(
        Some("sandbox_on_unavailable"),
        RowOverrideState::for_local(is_repo, repo_sb.on_unavailable.is_some()),
        "If OS sandboxing is unavailable",
        Some(
            "What to do on machines where OS isolation is not available (such as restricted containers or native Windows).",
        ),
        &unavail_ctrl,
        "sandbox unavailable fallback block lab warn others fail closed containers windows",
        "",
    );

    let adv_ovr_count = [
        repo_sb.lab_scripts.is_some(),
        repo_sb.pdf_compilers.is_some(),
        repo_sb.checks.is_some(),
        repo_sb.pdf_parsers.is_some(),
        repo_sb.extra_rw_paths.is_some(),
        repo_sb.on_unavailable.is_some(),
    ]
    .into_iter()
    .filter(|&b| b)
    .count();
    let adv_ovr_hidden = if is_repo && adv_ovr_count > 0 {
        ""
    } else {
        " hidden"
    };
    let adv_ovr_badge = format!(
        r#" <span class="small muted" data-sandbox-adv-ovr="1"{adv_ovr_hidden}>({adv_ovr_count} overridden)</span>"#
    );

    format!(
        r#"  <details class="rr-subform settings-sb-details" data-search-group="1">
    <summary class="small"><span class="link-like">Advanced: per-tool rules &amp; fallback</span>{adv_ovr_badge}</summary>
    <div class="settings-group-block" data-search-group="1">
      {r_lab}
      {r_comp}
      {r_chk}
      {r_pdf}
      {r_rw}
      {r_unavail}
    </div>
  </details>"#
    )
}

pub(super) fn render_sandbox_panel(ctx: &LocalRenderCtx<'_>, is_active: bool) -> String {
    let hidden = if is_active { "" } else { " hidden" };
    let is_repo = ctx.scope == SettingsScope::Repo;
    let active_cfg = if is_repo {
        ctx.repo_cfg
    } else {
        ctx.global_cfg
    };
    let active_sb = active_cfg.sandbox.clone().unwrap_or_default();
    let repo_sb = ctx.repo_cfg.sandbox.clone().unwrap_or_default();
    let inh_sb = &ctx.inherited_for_repo.sandbox;

    let mut prot_radios = String::new();
    if is_repo {
        let inh_lbl = if inh_sb.backend.is_enabled() {
            "Inherit (On)"
        } else {
            "Inherit (Off)"
        };
        prot_radios.push_str(&radio_opt(
            "sandbox_backend",
            "inherit",
            inh_lbl,
            active_sb.backend.is_none(),
            LOCAL_FORM_ID,
        ));
    }
    let on_val = match active_sb.backend {
        Some(SandboxBackendChoice::Bwrap) => SandboxBackendChoice::Bwrap.as_str(),
        Some(SandboxBackendChoice::Seatbelt) => SandboxBackendChoice::Seatbelt.as_str(),
        _ => SandboxBackendChoice::Auto.as_str(),
    };
    let on_chk = if is_repo {
        active_sb
            .backend
            .is_some_and(SandboxBackendChoice::is_enabled)
    } else {
        active_sb.backend.unwrap_or_default().is_enabled()
    };
    let off_chk = active_sb.backend == Some(SandboxBackendChoice::Off);
    prot_radios.push_str(&radio_opt(
        "sandbox_backend",
        on_val,
        "On",
        on_chk,
        LOCAL_FORM_ID,
    ));
    prot_radios.push_str(&radio_opt(
        "sandbox_backend",
        "off",
        "Off",
        off_chk,
        LOCAL_FORM_ID,
    ));
    let prot_ctrl = format!(r#"<div class="settings-radio-group">{prot_radios}</div>"#);

    let ro_ctrl = render_extra_paths_ctrl(
        "ro",
        "sandbox_extra_ro_mode",
        "sandbox_extra_ro_paths",
        is_repo,
        active_sb.extra_ro_paths.as_deref(),
        &inh_sb.extra_ro_paths,
    );

    let r_prot = render_inline_row(
        Some("sandbox_backend"),
        RowOverrideState::for_local(is_repo, repo_sb.backend.is_some()),
        "Sandbox protection",
        Some(
            "Runs local scripts, PDF tools, and LaTeX/Typst builds in an isolated environment so they cannot access your personal files, modify other cards, or connect to the internet.",
        ),
        &prot_ctrl,
        "sandbox protection isolation offline bwrap bubblewrap seatbelt security",
        "",
    );
    let r_ro = render_inline_row(
        Some("sandbox_extra_ro_paths"),
        RowOverrideState::for_local(is_repo, repo_sb.extra_ro_paths.is_some()),
        "Extra readable folders",
        Some(
            "Folders outside this repository that scripts and checks are allowed to read (such as local datasets). Your home folder, credentials, and <code>.evidence/</code> stay hidden. Never shared with blind referees.",
        ),
        &ro_ctrl,
        "sandbox extra readable folders datasets paths read-only directories",
        "",
    );
    let advanced_block = render_advanced_sandbox_details(&active_sb, &repo_sb, inh_sb, is_repo);
    let legacy_note = if active_cfg.allow_unsandboxed_lab_scripts.is_some() {
        r#"<p class="small muted" data-sandbox-legacy-note="1">Legacy <code>allow_unsandboxed_lab_scripts</code> is present in this scope; saving any Sandbox setting migrates and clears it automatically.</p>"#
    } else {
        ""
    };
    let sub = scope_subtitle(ctx.scope);

    format!(
        r#"<section class="settings-panel" data-settings-panel="sandbox" data-panel-label="Sandbox"{hidden}>
  <div class="settings-head" data-panel-head="1">
    <div>
      <h2 class="settings-pane-title">Sandbox</h2>
      <p>{sub}</p>
    </div>
  </div>
  {legacy_note}
  <div class="settings-group-block" data-search-group="1">
    {r_prot}
    {r_ro}
  </div>
  {advanced_block}
</section>"#
    )
}
