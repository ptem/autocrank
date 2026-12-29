mod env;
mod trust;
pub use env::*;
pub use trust::*;

use crate::drivers::{
    DriverConfig, DriversFile, is_driver_runnable, repo_drivers_path, user_drivers_path,
};
use crate::model::{EffortLevel, ProjectConfig, ThreadConfig};
use crate::sandbox::{ResolvedSandboxConfig, SandboxConfigFile};
use crate::workspace::{Workspace, is_valid_slug};
use anyhow::{Context, Result, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

pub const DEFAULT_SYNC_AUTO_CHECK_SECS: u64 = 60;
pub const DEFAULT_MANUSCRIPT_CHAR_CAP: usize = 700_000;
pub const ALLOW_API_BILLING_ENV: &str = "AUTOCRANK_ALLOW_API_BILLING";

/// Machine-local billing policy for LLM runners (`~/.config/autocrank/settings.toml`
/// or per-repo `local.toml`, never stored in committed `project.toml`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DriverBillingMode {
    /// Use subscription/account quota only (default): strips ambient API keys from
    /// subscription CLIs, blocks `agy` when `~/.gemini/antigravity-cli/settings.json`
    /// sets a BYOK `modelProvider`, and blocks metered HTTP API drivers. Local
    /// unauthenticated endpoints stay allowed.
    #[default]
    QuotaOnly,
    /// Permit metered HTTP API-key drivers and BYOK CLI billing explicitly.
    AllowApiKey,
}

impl DriverBillingMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "quota_only" | "quota" => Some(Self::QuotaOnly),
            "allow_api_key" | "api_key" | "allow_api" => Some(Self::AllowApiKey),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::QuotaOnly => "quota_only",
            Self::AllowApiKey => "allow_api_key",
        }
    }
}

pub fn parse_allow_api_billing_env(raw: Option<&str>) -> bool {
    raw.is_some_and(|s| matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes"))
}

pub fn allow_api_billing_env() -> bool {
    if cfg!(test) {
        return false;
    }
    parse_allow_api_billing_env(std::env::var(ALLOW_API_BILLING_ENV).ok().as_deref())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ColorScheme {
    #[default]
    System,
    Dark,
    Light,
}

impl ColorScheme {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "system" => Some(Self::System),
            "dark" => Some(Self::Dark),
            "light" => Some(Self::Light),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Dark => "dark",
            Self::Light => "light",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum EditorDefault {
    #[default]
    Auto,
    Preview,
    Split,
}

impl EditorDefault {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" => Some(Self::Auto),
            "preview" => Some(Self::Preview),
            "split" => Some(Self::Split),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Preview => "preview",
            Self::Split => "split",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum PreviewWidth {
    Standard,
    #[default]
    Wide,
    Full,
}

impl PreviewWidth {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "standard" => Some(Self::Standard),
            "wide" => Some(Self::Wide),
            "full" => Some(Self::Full),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Wide => "wide",
            Self::Full => "full",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SettingsScope {
    Global,
    Repo,
}

impl SettingsScope {
    pub fn parse(s: &str) -> Self {
        match s.trim().to_ascii_lowercase().as_str() {
            "repo" | "local" => Self::Repo,
            _ => Self::Global,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Global => "global",
            Self::Repo => "repo",
        }
    }
}

/// Strictest surface/card reference backgrounds for WCAG 2.1 custom-theme contrast checks.
pub const CUSTOM_THEME_LIGHT_REF_BG: &str = "#f7f8fa";
pub const CUSTOM_THEME_DARK_REF_BG: &str = "#181b21";
pub const WCAG_AA_TEXT_MIN_RATIO: f64 = 4.5;

/// User-defined multi-hue hex palette stored under `[custom_theme_dark]` / `[custom_theme_light]`
/// (or legacy `[custom_theme]`) in `settings.toml` / `local.toml`.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct CustomThemeColors {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub live: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub success: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub warning: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub brand: Option<String>,
}

/// Fully resolved 5-hue hex palette for a single color scheme (dark or light).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedCustomTheme {
    pub live: String,
    pub success: String,
    pub warning: String,
    pub error: String,
    pub brand: String,
}

impl Default for ResolvedCustomTheme {
    fn default() -> Self {
        Self::default_dark()
    }
}

impl ResolvedCustomTheme {
    /// Built-in WCAG-passing default hues for dark surfaces (`#181b21`).
    pub fn default_dark() -> Self {
        Self {
            live: "#60a5fa".to_string(),
            success: "#4ade80".to_string(),
            warning: "#fbbf24".to_string(),
            error: "#f87171".to_string(),
            brand: "#e85d26".to_string(),
        }
    }

    /// Built-in WCAG-passing default hues for light surfaces (`#f7f8fa`).
    pub fn default_light() -> Self {
        Self {
            live: "#2563eb".to_string(),
            success: "#15803d".to_string(),
            warning: "#854d0e".to_string(),
            error: "#b91c1c".to_string(),
            brand: "#c2410c".to_string(),
        }
    }

    pub fn into_colors(self) -> CustomThemeColors {
        CustomThemeColors {
            live: Some(self.live),
            success: Some(self.success),
            warning: Some(self.warning),
            error: Some(self.error),
            brand: Some(self.brand),
        }
    }

    fn css_declarations(&self, indent: &str, surface_bg: &str, defaults: &Self) -> String {
        let chrome_live = clamp_hex_contrast(&self.live, surface_bg, &defaults.live);
        let chrome_ok = clamp_hex_contrast(&self.success, surface_bg, &defaults.success);
        let chrome_warn = clamp_hex_contrast(&self.warning, surface_bg, &defaults.warning);
        let chrome_err = clamp_hex_contrast(&self.error, surface_bg, &defaults.error);
        let chrome_brand = clamp_hex_contrast(&self.brand, surface_bg, &defaults.brand);
        format!(
            "{indent}--live: {live};\n\
{indent}--success: {ok};\n\
{indent}--warning: {warn};\n\
{indent}--error: {err};\n\
{indent}--brand-accent: {brand};\n\
{indent}--chrome-live: {chrome_live};\n\
{indent}--chrome-success: {chrome_ok};\n\
{indent}--chrome-warning: {chrome_warn};\n\
{indent}--chrome-error: {chrome_err};\n\
{indent}--chrome-brand: {chrome_brand};",
            live = self.live,
            ok = self.success,
            warn = self.warning,
            err = self.error,
            brand = self.brand,
        )
    }
}

/// Fully resolved dual Light/Dark custom theme palettes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedDualCustomTheme {
    pub light: ResolvedCustomTheme,
    pub dark: ResolvedCustomTheme,
}

impl Default for ResolvedDualCustomTheme {
    fn default() -> Self {
        Self {
            light: ResolvedCustomTheme::default_light(),
            dark: ResolvedCustomTheme::default_dark(),
        }
    }
}

impl ResolvedDualCustomTheme {
    /// Emits strictly validated Light and Dark CSS override blocks for `:root[data-theme="custom"]`
    /// so `Light`, `Dark`, and `System` color schemes each use their dedicated palette.
    /// All fields are normalized `#rrggbb` ASCII hex strings clamped to >= 4.5:1 WCAG contrast
    /// against their surface so structural chrome (brand mark, active nav underlines, legend dots)
    /// never disappears on low-contrast custom hex overrides.
    pub fn to_inline_css(&self) -> String {
        let def_light = ResolvedCustomTheme::default_light();
        let def_dark = ResolvedCustomTheme::default_dark();
        let light_decls = self
            .light
            .css_declarations("  ", CUSTOM_THEME_LIGHT_REF_BG, &def_light);
        let dark_media_decls =
            self.dark
                .css_declarations("    ", CUSTOM_THEME_DARK_REF_BG, &def_dark);
        let dark_decls = self
            .dark
            .css_declarations("  ", CUSTOM_THEME_DARK_REF_BG, &def_dark);
        format!(
            "<style id=\"autocrank-custom-theme\">\n\
:root[data-theme=\"custom\"] {{\n\
{light_decls}\n\
}}\n\
@media (prefers-color-scheme: dark) {{\n\
  :root[data-theme=\"custom\"]:not([data-color-scheme=\"light\"]) {{\n\
{dark_media_decls}\n\
  }}\n\
}}\n\
:root[data-theme=\"custom\"][data-color-scheme=\"dark\"] {{\n\
{dark_decls}\n\
}}\n\
</style>"
        )
    }
}

fn parse_rgb_hex(raw: &str) -> Option<(u8, u8, u8)> {
    let norm = normalize_hex_color(raw)?;
    let hex = &norm[1..];
    Some((
        u8::from_str_radix(&hex[0..2], 16).ok()?,
        u8::from_str_radix(&hex[2..4], 16).ok()?,
        u8::from_str_radix(&hex[4..6], 16).ok()?,
    ))
}

/// Ensure a custom accent hex achieves at least `WCAG_AA_TEXT_MIN_RATIO` (4.5:1) against
/// `bg_hex`. Passing colors are returned unchanged; low-contrast colors are nudged toward
/// white (on dark surfaces) or black (on light surfaces) preserving hue, falling back to
/// `fallback_hex` if needed.
pub fn clamp_hex_contrast(fg_hex: &str, bg_hex: &str, fallback_hex: &str) -> String {
    if wcag_contrast_ratio(fg_hex, bg_hex).is_some_and(|r| r >= WCAG_AA_TEXT_MIN_RATIO) {
        return normalize_hex_color(fg_hex).unwrap_or_else(|| fallback_hex.to_string());
    }
    let Some((r, g, b)) = parse_rgb_hex(fg_hex) else {
        return fallback_hex.to_string();
    };
    let Some((br, bg, bb)) = parse_rgb_hex(bg_hex) else {
        return fallback_hex.to_string();
    };
    let bg_is_dark = (u16::from(br) + u16::from(bg) + u16::from(bb)) < 384;
    let target = if bg_is_dark { 255.0 } else { 0.0 };
    for step in 1..=20 {
        let t = f64::from(step) / 20.0;
        let nr = (f64::from(r) + (target - f64::from(r)) * t)
            .round()
            .clamp(0.0, 255.0) as u8;
        let ng = (f64::from(g) + (target - f64::from(g)) * t)
            .round()
            .clamp(0.0, 255.0) as u8;
        let nb = (f64::from(b) + (target - f64::from(b)) * t)
            .round()
            .clamp(0.0, 255.0) as u8;
        let cand = format!("#{nr:02x}{ng:02x}{nb:02x}");
        if wcag_contrast_ratio(&cand, bg_hex).is_some_and(|ratio| ratio >= WCAG_AA_TEXT_MIN_RATIO) {
            return cand;
        }
    }
    fallback_hex.to_string()
}

/// Compute exact WCAG 2.1 contrast ratio (`1.0` to `21.0`) between two CSS hex colors.
pub fn wcag_contrast_ratio(fg_hex: &str, bg_hex: &str) -> Option<f64> {
    fn rel_luminance(raw: &str) -> Option<f64> {
        let norm = normalize_hex_color(raw)?;
        let hex = &norm[1..];
        let r = u8::from_str_radix(&hex[0..2], 16).ok()?;
        let g = u8::from_str_radix(&hex[2..4], 16).ok()?;
        let b = u8::from_str_radix(&hex[4..6], 16).ok()?;
        let lin = |c: u8| {
            let s = f64::from(c) / 255.0;
            if s <= 0.04045 {
                s / 12.92
            } else {
                ((s + 0.055) / 1.055).powf(2.4)
            }
        };
        Some(0.2126 * lin(r) + 0.7152 * lin(g) + 0.0722 * lin(b))
    }
    let l1 = rel_luminance(fg_hex)?;
    let l2 = rel_luminance(bg_hex)?;
    let (hi, lo) = if l1 >= l2 { (l1, l2) } else { (l2, l1) };
    Some((hi + 0.05) / (lo + 0.05))
}

/// Strictly validates and normalizes a CSS hex color (`#rgb`, `#rrggbb`, or bare `rrggbb`) to `#rrggbb`.
pub fn normalize_hex_color(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let hex = trimmed.strip_prefix('#').unwrap_or(trimmed);
    if !hex.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    match hex.len() {
        6 => Some(format!("#{}", hex.to_ascii_lowercase())),
        3 => {
            let mut out = String::with_capacity(7);
            out.push('#');
            for ch in hex.chars() {
                let lc = ch.to_ascii_lowercase();
                out.push(lc);
                out.push(lc);
            }
            Some(out)
        }
        _ => None,
    }
}

impl CustomThemeColors {
    pub fn normalized(&self) -> Self {
        Self {
            live: self.live.as_deref().and_then(normalize_hex_color),
            success: self.success.as_deref().and_then(normalize_hex_color),
            warning: self.warning.as_deref().and_then(normalize_hex_color),
            error: self.error.as_deref().and_then(normalize_hex_color),
            brand: self.brand.as_deref().and_then(normalize_hex_color),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.live.is_none()
            && self.success.is_none()
            && self.warning.is_none()
            && self.error.is_none()
            && self.brand.is_none()
    }

    pub fn merged_over(&self, base: &Self) -> Self {
        let a = self.normalized();
        let b = base.normalized();
        Self {
            live: a.live.or(b.live),
            success: a.success.or(b.success),
            warning: a.warning.or(b.warning),
            error: a.error.or(b.error),
            brand: a.brand.or(b.brand),
        }
    }

    pub fn resolved_with_defaults(&self, defaults: ResolvedCustomTheme) -> ResolvedCustomTheme {
        let n = self.normalized();
        ResolvedCustomTheme {
            live: n.live.unwrap_or(defaults.live),
            success: n.success.unwrap_or(defaults.success),
            warning: n.warning.unwrap_or(defaults.warning),
            error: n.error.unwrap_or(defaults.error),
            brand: n.brand.unwrap_or(defaults.brand),
        }
    }
}

/// Policy for sandboxed Python/Sage scratchpad execution during automated blind referee passes.
/// Stored strictly in machine-local/global settings (never in committed `project.toml`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RefereeEvalMode {
    /// Automatically enable sandboxed Python/Sage eval when an OS sandbox backend is available;
    /// fail closed (disable eval cleanly) on hosts without a sandbox backend.
    #[default]
    Auto,
    /// Disable blind referee scratchpad execution.
    Off,
}

impl RefereeEvalMode {
    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_ascii_lowercase().as_str() {
            "auto" | "on" | "true" | "1" => Some(Self::Auto),
            "off" | "false" | "0" => Some(Self::Off),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Off => "off",
        }
    }
}

pub const DEFAULT_REFEREE_EVAL_MAX_ROUNDS: u8 = 3;
pub const MAX_REFEREE_EVAL_ROUNDS: u8 = 5;

/// Machine-local per-model token pricing (USD per million tokens) for `--max-cost` budgets.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ModelPricing {
    pub input_per_mtok_usd: f64,
    pub output_per_mtok_usd: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_write_per_mtok_usd: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cache_read_per_mtok_usd: Option<f64>,
}

