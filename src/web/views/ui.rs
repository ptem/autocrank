use crate::markdown::escape_html;
use crate::model::{BadgeTone, CardKind, CardPriority};

pub fn badge_class(tone: BadgeTone) -> &'static str {
    match tone {
        BadgeTone::Success => "success",
        BadgeTone::Primary => "primary",
        BadgeTone::Warning => "warning",
        BadgeTone::Error => "error",
        BadgeTone::Muted => "muted",
    }
}

pub fn card_kind_code(kind: CardKind) -> &'static str {
    match kind {
        CardKind::Claim => "CLAIM",
        CardKind::Definition => "DEF",
        CardKind::Example => "EX",
        CardKind::DeadEnd => "DEAD",
    }
}

pub(super) fn render_driver_options(
    drivers: &[(&str, &crate::drivers::DriverConfig)],
    selected: &str,
) -> String {
    let mut out = String::new();
    for (name, cfg) in drivers {
        let sel = if *name == selected { " selected" } else { "" };
        let kind_lbl = match cfg {
            crate::drivers::DriverConfig::Cli { .. } => "CLI",
            crate::drivers::DriverConfig::OpenAiCompat { .. } => "API/local",
            crate::drivers::DriverConfig::Anthropic { .. } => "API",
        };
        out.push_str(&format!(
            r#"<option value="{n}"{sel}>{n} ({kind_lbl})</option>"#,
            n = escape_html(name),
        ));
    }
    out
}

pub(super) fn render_priority_badge(
    raw: CardPriority,
    effective: CardPriority,
    low_title: &str,
) -> String {
    match effective {
        CardPriority::High => {
            let tip = if raw == CardPriority::High {
                "High frontier priority"
            } else {
                "Inherited high frontier priority (blocks a high-priority card)"
            };
            format!(r#"<span class="rail-prio is-high" title="{tip}">HIGH</span>"#)
        }
        CardPriority::Low => {
            format!(
                r#"<span class="rail-prio is-low" title="{}">LOW</span>"#,
                escape_html(low_title)
            )
        }
        CardPriority::Normal => String::new(),
    }
}

/// Renders the unified Quiet-when-clean + Mono Instrument Code status chip (`●`, `● ✓`, `● STALE`, `● GAP`, ...).
pub fn render_status_chip(tone: &str, code: &str, human_verified: bool) -> String {
    let txt_cls = match tone {
        "err" => "t-err",
        "warn" => "t-warn",
        "live" => "t-live",
        "ok" if human_verified => "t-ok",
        _ => "t-mute",
    };
    let code_html = if code.is_empty() {
        String::new()
    } else {
        format!("<span>{}</span>", escape_html(code))
    };
    format!(
        r#"<span class="st-chip {txt_cls}"><span class="st-dot {tone}"></span>{code_html}</span>"#
    )
}

/// Renders the live running chip (`10px` spinner arc + mono stage code e.g. `REF 2`, `COOK 2/3`).
pub fn render_live_chip(stage_code: &str) -> String {
    format!(
        r#"<span class="st-chip t-live cb-ref-light is-on"><svg class="spin-arc" viewBox="0 0 16 16" fill="none" aria-hidden="true"><circle cx="8" cy="8" r="5.5" stroke="currentColor" stroke-opacity="0.22" stroke-width="2"/><path d="M13.5 8A5.5 5.5 0 0 0 8 2.5" stroke="var(--live)" stroke-width="2" stroke-linecap="round"/></svg><span class="live-stage">{code}</span></span>"#,
        code = escape_html(stage_code),
    )
}

/// Render a Library excerpt verbatim body for HTML display, stripping trusted outer theorem
/// environments (`\begin{lemma}...\end{lemma}`) before workspace Markdown/KaTeX rendering.
pub(crate) fn render_excerpt_display_html(
    verbatim: &str,
    ws: &crate::workspace::Workspace,
    default_thread: &str,
) -> String {
    let display = crate::library::unwrap_tex_env_for_display(verbatim);
    crate::markdown::render_markdown_in_workspace(&display, ws, default_thread)
}
