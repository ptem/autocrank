use crate::workspace::find_executable;
use anyhow::{Result, bail};
use std::fs;
use std::path::Path;

#[derive(Debug, Clone)]
pub struct ToolProbe {
    pub name: &'static str,
    pub installed: bool,
    pub detail: String,
}

pub const ENV_TOOL_SPECS: &[(&str, &str)] = &[
    ("python3", "add \"python\" to flake.nix"),
    ("lean", "add \"lean4\" to flake.nix"),
    ("lake", "included with lean4"),
    ("leanchecker", "included with lean4"),
    ("sage", "add \"sage\" to flake.nix"),
    ("gp", "add \"pari\" to flake.nix"),
    ("pdftotext", "bundled by mkResearchShell (poppler)"),
    ("pdftoppm", "bundled by mkResearchShell (poppler)"),
    ("pdflatex", "add \"tex\" to flake.nix"),
    ("typst", "add \"typst\" to flake.nix"),
    ("git", "required for Sync & Cook"),
    ("nix", "optional reproducible research shell"),
    ("direnv", "optional auto-activating dev shell"),
];

pub fn inspect_env_tools() -> Vec<ToolProbe> {
    let mut out: Vec<ToolProbe> = ENV_TOOL_SPECS
        .iter()
        .map(|(bin, hint)| match find_executable(bin) {
            Some(p) => ToolProbe {
                name: bin,
                installed: true,
                detail: p.display().to_string(),
            },
            None => ToolProbe {
                name: bin,
                installed: false,
                detail: (*hint).to_string(),
            },
        })
        .collect();
    let backend = crate::sandbox::detect_backend();
    out.push(ToolProbe {
        name: "sandbox",
        installed: backend != crate::sandbox::SandboxBackend::None,
        detail: backend.display_name().to_string(),
    });
    out
}

#[derive(Debug, Clone, Default)]
pub struct FlakeInfo {
    pub present: bool,
    pub tools: Vec<String>,
    pub raw_preview: String,
}

fn is_nix_ident_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'\'')
}

fn skip_nix_ws_and_comments(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() {
        if bytes[i].is_ascii_whitespace() {
            i += 1;
        } else if bytes[i] == b'#' {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
        } else if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            i += 2;
            while i + 1 < bytes.len() && !(bytes[i] == b'*' && bytes[i + 1] == b'/') {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
        } else {
            break;
        }
    }
    i
}

fn parse_nix_quoted_string(raw: &str, start_quote: usize) -> (String, usize) {
    let bytes = raw.as_bytes();
    let mut i = start_quote + 1;
    let mut out = String::new();
    while i < bytes.len() {
        let ch = raw[i..].chars().next().unwrap_or('\0');
        let len = ch.len_utf8();
        if ch == '\\' && i + len < bytes.len() {
            i += len;
            let esc = raw[i..].chars().next().unwrap_or('\0');
            out.push(esc);
            i += esc.len_utf8();
            continue;
        }
        if ch == '"' {
            return (out, i + len);
        }
        out.push(ch);
        i += len;
    }
    (out, bytes.len())
}