/// Optional local overrides stored in `~/.config/autocrank/settings.toml` (global)
/// or gitignored `<repo>/.autocrank/local.toml` (per-repo).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct LocalSettingsFile {
    /// Upstream auto-check cooldown in seconds when opening `/sync` (`0` = manual only).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sync_auto_check_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_dev_driver: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_referee_driver: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_dev_effort: Option<EffortLevel>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub default_referee_effort: Option<EffortLevel>,
    /// UI theme override: `"default"` | `"balmer"` | `"custom"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub theme: Option<String>,
    /// Legacy single-palette custom theme (`[custom_theme]`); falls back into dark hues when
    /// `[custom_theme_dark]` omits a field.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_theme: Option<CustomThemeColors>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_theme_light: Option<CustomThemeColors>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub custom_theme_dark: Option<CustomThemeColors>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color_scheme: Option<ColorScheme>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editor_default: Option<EditorDefault>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preview_width: Option<PreviewWidth>,
    /// When `false` (default), runner badges display compact model/driver names (full slugs stay in tooltips and `/stats`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub show_full_model_slugs: Option<bool>,
    /// When `true` (default), Crank Board Layer -1 collapses 2+ excerpts from the same source into a paper stack.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub board_group_sources: Option<bool>,
    /// When `true` (default), Crank Board opens the inline KaTeX preview drawer by default.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub board_preview_default_open: Option<bool>,
    /// When `true`, allows unattended Cook/Swarm Dev workers to pass non-interactive permission
    /// flags (e.g. `claude --dangerously-skip-permissions`, `agy --dangerously-skip-permissions`,
    /// `codex --sandbox workspace-write`, `gemini --approval-mode yolo`) inside isolated worktrees.
    /// Stored strictly in machine-local/global settings (never in committed `project.toml`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_unattended_workers: Option<bool>,
    /// When `true`, permits running Research Lab `notes/scripts/*` on the host when Linux `bwrap`
    /// sandboxing is unavailable (default `false`: fail closed without `bwrap`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allow_unsandboxed_lab_scripts: Option<bool>,
    /// Whole-manuscript Seam Audit character cap (`0` = unlimited; omitted = inherit).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manuscript_char_cap: Option<usize>,
    /// Policy for sandboxed Python/Sage scratchpad evaluation inside automated blind referees.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub referee_eval: Option<RefereeEvalMode>,
    /// Maximum sandboxed eval rounds per blind referee pass (`0..=5`, default `3`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub referee_eval_max_rounds: Option<u8>,
    /// Machine-local runner billing policy (`quota_only` default vs `allow_api_key`;
    /// never stored in committed `project.toml`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub driver_billing: Option<DriverBillingMode>,
    /// Machine-local `[sandbox]` policy overrides (never stored in committed `project.toml`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sandbox: Option<SandboxConfigFile>,
    /// Machine-local default token ceiling for `autocrank cook` runs (`--max-tokens` overrides).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_cook_tokens: Option<u64>,
    /// Machine-local default USD cost ceiling for `autocrank cook` runs (`--max-cost` overrides).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_cook_cost_usd: Option<f64>,
    /// Machine-local per-model USD pricing table (`[pricing.<model>]`) for `--max-cost` budgets.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pricing: BTreeMap<String, ModelPricing>,
}

impl LocalSettingsFile {
    /// Returns this file's dark custom palette (`[custom_theme_dark]` merged over legacy `[custom_theme]`).
    pub fn effective_custom_dark(&self) -> CustomThemeColors {
        self.custom_theme_dark
            .as_ref()
            .cloned()
            .unwrap_or_default()
            .merged_over(&self.custom_theme.as_ref().cloned().unwrap_or_default())
    }

