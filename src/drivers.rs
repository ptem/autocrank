use crate::library::parse_source_ref;
use crate::merkle::evaluate_thread;
use crate::model::*;
use crate::workspace::{Workspace, safe_join};
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use tokio::io::AsyncWriteExt;
use tokio::process::Command;

/// Strictly ToS-compliant driver definitions (official CLIs, official APIs, or local OpenAI-compat servers).
/// Never scrapes or wraps consumer web sessions.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum DriverConfig {
    /// Official vendor CLI (e.g. `claude -p`, `codex exec`, `gemini`, `agy`).
    Cli {
        cmd: Vec<String>,
        #[serde(default = "default_true")]
        stdin_prompt: bool,
    },
    /// OpenAI-compatible HTTP endpoint (`/v1/chat/completions`).
    /// Covers OpenAI API, Gemini OpenAI-compat API, OpenRouter, and local models (Ollama, llama-server, vLLM).
    #[serde(rename = "openai_compat", alias = "open_ai_compat")]
    OpenAiCompat {
        base_url: String,
        model: String,
        /// Env var holding API key. Omit for local models like Ollama/llama.cpp.
        #[serde(default)]
        api_key_env: Option<String>,
        #[serde(default)]
        max_tokens: Option<u32>,
    },
    /// Official Anthropic Messages API (`/v1/messages`).
    Anthropic {
        model: String,
        #[serde(default = "default_anthropic_env")]
        api_key_env: String,
        #[serde(default = "default_anthropic_tokens")]
        max_tokens: u32,
    },
}

fn default_true() -> bool {
    true
}
fn default_anthropic_env() -> String {
    "ANTHROPIC_API_KEY".into()
}
fn default_anthropic_tokens() -> u32 {
    4096
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DriversFile {
    #[serde(default)]
    pub drivers: BTreeMap<String, DriverConfig>,
}

impl Default for DriversFile {
    fn default() -> Self {
        let mut drivers = BTreeMap::new();
        drivers.insert(
            "claude-code".into(),
            DriverConfig::Cli {
                cmd: vec!["claude".into(), "-p".into()],
                stdin_prompt: true,
            },
        );
        drivers.insert(
            "codex-cli".into(),
            DriverConfig::Cli {
                cmd: vec!["codex".into(), "exec".into(), "-".into()],
                stdin_prompt: true,
            },
        );
        drivers.insert(
            "gemini-cli".into(),
            DriverConfig::Cli {
                cmd: vec!["gemini".into()],
                stdin_prompt: true,
            },
        );
        drivers.insert(
            "openai-api".into(),
            DriverConfig::OpenAiCompat {
                base_url: "https://api.openai.com/v1".into(),
                model: "gpt-4.1".into(),
                api_key_env: Some("OPENAI_API_KEY".into()),
                max_tokens: Some(4096),
            },
        );
        drivers.insert(
            "gemini-api".into(),
            DriverConfig::OpenAiCompat {
                base_url: "https://generativelanguage.googleapis.com/v1beta/openai".into(),
                model: "gemini-2.5-pro".into(),
                api_key_env: Some("GEMINI_API_KEY".into()),
                max_tokens: Some(4096),
            },
        );
        drivers.insert(
            "anthropic-api".into(),
            DriverConfig::Anthropic {
                model: "claude-sonnet-4-20250514".into(),
                api_key_env: "ANTHROPIC_API_KEY".into(),
                max_tokens: 4096,
            },
        );
        drivers.insert(
            "ollama-local".into(),
            DriverConfig::OpenAiCompat {
                base_url: "http://127.0.0.1:11434/v1".into(),
                model: "qwen2.5:32b".into(),
                api_key_env: None,
                max_tokens: Some(4096),
            },
        );
        Self { drivers }
    }
}

pub fn user_drivers_path() -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .map(|d| d.join("autocrank").join("drivers.toml"))
}