fn extract_flake_tools(raw: &str) -> Vec<String> {
    let bytes = raw.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        i = skip_nix_ws_and_comments(bytes, i);
        if i >= bytes.len() {
            break;
        }
        if bytes[i] == b'"' {
            let (_, next) = parse_nix_quoted_string(raw, i);
            i = next;
            continue;
        }
        if i + 1 < bytes.len() && bytes[i] == b'\'' && bytes[i + 1] == b'\'' {
            i += 2;
            while i + 1 < bytes.len() {
                if bytes[i] == b'\'' && bytes[i + 1] == b'\'' {
                    // `'''` escapes a literal `''` inside Nix indented strings.
                    if i + 2 < bytes.len() && bytes[i + 2] == b'\'' {
                        i += 3;
                        continue;
                    }
                    i += 2;
                    break;
                }
                i += 1;
            }
            continue;
        }
        let prev_ok = i == 0 || !is_nix_ident_byte(bytes[i - 1]);
        if prev_ok
            && bytes[i..].starts_with(b"tools")
            && bytes.get(i + 5).is_none_or(|b| !is_nix_ident_byte(*b))
        {
            let after_ident = skip_nix_ws_and_comments(bytes, i + 5);
            if bytes.get(after_ident) == Some(&b'=') {
                let after_eq = skip_nix_ws_and_comments(bytes, after_ident + 1);
                if bytes.get(after_eq) == Some(&b'[') {
                    let mut tools = Vec::new();
                    let mut j = after_eq + 1;
                    while j < bytes.len() {
                        j = skip_nix_ws_and_comments(bytes, j);
                        if j >= bytes.len() || bytes[j] == b']' {
                            break;
                        }
                        if bytes[j] == b'"' {
                            let (tok, next) = parse_nix_quoted_string(raw, j);
                            if !tok.trim().is_empty() {
                                tools.push(tok);
                            }
                            j = next;
                        } else {
                            j += 1;
                        }
                    }
                    return tools;
                }
            }
        }
        i += 1;
    }
    Vec::new()
}

/// Read-only inspection of `flake.nix` (extracts `tools = [ ... ];` when present).
pub fn inspect_flake_nix(ws_root: &Path) -> FlakeInfo {
    let path = ws_root.join("flake.nix");
    let Ok(raw) = fs::read_to_string(&path) else {
        return FlakeInfo::default();
    };
    let tools = extract_flake_tools(&raw);
    FlakeInfo {
        present: true,
        tools,
        raw_preview: raw,
    }
}

/// Parse a simple whitespace-separated command line with optional single/double quotes.
pub fn parse_command_vec(raw: &str) -> Result<Vec<String>> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut has_token = false;
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' if !in_double => {
                in_single = !in_single;
                has_token = true;
            }
            '"' if !in_single => {
                in_double = !in_double;
                has_token = true;
            }
            '\\' if in_double => {
                if let Some(next) = chars.next() {
                    cur.push(next);
                    has_token = true;
                }
            }
            ch if ch.is_whitespace() && !in_single && !in_double => {
                if has_token {
                    out.push(std::mem::take(&mut cur));
                    has_token = false;
                }
            }
            ch => {
                cur.push(ch);
                has_token = true;
            }
        }
    }
    if in_single || in_double {
        bail!("unclosed quote in command `{raw}`");
    }
    if has_token {
        out.push(cur);
    }
    if out.is_empty() {
        bail!("command cannot be empty");
    }
    Ok(out)
}

pub fn format_command_vec(cmd: &[String]) -> String {
    cmd.iter()
        .map(|arg| {
            if arg.is_empty()
                || arg
                    .chars()
                    .any(|c| c.is_whitespace() || matches!(c, '"' | '\'' | '\\'))
            {
                format!("\"{}\"", arg.replace('\\', "\\\\").replace('"', "\\\""))
            } else {
                arg.clone()
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EnvCharCapState {
    Unset,
    Active(Option<usize>),
    Invalid(String),
}

pub fn parse_env_manuscript_char_cap(raw: Option<&str>) -> EnvCharCapState {
    let Some(s) = raw else {
        return EnvCharCapState::Unset;
    };
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return EnvCharCapState::Unset;
    }
    match crate::settings::parse_manuscript_char_cap_input(trimmed) {
        Ok(Some(0)) => EnvCharCapState::Active(None),
        Ok(Some(n)) => EnvCharCapState::Active(Some(n)),
        Ok(None) => EnvCharCapState::Unset,
        Err(_) => EnvCharCapState::Invalid(trimmed.to_string()),
    }
}

pub fn inspect_env_manuscript_char_cap() -> EnvCharCapState {
    let val = std::env::var("AUTOCRANK_MANUSCRIPT_CHAR_CAP").ok();
    parse_env_manuscript_char_cap(val.as_deref())
}