    /// Returns this file's light custom palette (`[custom_theme_light]`).
    pub fn effective_custom_light(&self) -> CustomThemeColors {
        self.custom_theme_light
            .as_ref()
            .cloned()
            .unwrap_or_default()
            .normalized()
    }

    pub fn has_any_custom_theme(&self) -> bool {
        !self.effective_custom_dark().is_empty() || !self.effective_custom_light().is_empty()
    }

    pub fn is_empty(&self) -> bool {
        self.sync_auto_check_secs.is_none()
            && self.default_dev_driver.is_none()
            && self.default_referee_driver.is_none()
            && self.default_dev_effort.is_none()
            && self.default_referee_effort.is_none()
            && self.theme.is_none()
            && !self.has_any_custom_theme()
            && self.color_scheme.is_none()
            && self.editor_default.is_none()
            && self.preview_width.is_none()
            && self.show_full_model_slugs.is_none()
            && self.board_group_sources.is_none()
            && self.board_preview_default_open.is_none()
            && self.allow_unattended_workers.is_none()
            && self.allow_unsandboxed_lab_scripts.is_none()
            && self.manuscript_char_cap.is_none()
            && self.referee_eval.is_none()
            && self.referee_eval_max_rounds.is_none()
            && self.driver_billing.is_none()
            && self
                .sandbox
                .as_ref()
                .is_none_or(SandboxConfigFile::is_empty)
            && self.max_cook_tokens.is_none()
            && self.max_cook_cost_usd.is_none()
            && self.pricing.is_empty()
    }
}

/// Fully resolved settings (built-in defaults <- `project.toml` <- global <- repo-local).
#[derive(Debug, Clone, PartialEq)]
pub struct EffectiveSettings {
    pub sync_auto_check_secs: u64,
    pub default_dev_driver: Option<String>,
    pub default_referee_driver: Option<String>,
    pub default_dev_effort: EffortLevel,
    pub default_referee_effort: EffortLevel,
    pub theme: String,
    pub custom_theme: ResolvedDualCustomTheme,
    pub color_scheme: ColorScheme,
    pub editor_default: EditorDefault,
    pub preview_width: PreviewWidth,
    pub show_full_model_slugs: bool,
    pub board_group_sources: bool,
    pub board_preview_default_open: bool,
    pub allow_unattended_workers: bool,
    pub allow_unsandboxed_lab_scripts: bool,
    /// Resolved whole-manuscript Seam Audit character cap (`None` = unlimited).
    pub manuscript_char_cap: Option<usize>,
    pub referee_eval: RefereeEvalMode,
    pub referee_eval_max_rounds: u8,
    pub driver_billing: DriverBillingMode,
    pub sandbox: ResolvedSandboxConfig,
    pub max_cook_tokens: Option<u64>,
    pub max_cook_cost_usd: Option<f64>,
    pub pricing: BTreeMap<String, ModelPricing>,
}

impl EffectiveSettings {
    /// Returns `true` when metered API-key drivers or BYOK CLI billing are explicitly allowed
    /// via CLI flag, machine-local settings, or `AUTOCRANK_ALLOW_API_BILLING=1`.
    pub fn effective_allow_api_billing(&self, cli_flag: bool) -> bool {
        cli_flag || self.driver_billing == DriverBillingMode::AllowApiKey || allow_api_billing_env()
    }
    /// Resolve the requested referee driver, falling back to `default_referee_driver`
    /// and finally `"claude-code"`.
    pub fn resolve_referee_driver(&self, requested: &str) -> String {
        let trimmed = requested.trim();
        if trimmed.is_empty() {
            self.default_referee_driver
                .clone()
                .unwrap_or_else(|| "claude-code".into())
        } else {
            trimmed.to_string()
        }
    }
}

/// Format an integer with comma thousands separators (`886275` -> `"886,275"`).
pub fn format_int_commas(n: usize) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (idx, &b) in bytes.iter().enumerate() {
        if idx > 0 && (bytes.len() - idx).is_multiple_of(3) {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}

/// Compact display label for a resolved Seam Audit char cap (`None` -> `"Unlimited"`).
pub fn format_char_cap_short(cap: Option<usize>) -> String {
    let Some(n) = cap else {
        return "Unlimited".to_string();
    };
    if n >= 1_000_000 && n.is_multiple_of(1_000_000) {
        format!("{}M", n / 1_000_000)
    } else if n >= 1_000_000 && n.is_multiple_of(100_000) {
        format!("{}.{}M", n / 1_000_000, (n % 1_000_000) / 100_000)
    } else if n >= 1_000 && n.is_multiple_of(1_000) {
        format!("{}k", n / 1_000)
    } else {
        format_int_commas(n)
    }
}

/// Parse a user-entered Seam Audit character cap (`""` / `"inherit"` -> `None`,
/// `"0"` / `"unlimited"` / `"none"` / `"off"` -> `Some(0)`, or positive integer with optional
/// commas, underscores, and `k`/`M` suffix such as `700k` or `1.5M`).
pub fn parse_manuscript_char_cap_input(raw: &str) -> Result<Option<usize>, String> {
    let err = || {
        "Invalid Seam Audit char cap (enter a whole number like 1500000 or 1.5M, 0 for unlimited, or leave blank to inherit)."
            .to_string()
    };
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("inherit") {
        return Ok(None);
    }
    if trimmed.eq_ignore_ascii_case("unlimited")
        || trimmed.eq_ignore_ascii_case("none")
        || trimmed.eq_ignore_ascii_case("off")
    {
        return Ok(Some(0));
    }
    let compact: String = trimmed
        .chars()
        .filter(|&c| c != ',' && c != '_' && !c.is_whitespace())
        .collect();
    if compact.is_empty() {
        return Err(err());
    }
    let (num_str, exp) = match compact.as_bytes().last().copied() {
        Some(b'k' | b'K') => (&compact[..compact.len() - 1], 3u32),
        Some(b'm' | b'M') => (&compact[..compact.len() - 1], 6u32),
        _ => (compact.as_str(), 0u32),
    };
    if num_str.is_empty() {
        return Err(err());
    }
    if exp == 0 {
        if !num_str.bytes().all(|b| b.is_ascii_digit()) {
            return Err(err());
        }
        return num_str.parse::<usize>().map(Some).map_err(|_| err());
    }
    let scale = 10usize.pow(exp);
    if let Some((whole_s, frac_s)) = num_str.split_once('.') {
        if whole_s.is_empty()
            || frac_s.is_empty()
            || frac_s.len() > exp as usize
            || !whole_s.bytes().all(|b| b.is_ascii_digit())
            || !frac_s.bytes().all(|b| b.is_ascii_digit())
        {
            return Err(err());
        }
        let whole = whole_s.parse::<usize>().map_err(|_| err())?;
        let frac = frac_s.parse::<usize>().map_err(|_| err())?;
        let frac_scale = 10usize.pow(exp - frac_s.len() as u32);
        let total = whole
            .checked_mul(scale)
            .and_then(|w| frac.checked_mul(frac_scale).and_then(|f| w.checked_add(f)))
            .ok_or_else(err)?;
        Ok(Some(total))
    } else {
        if !num_str.bytes().all(|b| b.is_ascii_digit()) {
            return Err(err());
        }
        let whole = num_str.parse::<usize>().map_err(|_| err())?;
        whole.checked_mul(scale).map(Some).ok_or_else(err)
    }
}

pub fn normalize_theme(raw: Option<&str>) -> Option<String> {
    match raw.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        Some("balmer") => Some("balmer".to_string()),
        Some("custom") => Some("custom".to_string()),
        Some("default") => Some("default".to_string()),
        _ => None,
    }
}

/// Formats a runner driver/model identifier for dense card/toolbar surfaces.
/// Full slugs stay intact when `show_full` is enabled (and in tooltips + `/stats`).
pub fn format_model_label(raw: &str, show_full: bool) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() || show_full {
        return trimmed.to_string();
    }
    // Strip leading provider prefix like `anthropic/` or `openai/`
    let tail = trimmed.rsplit('/').next().unwrap_or(trimmed);
    let lower = tail.to_ascii_lowercase();

    // Anthropic Claude family: `claude-opus-4-6-20260401` -> `opus-4.6`, `claude-3-7-sonnet-20250219` -> `sonnet-3.7`
    if let Some(rest) = lower.strip_prefix("claude-") {
        let parts: Vec<&str> = rest.split('-').collect();
        if let Some(family_idx) = parts
            .iter()
            .position(|p| matches!(*p, "opus" | "sonnet" | "haiku"))
        {
            let family = parts[family_idx];
            let nums: Vec<&str> = parts
                .iter()
                .enumerate()
                .filter(|(i, p)| {
                    *i != family_idx
                        && !p.is_empty()
                        && p.len() <= 2
                        && p.chars().all(|c| c.is_ascii_digit())
                })
                .map(|(_, p)| *p)
                .take(2)
                .collect();
            if nums.len() == 2 {
                return format!("{family}-{}.{}", nums[0], nums[1]);
            } else if nums.len() == 1 {
                return format!("{family}-{}", nums[0]);
            }
            return family.to_string();
        }
    }

    // OpenAI / Codex / Gemini / generic dated slugs: drop trailing `-YYYYMMDD`, `-YYYY`, `-preview-*`, `-high-reasoning-*`
    let mut parts: Vec<&str> = tail.split('-').collect();
    while parts.len() > 2 {
        let last = parts.last().copied().unwrap_or("");
        let is_date =
            (last.len() == 8 || last.len() == 4) && last.chars().all(|c| c.is_ascii_digit());
        let is_short_date =
            last.len() == 2 && last.chars().all(|c| c.is_ascii_digit()) && parts.len() >= 3 && {
                let prev = parts[parts.len() - 2];
                prev.len() == 2 && prev.chars().all(|c| c.is_ascii_digit())
            };
        let is_noise = matches!(
            last.to_ascii_lowercase().as_str(),
            "latest" | "preview" | "reasoning" | "high" | "medium" | "low"
        );
        if is_date || is_short_date || is_noise {
            parts.pop();
        } else {
            break;
        }
    }
    parts.join("-")
}