pub fn load_drivers(ws_root: &Path) -> Result<DriversFile> {
    let mut cfg = DriversFile::default();
    if let Some(p) = user_drivers_path() {
        if p.is_file() {
            let user_cfg: DriversFile = toml::from_str(&fs::read_to_string(&p)?)
                .with_context(|| format!("parse {}", p.display()))?;
            cfg.drivers.extend(user_cfg.drivers);
        }
    }
    let local = ws_root.join("drivers.toml");
    if local.is_file() {
        let local_cfg: DriversFile = toml::from_str(&fs::read_to_string(&local)?)
            .with_context(|| format!("parse {}", local.display()))?;
        cfg.drivers.extend(local_cfg.drivers);
    }
    Ok(cfg)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromptRole {
    Scout,
    Falsify,
    Develop,
    Referee,
}

impl PromptRole {
    pub fn from_str(s: &str) -> Result<Self> {
        match s.to_ascii_lowercase().as_str() {
            "scout" => Ok(Self::Scout),
            "falsify" => Ok(Self::Falsify),
            "develop" => Ok(Self::Develop),
            "referee" => Ok(Self::Referee),
            _ => bail!("unknown role `{s}` (expected scout | falsify | develop | referee)"),
        }
    }
}

/// Compose a self-contained prompt packet for either HITL copy-paste or automated driver runs.
pub fn compose_prompt(
    ws: &Workspace,
    thread_slug: &str,
    claim_id: Option<&str>,
    role: PromptRole,
) -> Result<String> {
    let thread = ws
        .threads
        .get(thread_slug)
        .ok_or_else(|| anyhow!("unknown thread `{thread_slug}`"))?;
    let eval = evaluate_thread(thread, &ws.library);

    let mut out = String::new();
    out.push_str(&format!(
        "# autocrank task: {:?} on thread `{}`\n\n",
        role, thread.slug
    ));
    out.push_str(&format!("**Thread question:** {}\n", thread.config.question));
    out.push_str(&format!("**Verification mode:** {}\n\n", thread.config.mode));

    if !thread.conventions.symbols.is_empty() {
        out.push_str("## Thread conventions (do not deviate silently)\n");
        for (k, cv) in &thread.conventions.symbols {
            out.push_str(&format!("- `{k}` ({}): {}\n", cv.symbol, cv.definition));
        }
        out.push('\n');
    }

    if let Some(cid) = claim_id {
        let claim = thread
            .claims
            .get(cid)
            .ok_or_else(|| anyhow!("unknown claim `{thread_slug}/{cid}`"))?;
        let st = &eval.states[cid];
        out.push_str(&format!(
            "## Target claim: `{}/{}` (Merkle hash `{}` | current derived state: {})\n\n",
            thread.slug, cid, st.short_hash, st.label
        ));
        if !st.taints.is_empty() {
            out.push_str(&format!("**Active taints:** {}\n\n", st.taints.join("; ")));
        }
        out.push_str("```markdown\n");
        out.push_str(claim.raw_text.trim());
        out.push_str("\n```\n\n");

        if let Some(ref pf) = claim.frontmatter.proof_file {
            if let Ok(p) = safe_join(&thread.dir, pf) {
                if let Ok(tex) = fs::read_to_string(&p) {
                    out.push_str(&format!("### External proof file (`{pf}`)\n```latex\n{}\n```\n\n", tex.trim()));
                }
            }
        }

        if !claim.frontmatter.deps.is_empty() {
            out.push_str("### Upstream dependencies\n");
            for dep in &claim.frontmatter.deps {
                if let Some(dc) = thread.claims.get(dep) {
                    let dst = &eval.states[dep];
                    out.push_str(&format!(
                        "- `{dep}` [{} | hash `{}`]: {}\n",
                        dst.label, dst.short_hash, dc.statement_section
                    ));
                }
            }
            out.push('\n');
        }

        if !claim.frontmatter.sources.is_empty() {
            out.push_str("### Cited sources & verified excerpts\n");
            for raw_ref in &claim.frontmatter.sources {
                let (sid, ex_opt) = parse_source_ref(raw_ref);
                if let Some(s) = thread.sources.sources.get(sid) {
                    out.push_str(&format!(
                        "- `{raw_ref}` [{}]: {} ({})\n",
                        s.provenance.label(),
                        s.citation,
                        s.ref_note
                    ));
                } else if let Some(ls) = ws.library.index.sources.get(sid) {
                    out.push_str(&format!(
                        "- `{raw_ref}` [{}]: {} ({})\n",
                        ls.provenance.label(),
                        ls.citation,
                        ls.ref_note
                    ));
                }
                if let Some(ex_slug) = ex_opt {
                    if let Some(ex) = ws.library.excerpts.get(sid).and_then(|m| m.get(ex_slug)) {
                        out.push_str(&format!(
                            "  > Excerpt `{sid}#{ex_slug}` ({}, status={}):\n  > {}\n",
                            ex.frontmatter.title,
                            ex.frontmatter.status.label(),
                            ex.body.trim().replace('\n', "\n  > ")
                        ));
                    }
                }
            }
            out.push('\n');
        }

        if let Some(ev) = thread.evidence.get(cid) {
            if !ev.checks.is_empty() {
                out.push_str("### Bound check receipts\n");
                for (kid, rec) in &ev.checks {
                    let fresh = if rec.claim_hash == st.merkle_hash {
                        "current"
                    } else {
                        "STALE"
                    };
                    out.push_str(&format!(
                        "- `{kid}` ({}, {}): passed={} (exit {})\n",
                        rec.kind.label(),
                        fresh,
                        rec.passed,
                        rec.exit_code
                    ));
                    if let Some(ref sig) = rec.lean_signature {
                        out.push_str(&format!("  Lean signature: `{sig}`\n"));
                    }
                    if let Some(ref ax) = rec.lean_axioms {
                        out.push_str(&format!("  Lean axioms: {:?}\n", ax));
                    }
                }
                out.push('\n');
            }
        }
    }

    match role {
        PromptRole::Scout => {
            out.push_str(
                "## Instructions (Scout)\n\
                 Map 3-5 distinct candidate approaches to the thread question (<=150 words each): \
                 core idea, key dependencies (mark recalled citations `[UNVERIFIED]`), and cheapest falsification test. \
                 Do not write proofs yet.\n",
            );
        }
        PromptRole::Falsify => {
            out.push_str(
                "## Instructions (Falsification First)\n\
                 Your ONLY goal is to BREAK the target claim on small, boundary, or degenerate cases.\n\
                 Write a runnable falsification script under `checks/` (and register it with `kind = \"falsification\"` in frontmatter).\n\
                 Do not touch `.evidence/`. Exit non-zero if a counterexample is found.\n",
            );
        }
        PromptRole::Develop => {
            out.push_str(
                "## Instructions (Develop)\n\
                 Develop the proof of ONLY this claim (or its `proof_file` / Lean target if formal/hybrid).\n\
                 - Never edit `.evidence/` (state is derived by autocrank).\n\
                 - Keep working remarks in `## Notes`; put rigorous mathematics in `## Statement` and `## Proof`.\n\
                 - Register every load-bearing external paper in `sources.toml` with honest provenance.\n",
            );
        }
        PromptRole::Referee => {
            out.push_str(
                "## Instructions (Adversarial Referee)\n\
                 Your job is to FIND ERRORS, not to agree.\n\
                 Check: (1) every unjustified step, (2) every cited source and its hypotheses/provenance, \
                 (3) sign/normalization consistency with thread conventions, (4) whether bound checks actually test the main claim \
                 (and if Lean is present, whether the printed Lean type matches the mathematical statement without vacuous hypotheses).\n\n\
                 End your response with this exact fenced verdict block so autocrank can record it:\n\
                 ```autocrank-verdict\n\
                 VERDICT: PASS | GAP | FAIL\n\
                 SUMMARY: <concise technical findings>\n\
                 ```\n",
            );
        }
    }

    Ok(out)
}

/// Invoke a configured driver (official CLI, OpenAI-compat HTTP, or Anthropic Messages API).
pub async fn invoke_driver(
    driver: &DriverConfig,
    prompt: &str,
    cwd: &Path,
) -> Result<String> {
    match driver {
        DriverConfig::Cli { cmd, stdin_prompt } => {
            let (bin, args) = cmd
                .split_first()
                .ok_or_else(|| anyhow!("driver CLI command is empty"))?;
            let mut command = Command::new(bin);
            command.args(args).current_dir(cwd);
            if *stdin_prompt {
                command
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped());
                let mut child = command
                    .spawn()
                    .with_context(|| format!("failed to spawn CLI driver `{bin}`"))?;
                if let Some(mut stdin) = child.stdin.take() {
                    stdin.write_all(prompt.as_bytes()).await?;
                }
                let output = child.wait_with_output().await?;
                if !output.status.success() {
                    bail!(
                        "CLI driver `{bin}` exited {:?}:\n{}",
                        output.status.code(),
                        String::from_utf8_lossy(&output.stderr)
                    );
                }
                Ok(String::from_utf8_lossy(&output.stdout).to_string())
            } else {
                command.arg(prompt);
                let output = command
                    .output()
                    .await
                    .with_context(|| format!("failed to run CLI driver `{bin}`"))?;
                if !output.status.success() {
                    bail!(
                        "CLI driver `{bin}` exited {:?}:\n{}",
                        output.status.code(),
                        String::from_utf8_lossy(&output.stderr)
                    );
                }
                Ok(String::from_utf8_lossy(&output.stdout).to_string())
            }
        }
        DriverConfig::OpenAiCompat {
            base_url,
            model,
            api_key_env,
            max_tokens,
        } => {
            let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));
            let client = reqwest::Client::new();
            let mut req = client.post(&url);
            if let Some(env_name) = api_key_env {
                let key = std::env::var(env_name).with_context(|| {
                    format!("environment variable `{env_name}` not set for OpenAI-compat driver")
                })?;
                req = req.bearer_auth(key);
            }
            let mut body = serde_json::json!({
                "model": model,
                "messages": [
                    { "role": "user", "content": prompt }
                ]
            });
            if let Some(mt) = max_tokens {
                body["max_tokens"] = serde_json::json!(mt);
            }
            let resp = req
                .json(&body)
                .send()
                .await
                .with_context(|| format!("HTTP request to {url} failed"))?;
            let status = resp.status();
            let text = resp.text().await?;
            if !status.is_success() {
                bail!("HTTP {status} from {url}: {text}");
            }
            let v: serde_json::Value = serde_json::from_str(&text)?;
            v["choices"][0]["message"]["content"]
                .as_str()
                .map(|s| s.to_string())
                .ok_or_else(|| anyhow!("unexpected OpenAI-compat response shape: {text}"))
        }
        DriverConfig::Anthropic {
            model,
            api_key_env,
            max_tokens,
        } => {
            let key = std::env::var(api_key_env).with_context(|| {
                format!("environment variable `{api_key_env}` not set for Anthropic driver")
            })?;
            let client = reqwest::Client::new();
            let body = serde_json::json!({
                "model": model,
                "max_tokens": max_tokens,
                "messages": [
                    { "role": "user", "content": prompt }
                ]
            });
            let resp = client
                .post("https://api.anthropic.com/v1/messages")
                .header("x-api-key", key)
                .header("anthropic-version", "2023-06-01")
                .json(&body)
                .send()
                .await
                .context("HTTP request to Anthropic API failed")?;
            let status = resp.status();
            let text = resp.text().await?;
            if !status.is_success() {
                bail!("HTTP {status} from Anthropic API: {text}");
            }
            let v: serde_json::Value = serde_json::from_str(&text)?;
            let parts: Vec<&str> = v["content"]
                .as_array()
                .map(|arr| {
                    arr.iter()
                        .filter_map(|item| item["text"].as_str())
                        .collect()
                })
                .unwrap_or_default();
            if parts.is_empty() {
                bail!("unexpected Anthropic response shape: {text}");
            }
            Ok(parts.join("\n"))
        }
    }
}