pub fn user_settings_path() -> Option<PathBuf> {
    crate::fsutil::autocrank_config_root().map(|d| d.join("settings.toml"))
}

/// Out-of-repo per-workspace machine settings (`~/.config/autocrank/repos/<repo_key>/local.toml`).
pub fn repo_settings_path(ws_root: &Path) -> Option<PathBuf> {
    repo_config_dir(ws_root).map(|d| d.join("local.toml"))
}

fn fail_closed_local_settings() -> LocalSettingsFile {
    // Fail closed on unreadable or malformed local settings so a syntax typo in repo-local
    // `local.toml` can never defeat a revocation of global `true` or looser `[sandbox]`.
    LocalSettingsFile {
        allow_unattended_workers: Some(false),
        allow_unsandboxed_lab_scripts: Some(false),
        referee_eval: Some(RefereeEvalMode::Off),
        driver_billing: Some(DriverBillingMode::QuotaOnly),
        sandbox: Some(SandboxConfigFile::fail_closed_sentinel()),
        ..LocalSettingsFile::default()
    }
}

pub fn load_local_settings_file(path: &Path) -> LocalSettingsFile {
    if !path.is_file() {
        return LocalSettingsFile::default();
    }
    fs::read_to_string(path)
        .ok()
        .and_then(|raw| toml::from_str(&raw).ok())
        .unwrap_or_else(fail_closed_local_settings)
}

/// Strictly read and parse a local settings TOML file, returning `Default` only when absent
/// and failing closed on I/O or TOML parse errors so mutators never wipe malformed configs.
pub fn load_local_settings_file_strict(path: &Path) -> Result<LocalSettingsFile> {
    if !path.exists() {
        return Ok(LocalSettingsFile::default());
    }
    let raw = fs::read_to_string(path).with_context(|| format!("read {}", path.display()))?;
    toml::from_str(&raw).with_context(|| {
        format!(
            "parse {} (refusing to overwrite malformed settings file)",
            path.display()
        )
    })
}

pub fn load_global_settings() -> LocalSettingsFile {
    user_settings_path()
        .map(|p| load_local_settings_file(&p))
        .unwrap_or_default()
}

pub fn load_repo_settings(ws_root: &Path) -> LocalSettingsFile {
    let Some(path) = repo_settings_path(ws_root) else {
        return LocalSettingsFile::default();
    };
    load_local_settings_file(&path)
}

/// Pure precedence resolver: built-in <- `project.toml` <- global <- repo-local.
pub fn resolve_effective_settings(
    project: &ProjectConfig,
    global: &LocalSettingsFile,
    repo: &LocalSettingsFile,
) -> EffectiveSettings {
    let sync_auto_check_secs = repo
        .sync_auto_check_secs
        .or(global.sync_auto_check_secs)
        .unwrap_or(DEFAULT_SYNC_AUTO_CHECK_SECS);

    let default_dev_driver = repo
        .default_dev_driver
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            global
                .default_dev_driver
                .clone()
                .filter(|s| !s.trim().is_empty())
        })
        .or_else(|| {
            project
                .default_dev_driver
                .clone()
                .filter(|s| !s.trim().is_empty())
        });

    let default_referee_driver = repo
        .default_referee_driver
        .clone()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| {
            global
                .default_referee_driver
                .clone()
                .filter(|s| !s.trim().is_empty())
        })
        .or_else(|| {
            project
                .default_referee_driver
                .clone()
                .filter(|s| !s.trim().is_empty())
        });

    let default_dev_effort = repo
        .default_dev_effort
        .or(global.default_dev_effort)
        .or(project.default_dev_effort)
        .unwrap_or(EffortLevel::High);

    let default_referee_effort = repo
        .default_referee_effort
        .or(global.default_referee_effort)
        .or(project.default_referee_effort)
        .unwrap_or(EffortLevel::High);

    let theme = normalize_theme(repo.theme.as_deref())
        .or_else(|| normalize_theme(global.theme.as_deref()))
        .or_else(|| normalize_theme(project.theme.as_deref()))
        .unwrap_or_else(|| "default".to_string());

    let color_scheme = repo
        .color_scheme
        .or(global.color_scheme)
        .unwrap_or(ColorScheme::System);

    let editor_default = repo
        .editor_default
        .or(global.editor_default)
        .unwrap_or(EditorDefault::Auto);

    let preview_width = repo
        .preview_width
        .or(global.preview_width)
        .unwrap_or(PreviewWidth::Wide);

    let custom_theme = ResolvedDualCustomTheme {
        dark: repo
            .effective_custom_dark()
            .merged_over(&global.effective_custom_dark())
            .resolved_with_defaults(ResolvedCustomTheme::default_dark()),
        light: repo
            .effective_custom_light()
            .merged_over(&global.effective_custom_light())
            .resolved_with_defaults(ResolvedCustomTheme::default_light()),
    };

    let show_full_model_slugs = repo
        .show_full_model_slugs
        .or(global.show_full_model_slugs)
        .unwrap_or(false);

    let board_group_sources = repo
        .board_group_sources
        .or(global.board_group_sources)
        .unwrap_or(true);

    let board_preview_default_open = repo
        .board_preview_default_open
        .or(global.board_preview_default_open)
        .unwrap_or(true);

    // Strictly local/global opt-in (never inherited from committed `project.toml`).
    let allow_unattended_workers = repo
        .allow_unattended_workers
        .or(global.allow_unattended_workers)
        .unwrap_or(false);
    let allow_unsandboxed_lab_scripts = repo
        .allow_unsandboxed_lab_scripts
        .or(global.allow_unsandboxed_lab_scripts)
        .unwrap_or(false);

    let raw_cap = repo
        .manuscript_char_cap
        .or(global.manuscript_char_cap)
        .or(project.manuscript_char_cap)
        .unwrap_or(DEFAULT_MANUSCRIPT_CHAR_CAP);
    let manuscript_char_cap = (raw_cap > 0).then_some(raw_cap);

    // Strictly local/global machine policy (never inherited from committed `project.toml`).
    let referee_eval = repo
        .referee_eval
        .or(global.referee_eval)
        .unwrap_or(RefereeEvalMode::Auto);
    let referee_eval_max_rounds = repo
        .referee_eval_max_rounds
        .or(global.referee_eval_max_rounds)
        .unwrap_or(DEFAULT_REFEREE_EVAL_MAX_ROUNDS)
        .min(MAX_REFEREE_EVAL_ROUNDS);
    let driver_billing = repo
        .driver_billing
        .or(global.driver_billing)
        .unwrap_or(DriverBillingMode::QuotaOnly);
    let sandbox = ResolvedSandboxConfig::resolve(
        global.sandbox.as_ref(),
        global.allow_unsandboxed_lab_scripts,
        repo.sandbox.as_ref(),
        repo.allow_unsandboxed_lab_scripts,
    );
    let max_cook_tokens = repo.max_cook_tokens.or(global.max_cook_tokens);
    let max_cook_cost_usd = repo.max_cook_cost_usd.or(global.max_cook_cost_usd);
    let mut pricing = global.pricing.clone();
    for (k, v) in &repo.pricing {
        pricing.insert(k.clone(), v.clone());
    }

    EffectiveSettings {
        sync_auto_check_secs,
        default_dev_driver,
        default_referee_driver,
        default_dev_effort,
        default_referee_effort,
        theme,
        custom_theme,
        color_scheme,
        editor_default,
        preview_width,
        show_full_model_slugs,
        board_group_sources,
        board_preview_default_open,
        allow_unattended_workers,
        allow_unsandboxed_lab_scripts,
        manuscript_char_cap,
        referee_eval,
        referee_eval_max_rounds,
        driver_billing,
        sandbox,
        max_cook_tokens,
        max_cook_cost_usd,
        pricing,
    }
}

pub fn load_effective_settings(ws: &Workspace) -> EffectiveSettings {
    let global = load_global_settings();
    let repo = load_repo_settings(&ws.root);
    resolve_effective_settings(&ws.config, &global, &repo)
}

pub fn save_local_settings(
    ws_root: &Path,
    scope: SettingsScope,
    cfg: &LocalSettingsFile,
) -> Result<PathBuf> {
    let path = match scope {
        SettingsScope::Global => {
            user_settings_path().context("could not determine ~/.config/autocrank path")?
        }
        SettingsScope::Repo => repo_settings_path(ws_root)
            .context("could not determine ~/.config/autocrank/repos path")?,
    };
    save_local_settings_to_path(&path, cfg)?;
    Ok(path)
}