/// Parse a fenced `autocrank-verdict` block (or plain `VERDICT: PASS|GAP|FAIL` line) from LLM/HITL output.
pub fn parse_referee_output(text: &str) -> Result<(RefereeVerdict, String)> {
    let block = if let Some(start) = text.find("```autocrank-verdict") {
        let after = &text[start + "```autocrank-verdict".len()..];
        if let Some(end) = after.find("```") {
            after[..end].trim()
        } else {
            after.trim()
        }
    } else {
        text
    };

    let mut verdict = None;
    let mut summary_lines = Vec::new();
    let mut in_summary = false;

    for line in block.lines() {
        let trimmed = line.trim();
        let upper = trimmed.to_ascii_uppercase();
        if upper.starts_with("VERDICT:") {
            let rest = &trimmed["VERDICT:".len()..];
            let token = rest
                .trim()
                .split_whitespace()
                .next()
                .unwrap_or("")
                .trim_matches(|c: char| matches!(c, '*' | '`' | '_' | '[' | ']' | ':' | '.' | ','));
            verdict = match token.to_ascii_uppercase().as_str() {
                "PASS" => Some(RefereeVerdict::Pass),
                "GAP" => Some(RefereeVerdict::Gap),
                "FAIL" => Some(RefereeVerdict::Fail),
                _ => None,
            };
            in_summary = false;
        } else if upper.starts_with("SUMMARY:") {
            let rest = &trimmed["SUMMARY:".len()..];
            in_summary = true;
            if !rest.trim().is_empty() {
                summary_lines.push(rest.trim().to_string());
            }
        } else if in_summary {
            summary_lines.push(line.to_string());
        }
    }

    let verdict = verdict.ok_or_else(|| {
        anyhow!("could not parse `VERDICT: PASS | GAP | FAIL` from referee output")
    })?;
    let notes = if summary_lines.is_empty() {
        text.trim().to_string()
    } else {
        summary_lines.join("\n").trim().to_string()
    };
    Ok((verdict, notes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fenced_referee_verdict() {
        let raw = "Detailed analysis...\n```autocrank-verdict\nVERDICT: GAP\nSUMMARY: Missing continuity step at q=1.\nCheck Lemma 11.10.\n```\n";
        let (v, notes) = parse_referee_output(raw).unwrap();
        assert_eq!(v, RefereeVerdict::Gap);
        assert!(notes.contains("Missing continuity step"));
        assert!(notes.contains("Lemma 11.10"));

        // Case-insensitive & markdown-bold verdict parsing
        let formatted = "Verdict: **PASS**\nSummary: Clean proof.";
        let (v2, n2) = parse_referee_output(formatted).unwrap();
        assert_eq!(v2, RefereeVerdict::Pass);
        assert_eq!(n2, "Clean proof.");
    }

    #[test]
    fn parses_openai_compat_and_legacy_alias() {
        let toml_new = "[drivers.local]\nkind = \"openai_compat\"\nbase_url = \"http://127.0.0.1:11434/v1\"\nmodel = \"qwen2.5:32b\"\n";
        let df: DriversFile = toml::from_str(toml_new).unwrap();
        assert!(matches!(df.drivers["local"], DriverConfig::OpenAiCompat { .. }));

        let toml_old = "[drivers.local]\nkind = \"open_ai_compat\"\nbase_url = \"http://127.0.0.1:11434/v1\"\nmodel = \"qwen2.5:32b\"\n";
        let df2: DriversFile = toml::from_str(toml_old).unwrap();
        assert!(matches!(df2.drivers["local"], DriverConfig::OpenAiCompat { .. }));
    }
}