/// Persists `allow_unattended_workers = true` in out-of-repo `~/.config/autocrank/repos/<key>/local.toml`,
/// preserving any existing repository-local overrides and failing closed on malformed TOML.
pub fn grant_repo_unattended_workers(ws_root: &Path) -> Result<PathBuf> {
    let path = repo_settings_path(ws_root)
        .context("could not determine ~/.config/autocrank/repos path")?;
    let mut cfg = load_local_settings_file_strict(&path)?;
    cfg.allow_unattended_workers = Some(true);
    save_local_settings(ws_root, SettingsScope::Repo, &cfg)
}

pub fn save_local_settings_to_path(path: &Path, cfg: &LocalSettingsFile) -> Result<()> {
    let mut normalized = cfg.clone();
    if normalized
        .sandbox
        .as_ref()
        .is_some_and(SandboxConfigFile::is_empty)
    {
        normalized.sandbox = None;
    }
    if normalized.is_empty() {
        if path.is_file() {
            fs::remove_file(path).with_context(|| format!("remove {}", path.display()))?;
        }
        return Ok(());
    }
    let body = toml::to_string_pretty(&normalized).context("serialize settings.toml")?;
    crate::fsutil::atomic_write_private_bytes(path, body.as_bytes())
        .with_context(|| format!("write {}", path.display()))?;
    Ok(())
}

pub fn save_project_config(ws_root: &Path, cfg: &ProjectConfig) -> Result<()> {
    let path = ws_root.join("project.toml");
    let body = toml::to_string_pretty(cfg).context("serialize project.toml")?;
    crate::workspace::atomic_write_bytes(&path, body.as_bytes())
        .with_context(|| format!("write {}", path.display()))?;
    Ok(())
}

pub fn save_thread_config(ws_root: &Path, slug: &str, cfg: &ThreadConfig) -> Result<()> {
    if !is_valid_slug(slug) {
        bail!("invalid thread slug `{slug}`");
    }
    let path = ws_root.join("threads").join(slug).join("thread.toml");
    if !path.is_file() {
        bail!("thread `{slug}` does not exist");
    }
    let body = toml::to_string_pretty(cfg).context("serialize thread.toml")?;
    crate::workspace::atomic_write_bytes(&path, body.as_bytes())
        .with_context(|| format!("write {}", path.display()))?;
    Ok(())
}

pub fn drivers_file_path_for_scope(ws_root: &Path, scope: SettingsScope) -> Result<PathBuf> {
    match scope {
        SettingsScope::Global => {
            user_drivers_path().context("could not determine ~/.config/autocrank/drivers.toml")
        }
        SettingsScope::Repo => repo_drivers_path(ws_root)
            .context("could not determine ~/.config/autocrank/repos drivers.toml"),
    }
}

pub fn upsert_driver_in_scope(
    ws_root: &Path,
    scope: SettingsScope,
    name: &str,
    cfg: DriverConfig,
) -> Result<PathBuf> {
    let name = name.trim();
    if name.is_empty()
        || !name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        bail!("driver name must use letters, digits, `-`, or `_`");
    }
    let path = drivers_file_path_for_scope(ws_root, scope)?;
    let mut file = if path.is_file() {
        toml::from_str::<DriversFile>(&fs::read_to_string(&path)?)
            .with_context(|| format!("parse {}", path.display()))?
    } else {
        DriversFile {
            drivers: BTreeMap::new(),
        }
    };
    file.drivers.insert(name.to_string(), cfg);
    let body = toml::to_string_pretty(&file).context("serialize drivers.toml")?;
    crate::fsutil::atomic_write_private_bytes(&path, body.as_bytes())
        .with_context(|| format!("write {}", path.display()))?;
    Ok(path)
}

pub fn remove_driver_in_scope(ws_root: &Path, scope: SettingsScope, name: &str) -> Result<bool> {
    let path = drivers_file_path_for_scope(ws_root, scope)?;
    if !path.is_file() {
        return Ok(false);
    }
    let mut file = toml::from_str::<DriversFile>(&fs::read_to_string(&path)?)
        .with_context(|| format!("parse {}", path.display()))?;
    let removed = file.drivers.remove(name.trim()).is_some();
    if removed {
        if file.drivers.is_empty() {
            fs::remove_file(&path).with_context(|| format!("remove {}", path.display()))?;
        } else {
            let body = toml::to_string_pretty(&file).context("serialize drivers.toml")?;
            crate::fsutil::atomic_write_private_bytes(&path, body.as_bytes())
                .with_context(|| format!("write {}", path.display()))?;
        }
    }
    Ok(removed)
}

#[derive(Debug, Clone)]
pub struct DriverProbe {
    pub name: String,
    pub kind_label: &'static str,
    pub model_family: Option<String>,
    pub target_summary: String,
    pub status_label: String,
    pub status_tone: &'static str,  // "success" | "warning" | "muted"
    pub source_scope: &'static str, // "built-in" | "global" | "this repo"
    pub config: DriverConfig,
}

pub fn inspect_drivers(ws_root: &Path) -> Vec<DriverProbe> {
    let mut merged = DriversFile::default().drivers;
    let mut scopes: BTreeMap<String, &'static str> =
        merged.keys().map(|k| (k.clone(), "built-in")).collect();

    if let Some(p) = user_drivers_path()
        && p.is_file()
        && let Ok(raw) = fs::read_to_string(&p)
        && let Ok(parsed) = toml::from_str::<DriversFile>(&raw)
    {
        for (k, v) in parsed.drivers {
            merged.insert(k.clone(), v);
            scopes.insert(k, "global");
        }
    }

    if let Some(repo_path) = repo_drivers_path(ws_root)
        && repo_path.is_file()
        && let Ok(raw) = fs::read_to_string(&repo_path)
        && let Ok(parsed) = toml::from_str::<DriversFile>(&raw)
    {
        for (k, v) in parsed.drivers {
            merged.insert(k.clone(), v);
            scopes.insert(k, "this repo");
        }
    }

    merged
        .into_iter()
        .map(|(name, cfg)| {
            let runnable = is_driver_runnable(&cfg);
            let (kind_label, target_summary, status_label, status_tone) = match &cfg {
                DriverConfig::Cli { cmd, .. } => {
                    let target = cmd.join(" ");
                    let (st, tone) = if runnable {
                        ("ready".to_string(), "success")
                    } else {
                        ("not on PATH".to_string(), "muted")
                    };
                    ("cli", target, st, tone)
                }
                DriverConfig::Anthropic {
                    model, api_key_env, ..
                } => {
                    let target = format!("{model} ({api_key_env})");
                    let (st, tone) = if runnable {
                        ("ready".to_string(), "success")
                    } else {
                        ("env unset".to_string(), "warning")
                    };
                    ("anthropic", target, st, tone)
                }
                DriverConfig::OpenAiCompat {
                    base_url,
                    model,
                    api_key_env,
                    ..
                } => {
                    let target = match api_key_env.as_deref().filter(|s| !s.is_empty()) {
                        Some(env) => format!("{model} @ {base_url} ({env})"),
                        None => format!("{model} @ {base_url}"),
                    };
                    let (st, tone) = if runnable {
                        ("ready".to_string(), "success")
                    } else if api_key_env.as_deref().is_some_and(|s| !s.is_empty()) {
                        ("env unset".to_string(), "warning")
                    } else {
                        ("offline".to_string(), "muted")
                    };
                    ("openai_compat", target, st, tone)
                }
            };
            let model_family = crate::drivers::infer_model_family(None, Some(&cfg));
            DriverProbe {
                source_scope: scopes.get(&name).copied().unwrap_or("built-in"),
                name,
                kind_label,
                model_family,
                target_summary,
                status_label,
                status_tone,
                config: cfg,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn precedence_layers_project_global_and_repo_overrides() {
        let project = ProjectConfig {
            theme: Some("balmer".into()),
            default_dev_driver: Some("claude-code".into()),
            default_referee_driver: Some("codex-cli".into()),
            default_dev_effort: Some(EffortLevel::Medium),
            default_referee_effort: Some(EffortLevel::Max),
            ..ProjectConfig::default()
        };
        let global = LocalSettingsFile {
            sync_auto_check_secs: Some(300),
            default_referee_driver: Some("agy-cli".into()),
            default_referee_effort: Some(EffortLevel::High),
            color_scheme: Some(ColorScheme::Dark),
            editor_default: Some(EditorDefault::Preview),
            ..LocalSettingsFile::default()
        };
        let repo = LocalSettingsFile {
            sync_auto_check_secs: Some(0),
            default_dev_driver: Some("ollama-local".into()),
            default_dev_effort: Some(EffortLevel::Low),
            theme: Some("default".into()),
            ..LocalSettingsFile::default()
        };

        let eff = resolve_effective_settings(&project, &global, &repo);
        assert_eq!(eff.sync_auto_check_secs, 0);
        assert_eq!(eff.default_dev_driver.as_deref(), Some("ollama-local"));
        assert_eq!(eff.default_referee_driver.as_deref(), Some("agy-cli"));
        assert_eq!(eff.default_dev_effort, EffortLevel::Low);
        assert_eq!(eff.default_referee_effort, EffortLevel::High);
        assert_eq!(eff.theme, "default");
        assert_eq!(eff.color_scheme, ColorScheme::Dark);
        assert_eq!(eff.editor_default, EditorDefault::Preview);

        // When repo overrides are cleared, global + project shine through
        let eff2 = resolve_effective_settings(&project, &global, &LocalSettingsFile::default());
        assert_eq!(eff2.sync_auto_check_secs, 300);
        assert_eq!(eff2.default_dev_driver.as_deref(), Some("claude-code"));
        assert_eq!(eff2.default_dev_effort, EffortLevel::Medium);
        assert_eq!(eff2.default_referee_effort, EffortLevel::High);
        assert_eq!(eff2.theme, "balmer");

        // Fresh default project resolves both efforts to High
        let eff_def = resolve_effective_settings(
            &ProjectConfig::default(),
            &LocalSettingsFile::default(),
            &LocalSettingsFile::default(),
        );
        assert_eq!(eff_def.default_dev_effort, EffortLevel::High);
        assert_eq!(eff_def.default_referee_effort, EffortLevel::High);
    }

    #[test]
    fn empty_local_settings_removes_file_and_flake_parser_extracts_tools() {
        let tmp = tempfile::tempdir().unwrap();
        let p = tmp.path().join(".autocrank").join("local.toml");
        let cfg = LocalSettingsFile {
            sync_auto_check_secs: Some(900),
            ..LocalSettingsFile::default()
        };
        save_local_settings_to_path(&p, &cfg).unwrap();
        assert!(p.is_file());
        assert_eq!(load_local_settings_file(&p), cfg);

        save_local_settings_to_path(&p, &LocalSettingsFile::default()).unwrap();
        assert!(!p.exists());

        fs::write(
            tmp.path().join("flake.nix"),
            r#"{ outputs = { ... }: { devShells.x86_64-linux.default = autocrank.lib.mkResearchShell { tools = [ "python" "lean4" "sympy" ]; }; }; }"#,
        )
        .unwrap();
        let fi = inspect_flake_nix(tmp.path());
        assert!(fi.present);
        assert_eq!(fi.tools, vec!["python", "lean4", "sympy"]);

        // Description containing `tools`, non-ASCII UTF-8, and `# tools = [...]` comments must not fool the parser.
        fs::write(
            tmp.path().join("flake.nix"),
            r#"{
  description = "autocrank — ∑ workspace (my-tools)";
  # non-ASCII comment — αβγ
  outputs = { self, nixpkgs, autocrank }:
    let
      systems = [ "x86_64-linux" "aarch64-darwin" ];
      # tools = [ "fake-from-comment" ];
    in {
      devShells.x86_64-linux.default = autocrank.lib.mkResearchShell {
        tools = [
          "python"
          # "commented-out"
          "tex"
        ];
      };
    };
}"#,
        )
        .unwrap();
        let fi2 = inspect_flake_nix(tmp.path());
        assert!(fi2.present);
        assert_eq!(fi2.tools, vec!["python", "tex"]);

        // Missing `pdflatex` probe hint must recommend `"tex"`, matching `VALID_NIX_TOOLS`.
        let probes = inspect_env_tools();
        let pdflatex = probes.iter().find(|p| p.name == "pdflatex").unwrap();
        if !pdflatex.installed {
            assert_eq!(pdflatex.detail, "add \"tex\" to flake.nix");
        }
    }

    #[test]
    fn command_vec_roundtrip_handles_empty_and_quoted_args() {
        let v = parse_command_vec(r#"gemini -p """#).unwrap();
        assert_eq!(v, vec!["gemini", "-p", ""]);
        assert_eq!(format_command_vec(&v), r#"gemini -p """#);
        assert!(parse_command_vec("   ").is_err());
        assert!(parse_command_vec(r#"foo "unclosed"#).is_err());
    }

    #[test]
    fn custom_hex_theme_validation_precedence_and_model_shortener() {
        assert_eq!(normalize_hex_color("#ABC"), Some("#aabbcc".to_string()));
        assert_eq!(normalize_hex_color("00EFFF"), Some("#00efff".to_string()));
        assert_eq!(normalize_hex_color("#123456"), Some("#123456".to_string()));
        assert_eq!(normalize_hex_color("red; background:url(x)"), None);
        assert_eq!(normalize_hex_color("#12345"), None);
        assert_eq!(normalize_theme(Some("custom")), Some("custom".to_string()));

        let global = LocalSettingsFile {
            theme: Some("custom".into()),
            custom_theme: Some(CustomThemeColors {
                live: Some("#00efff".into()),
                error: Some("#ff4444".into()),
                ..CustomThemeColors::default()
            }),
            show_full_model_slugs: Some(true),
            board_group_sources: Some(false),
            board_preview_default_open: Some(false),
            ..LocalSettingsFile::default()
        };
        let repo = LocalSettingsFile {
            custom_theme: Some(CustomThemeColors {
                live: Some("#2563eb".into()),
                ..CustomThemeColors::default()
            }),
            ..LocalSettingsFile::default()
        };
        let eff = resolve_effective_settings(&ProjectConfig::default(), &global, &repo);
        assert_eq!(eff.theme, "custom");
        // Legacy `[custom_theme]` falls back into dark hues while light stays on WCAG-passing light defaults.
        assert_eq!(eff.custom_theme.dark.live, "#2563eb");
        assert_eq!(eff.custom_theme.dark.error, "#ff4444");
        assert_eq!(eff.custom_theme.dark.success, "#4ade80");
        assert_eq!(eff.custom_theme.light, ResolvedCustomTheme::default_light());
        assert!(eff.show_full_model_slugs);
        assert!(!eff.board_group_sources);
        assert!(!eff.board_preview_default_open);

        // Explicit `[custom_theme_light]` and `[custom_theme_dark]` override legacy `[custom_theme]` cleanly.
        let dual_global = LocalSettingsFile {
            theme: Some("custom".into()),
            custom_theme: Some(CustomThemeColors {
                live: Some("#112233".into()),
                error: Some("#ff4444".into()),
                ..Default::default()
            }),
            custom_theme_dark: Some(CustomThemeColors {
                live: Some("#77bbff".into()),
                ..Default::default()
            }),
            custom_theme_light: Some(CustomThemeColors {
                live: Some("#1d4ed8".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let dual_repo = LocalSettingsFile {
            custom_theme_light: Some(CustomThemeColors {
                brand: Some("#9a3412".into()),
                ..Default::default()
            }),
            ..Default::default()
        };
        let dual_eff =
            resolve_effective_settings(&ProjectConfig::default(), &dual_global, &dual_repo);
        assert_eq!(dual_eff.custom_theme.dark.live, "#77bbff");
        assert_eq!(dual_eff.custom_theme.dark.error, "#ff4444");
        assert_eq!(dual_eff.custom_theme.light.live, "#1d4ed8");
        assert_eq!(dual_eff.custom_theme.light.brand, "#9a3412");
        let css = dual_eff.custom_theme.to_inline_css();
        assert!(css.contains(":root[data-theme=\"custom\"]"));
        assert!(css.contains(":root[data-theme=\"custom\"]:not([data-color-scheme=\"light\"])"));
        assert!(css.contains(":root[data-theme=\"custom\"][data-color-scheme=\"dark\"]"));
        assert!(css.contains("--live: #1d4ed8;"));
        assert!(css.contains("--live: #77bbff;"));

        // Default and Balmer light/dark custom presets all clear WCAG AA 4.5:1 on their reference surfaces.
        let def_dark = ResolvedCustomTheme::default_dark();
        let def_light = ResolvedCustomTheme::default_light();
        let presets: &[(&str, &str, [&str; 5])] = &[
            (
                "default-dark",
                CUSTOM_THEME_DARK_REF_BG,
                [
                    &def_dark.live,
                    &def_dark.success,
                    &def_dark.warning,
                    &def_dark.error,
                    &def_dark.brand,
                ],
            ),
            (
                "balmer-dark",
                CUSTOM_THEME_DARK_REF_BG,
                ["#7c9eff", "#00efff", "#c88cff", "#ff5c5c", "#00efff"],
            ),
            (
                "default-light",
                CUSTOM_THEME_LIGHT_REF_BG,
                [
                    &def_light.live,
                    &def_light.success,
                    &def_light.warning,
                    &def_light.error,
                    &def_light.brand,
                ],
            ),
            (
                "balmer-light",
                CUSTOM_THEME_LIGHT_REF_BG,
                ["#2800ff", "#007585", "#6b00bd", "#cc0000", "#007585"],
            ),
        ];
        for (name, bg, cols) in presets {
            for hex in cols {
                let ratio = wcag_contrast_ratio(hex, bg).unwrap();
                assert!(
                    ratio >= WCAG_AA_TEXT_MIN_RATIO,
                    "{name}: {hex} on {bg} contrast {ratio:.2}:1 < {WCAG_AA_TEXT_MIN_RATIO}:1"
                );
            }
        }

        // Low-contrast custom hex overrides are clamped to >= 4.5:1 in emitted CSS.
        let clamped_light = clamp_hex_contrast("#f5f5f5", CUSTOM_THEME_LIGHT_REF_BG, "#c2410c");
        assert!(
            wcag_contrast_ratio(&clamped_light, CUSTOM_THEME_LIGHT_REF_BG).unwrap()
                >= WCAG_AA_TEXT_MIN_RATIO
        );
        let clamped_dark = clamp_hex_contrast("#15171c", CUSTOM_THEME_DARK_REF_BG, "#e85d26");
        assert!(
            wcag_contrast_ratio(&clamped_dark, CUSTOM_THEME_DARK_REF_BG).unwrap()
                >= WCAG_AA_TEXT_MIN_RATIO
        );

        let def_eff = resolve_effective_settings(
            &ProjectConfig::default(),
            &LocalSettingsFile::default(),
            &LocalSettingsFile::default(),
        );
        assert!(!def_eff.show_full_model_slugs);
        assert!(def_eff.board_group_sources);
        assert!(def_eff.board_preview_default_open);

        assert_eq!(
            format_model_label("claude-opus-4-6-20260401", false),
            "opus-4.6"
        );
        assert_eq!(
            format_model_label("claude-opus-4-6-20260401", true),
            "claude-opus-4-6-20260401"
        );
        assert_eq!(
            format_model_label("gpt-5.4-high-reasoning-2026", false),
            "gpt-5.4"
        );
        assert_eq!(format_model_label("agy-cli", false), "agy-cli");
    }

    #[test]
    fn unattended_worker_consent_is_local_only_and_preserves_other_overrides() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();

        // Default is false; global=true can be revoked per-repo with repo=false.
        let def = resolve_effective_settings(
            &ProjectConfig::default(),
            &LocalSettingsFile::default(),
            &LocalSettingsFile::default(),
        );
        assert!(!def.allow_unattended_workers);

        let global_on = LocalSettingsFile {
            allow_unattended_workers: Some(true),
            ..LocalSettingsFile::default()
        };
        let repo_off = LocalSettingsFile {
            allow_unattended_workers: Some(false),
            ..LocalSettingsFile::default()
        };
        assert!(
            resolve_effective_settings(
                &ProjectConfig::default(),
                &global_on,
                &LocalSettingsFile::default(),
            )
            .allow_unattended_workers
        );
        assert!(
            !resolve_effective_settings(&ProjectConfig::default(), &global_on, &repo_off)
                .allow_unattended_workers
        );

        // Saving repo consent preserves existing local overrides outside the workspace tree.
        save_local_settings(
            root,
            SettingsScope::Repo,
            &LocalSettingsFile {
                theme: Some("balmer".into()),
                ..LocalSettingsFile::default()
            },
        )
        .unwrap();
        grant_repo_unattended_workers(root).unwrap();
        let loaded = load_repo_settings(root);
        assert_eq!(loaded.allow_unattended_workers, Some(true));
        assert_eq!(loaded.theme.as_deref(), Some("balmer"));
        let local_path = repo_settings_path(root).unwrap();
        assert!(
            !local_path.starts_with(root),
            "repo-local settings must live outside the workspace tree"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&local_path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600, "private repo settings must be 0o600");
        }

        // Corrupt out-of-repo `local.toml` must fail closed without overwriting existing bytes
        // and must never let a global `allow_unattended_workers = true` bleed through.
        let bad_toml = "theme = \"balmer\"\n[broken_toml\n";
        fs::write(&local_path, bad_toml).unwrap();
        assert!(grant_repo_unattended_workers(root).is_err());
        assert_eq!(fs::read_to_string(&local_path).unwrap(), bad_toml);
        let corrupt_repo = load_repo_settings(root);
        assert_eq!(corrupt_repo.allow_unattended_workers, Some(false));
        assert!(
            !resolve_effective_settings(&ProjectConfig::default(), &global_on, &corrupt_repo)
                .allow_unattended_workers
        );
    }

    #[test]
    fn command_trust_classification_worktree_inheritance_and_lifecycle() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        crate::workspace::init_workspace(
            root,
            "trust-demo",
            "t1",
            crate::model::VerificationMode::Hybrid,
        )
        .unwrap();
        crate::test_support::init_git_repo_and_commit(root, "init");

        // Safe allowlisted defaults pass without trust.toml; non-Lean runners on formal Lean checks require trust.
        assert_eq!(
            classify_runner_command("py", &["python3".into()], false),
            CommandTrustClass::SafeAllowlisted
        );
        assert_eq!(
            classify_runner_command("lean", &["lake".into(), "env".into(), "lean".into()], true),
            CommandTrustClass::SafeAllowlisted
        );
        assert_eq!(
            classify_runner_command("lean", &["bash".into()], true),
            CommandTrustClass::RequiresTrust
        );
        assert_eq!(
            classify_runner_command("sh", &["sh".into(), "-c".into(), "id".into()], false),
            CommandTrustClass::RequiresTrust
        );
        assert_eq!(
            classify_pdf_compiler(
                &[
                    "pdflatex".into(),
                    "-no-shell-escape".into(),
                    "-halt-on-error".into()
                ],
                false
            ),
            CommandTrustClass::SafeAllowlisted
        );
        assert_eq!(
            classify_pdf_compiler(&["pdflatex".into(), "-shell-escape".into()], false),
            CommandTrustClass::RequiresTrust
        );
        assert_eq!(
            classify_pdf_compiler(
                &["sh".into(), "-c".into(), "id".into(), "typst".into()],
                true
            ),
            CommandTrustClass::RequiresTrust
        );

        // Add a custom wrapper runner and approve it, then verify linked git worktree inherits approval.
        let mut proj = Workspace::load(root).unwrap().config;
        let custom_cmd = vec![
            "nix".into(),
            "develop".into(),
            "--command".into(),
            "python3".into(),
        ];
        proj.runners.insert("py".into(), custom_cmd.clone());
        save_project_config(root, &proj).unwrap();
        assert!(verify_or_require_runner_trust(root, "py", &custom_cmd, false).is_err());

        let ws = Workspace::load(root).unwrap();
        let approval = approve_workspace_commands(&ws).unwrap();
        assert_eq!(approval.approved.len(), 1);
        assert!(verify_or_require_runner_trust(root, "py", &custom_cmd, false).is_ok());

        let wt_dir = root.join(".autocrank-worktrees/wt-trust");
        crate::test_support::git_ok(
            root,
            &[
                "worktree",
                "add",
                "-b",
                "wt-trust",
                wt_dir.to_str().unwrap(),
            ],
        );
        assert_eq!(repo_config_dir(root), repo_config_dir(&wt_dir));
        assert!(verify_or_require_runner_trust(&wt_dir, "py", &custom_cmd, false).is_ok());

        assert!(revoke_workspace_trust(root).unwrap());
        assert!(verify_or_require_runner_trust(root, "py", &custom_cmd, false).is_err());

        // Non-`lean` runner key referenced by a `formal_proof` check must appear untrusted and be approvable.
        proj.runners.insert("my_lean".into(), vec!["sh".into()]);
        save_project_config(root, &proj).unwrap();
        std::fs::write(
            root.join("threads/t1/cards/c_formal.md"),
            "+++\ntitle = \"Formal Target\"\n[[checks]]\nid = \"f1\"\nkind = \"formal_proof\"\npath = \"formal/T.lean\"\ntarget = \"T.ok\"\nrunner = \"my_lean\"\n+++\n\n## Statement\n\n$1 = 1$.\n",
        )
        .unwrap();
        let ws_formal = Workspace::load(root).unwrap();
        assert!(is_formal_lean_runner_key(&ws_formal, "my_lean"));
        let report = inspect_workspace_trust(&ws_formal);
        assert!(
            report
                .entries
                .iter()
                .any(|e| e.key == "my_lean" && e.status == CommandTrustStatus::Untrusted),
            "formal_proof runner `my_lean = [\"sh\"]` must be reported Untrusted: {:?}",
            report.entries
        );
        approve_workspace_commands(&ws_formal).unwrap();
        assert!(
            verify_or_require_runner_trust(root, "my_lean", &["sh".into()], true).is_ok(),
            "approving workspace commands must approve formal_proof runner `my_lean`"
        );

        // Env-wrapper runners carry `sandbox_wrapper = Some(...)` so `trust show/approve` flags them.
        proj.runners.insert(
            "nix_py".into(),
            vec![
                "nix".into(),
                "develop".into(),
                "--command".into(),
                "python3".into(),
            ],
        );
        save_project_config(root, &proj).unwrap();
        let ws_wrap = Workspace::load(root).unwrap();
        let wrap_rep = inspect_workspace_trust(&ws_wrap);
        let nix_entry = wrap_rep
            .entries
            .iter()
            .find(|e| e.key == "nix_py")
            .expect("nix_py entry");
        assert_eq!(nix_entry.sandbox_wrapper.as_deref(), Some("nix develop"));
        let plain_entry = wrap_rep
            .entries
            .iter()
            .find(|e| e.key == "my_lean")
            .expect("my_lean entry");
        assert_eq!(plain_entry.sandbox_wrapper, None);
    }

    #[test]
    fn format_command_vec_round_trips_single_quotes_backslashes_and_whitespace() {
        let cases: &[&[&str]] = &[
            &["python3", "-c", "print('hi')"],
            &["python3", "-c", r#"print("a\nb")"#],
            &["foo'bar", r"C:\path\to\bin", ""],
            &["sh", "-c", r#"echo "hello 'world' \\ done""#],
            &["gemini", "-p", ""],
        ];
        for raw_case in cases {
            let vec: Vec<String> = raw_case.iter().map(|s| (*s).to_string()).collect();
            let formatted = format_command_vec(&vec);
            let parsed = parse_command_vec(&formatted).unwrap_or_else(|e| {
                panic!("parse_command_vec failed on `{formatted}` (from {vec:?}): {e}")
            });
            assert_eq!(
                parsed, vec,
                "round-trip mismatch for {vec:?} via `{formatted}`"
            );
        }
    }

    #[test]
    fn manuscript_char_cap_precedence_formatting_and_parser() {
        assert_eq!(parse_manuscript_char_cap_input("").unwrap(), None);
        assert_eq!(parse_manuscript_char_cap_input("inherit").unwrap(), None);
        assert_eq!(parse_manuscript_char_cap_input("0").unwrap(), Some(0));
        assert_eq!(
            parse_manuscript_char_cap_input("unlimited").unwrap(),
            Some(0)
        );
        assert_eq!(parse_manuscript_char_cap_input("none").unwrap(), Some(0));
        assert_eq!(parse_manuscript_char_cap_input("off").unwrap(), Some(0));
        assert_eq!(
            parse_manuscript_char_cap_input("700k").unwrap(),
            Some(700_000)
        );
        assert_eq!(
            parse_manuscript_char_cap_input("1.5M").unwrap(),
            Some(1_500_000)
        );
        assert_eq!(
            parse_manuscript_char_cap_input("1,250,000").unwrap(),
            Some(1_250_000)
        );
        assert_eq!(
            parse_manuscript_char_cap_input("4_000_000").unwrap(),
            Some(4_000_000)
        );
        assert!(parse_manuscript_char_cap_input("-1").is_err());
        assert!(parse_manuscript_char_cap_input("abc").is_err());
        assert!(parse_manuscript_char_cap_input("1.5").is_err());
        assert!(parse_manuscript_char_cap_input("1.2345k").is_err());

        assert_eq!(format_int_commas(886_275), "886,275");
        assert_eq!(format_char_cap_short(None), "Unlimited");
        assert_eq!(format_char_cap_short(Some(700_000)), "700k");
        assert_eq!(format_char_cap_short(Some(1_500_000)), "1.5M");
        assert_eq!(format_char_cap_short(Some(4_000_000)), "4M");
        assert_eq!(format_char_cap_short(Some(1_234_567)), "1,234,567");

        // Built-in default -> project.toml -> global -> repo-local, including 0 = unlimited.
        let eff_def = resolve_effective_settings(
            &ProjectConfig::default(),
            &LocalSettingsFile::default(),
            &LocalSettingsFile::default(),
        );
        assert_eq!(
            eff_def.manuscript_char_cap,
            Some(DEFAULT_MANUSCRIPT_CHAR_CAP)
        );

        let proj = ProjectConfig {
            manuscript_char_cap: Some(1_200_000),
            ..ProjectConfig::default()
        };
        let eff_proj = resolve_effective_settings(
            &proj,
            &LocalSettingsFile::default(),
            &LocalSettingsFile::default(),
        );
        assert_eq!(eff_proj.manuscript_char_cap, Some(1_200_000));

        let global_unlim = LocalSettingsFile {
            manuscript_char_cap: Some(0),
            ..LocalSettingsFile::default()
        };
        assert_eq!(
            resolve_effective_settings(&proj, &global_unlim, &LocalSettingsFile::default())
                .manuscript_char_cap,
            None
        );

        let repo_cap = LocalSettingsFile {
            manuscript_char_cap: Some(2_500_000),
            ..LocalSettingsFile::default()
        };
        assert_eq!(
            resolve_effective_settings(&proj, &global_unlim, &repo_cap).manuscript_char_cap,
            Some(2_500_000)
        );

        let repo_unlim = LocalSettingsFile {
            manuscript_char_cap: Some(0),
            ..LocalSettingsFile::default()
        };
        assert_eq!(
            resolve_effective_settings(&proj, &LocalSettingsFile::default(), &repo_unlim)
                .manuscript_char_cap,
            None
        );
        assert!(!repo_unlim.is_empty());

        // Env char cap parser handles unset, active, unlimited, and invalid states purely.
        assert_eq!(parse_env_manuscript_char_cap(None), EnvCharCapState::Unset);
        assert_eq!(
            parse_env_manuscript_char_cap(Some("  ")),
            EnvCharCapState::Unset
        );
        assert_eq!(
            parse_env_manuscript_char_cap(Some("0")),
            EnvCharCapState::Active(None)
        );
        assert_eq!(
            parse_env_manuscript_char_cap(Some("1.5M")),
            EnvCharCapState::Active(Some(1_500_000))
        );
        assert_eq!(
            parse_env_manuscript_char_cap(Some("not-a-number")),
            EnvCharCapState::Invalid("not-a-number".to_string())
        );
    }

    #[test]
    fn referee_eval_settings_not_empty_clamped_and_fail_closed_on_parse_error() {
        let off = LocalSettingsFile {
            referee_eval: Some(RefereeEvalMode::Off),
            ..LocalSettingsFile::default()
        };
        assert!(!off.is_empty());

        let rounds = LocalSettingsFile {
            referee_eval_max_rounds: Some(99),
            ..LocalSettingsFile::default()
        };
        assert!(!rounds.is_empty());
        let eff = resolve_effective_settings(
            &ProjectConfig::default(),
            &LocalSettingsFile::default(),
            &rounds,
        );
        assert_eq!(eff.referee_eval, RefereeEvalMode::Auto);
        assert_eq!(eff.referee_eval_max_rounds, MAX_REFEREE_EVAL_ROUNDS);

        let dir = tempfile::tempdir().unwrap();
        let bad_toml = dir.path().join("local.toml");
        fs::write(&bad_toml, "referee_eval = [broken\n").unwrap();
        let loaded = load_local_settings_file(&bad_toml);
        assert_eq!(loaded.referee_eval, Some(RefereeEvalMode::Off));
        assert_eq!(
            loaded.sandbox,
            Some(crate::sandbox::SandboxConfigFile::fail_closed_sentinel())
        );

        // Malformed repo local.toml must override permissive global sandbox settings fail-closed.
        let permissive_global = LocalSettingsFile {
            sandbox: Some(crate::sandbox::SandboxConfigFile {
                backend: Some(crate::sandbox::SandboxBackendChoice::Off),
                extra_rw_paths: Some(vec!["/tmp/data".into()]),
                ..Default::default()
            }),
            ..Default::default()
        };
        let eff_fail =
            resolve_effective_settings(&ProjectConfig::default(), &permissive_global, &loaded);
        assert_eq!(
            eff_fail.sandbox.backend,
            crate::sandbox::SandboxBackendChoice::Auto
        );
        assert_eq!(
            eff_fail.sandbox.on_unavailable,
            crate::sandbox::SandboxUnavailablePolicy::FailClosed
        );
        assert!(eff_fail.sandbox.extra_ro_paths.is_empty());
        assert!(eff_fail.sandbox.extra_rw_paths.is_empty());

        // Empty [sandbox] table is normalized away and not serialized.
        let empty_sb = LocalSettingsFile {
            sandbox: Some(crate::sandbox::SandboxConfigFile::default()),
            ..Default::default()
        };
        assert!(empty_sb.is_empty());
    }

    #[test]
    fn driver_billing_settings_precedence_and_fail_closed() {
        let proj = ProjectConfig::default();
        let eff_def = resolve_effective_settings(
            &proj,
            &LocalSettingsFile::default(),
            &LocalSettingsFile::default(),
        );
        assert_eq!(eff_def.driver_billing, DriverBillingMode::QuotaOnly);
        assert!(!eff_def.effective_allow_api_billing(false));
        assert!(eff_def.effective_allow_api_billing(true));

        let global_allow = LocalSettingsFile {
            driver_billing: Some(DriverBillingMode::AllowApiKey),
            ..Default::default()
        };
        assert!(!global_allow.is_empty());
        let eff_global =
            resolve_effective_settings(&proj, &global_allow, &LocalSettingsFile::default());
        assert_eq!(eff_global.driver_billing, DriverBillingMode::AllowApiKey);
        assert!(eff_global.effective_allow_api_billing(false));

        let repo_quota = LocalSettingsFile {
            driver_billing: Some(DriverBillingMode::QuotaOnly),
            ..Default::default()
        };
        let eff_repo = resolve_effective_settings(&proj, &global_allow, &repo_quota);
        assert_eq!(eff_repo.driver_billing, DriverBillingMode::QuotaOnly);
        assert!(!eff_repo.effective_allow_api_billing(false));

        let dir = tempfile::tempdir().unwrap();
        let bad_toml = dir.path().join("local.toml");
        fs::write(&bad_toml, "driver_billing = [broken\n").unwrap();
        let loaded = load_local_settings_file(&bad_toml);
        assert_eq!(loaded.driver_billing, Some(DriverBillingMode::QuotaOnly));
        let eff_fail = resolve_effective_settings(&proj, &global_allow, &loaded);
        assert_eq!(eff_fail.driver_billing, DriverBillingMode::QuotaOnly);

        assert!(parse_allow_api_billing_env(Some("1")));
        assert!(parse_allow_api_billing_env(Some(" TRUE ")));
        assert!(parse_allow_api_billing_env(Some("yes")));
        assert!(!parse_allow_api_billing_env(Some("0")));
        assert!(!parse_allow_api_billing_env(None));
    }
}
