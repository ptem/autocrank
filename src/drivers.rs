use crate::library::parse_source_ref;
use crate::merkle::evaluate_thread;
use crate::model::*;
use crate::prechecks::run_referee_prechecks;
use crate::workspace::{Workspace, find_executable, safe_join};
use anyhow::{Context, Result, anyhow, bail};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::net::{TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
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
            "agy-cli".into(),
            DriverConfig::Cli {
                cmd: vec!["agy".into(), "-p".into()],
                stdin_prompt: true,
            },
        );
        drivers.insert(
            "gemini-cli".into(),
            DriverConfig::Cli {
                cmd: vec!["gemini".into(), "-p".into(), String::new()],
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
    if let Some(p) = user_drivers_path()
        && p.is_file()
    {
        let user_cfg: DriversFile = toml::from_str(&fs::read_to_string(&p)?)
            .with_context(|| format!("parse {}", p.display()))?;
        cfg.drivers.extend(user_cfg.drivers);
    }
    let local = ws_root.join("drivers.toml");
    if local.is_file() {
        let local_cfg: DriversFile = toml::from_str(&fs::read_to_string(&local)?)
            .with_context(|| format!("parse {}", local.display()))?;
        cfg.drivers.extend(local_cfg.drivers);
    }
    Ok(cfg)
}

/// Returns `true` when the configured driver can actually be invoked from this environment
/// (installed CLI binary, non-empty API key env var, or reachable local keyless server).
pub fn is_driver_runnable(cfg: &DriverConfig) -> bool {
    match cfg {
        DriverConfig::Cli { cmd, .. } => {
            let Some(bin) = cmd.first().map(|s| s.trim()).filter(|s| !s.is_empty()) else {
                return false;
            };
            Path::new(bin).is_file() || find_executable(bin).is_some()
        }
        DriverConfig::Anthropic { api_key_env, .. } => std::env::var(api_key_env)
            .map(|v| !v.trim().is_empty())
            .unwrap_or(false),
        DriverConfig::OpenAiCompat {
            base_url,
            api_key_env,
            ..
        } => {
            if let Some(env_name) = api_key_env.as_deref().filter(|s| !s.trim().is_empty()) {
                return std::env::var(env_name)
                    .map(|v| !v.trim().is_empty())
                    .unwrap_or(false);
            }
            let Ok(parsed) = url::Url::parse(base_url) else {
                return false;
            };
            let host = parsed.host_str().unwrap_or("");
            if matches!(host, "127.0.0.1" | "localhost" | "::1") {
                let port = parsed.port_or_known_default().unwrap_or(80);
                let Ok(addrs) = (host, port).to_socket_addrs() else {
                    return false;
                };
                for addr in addrs {
                    if TcpStream::connect_timeout(&addr, Duration::from_millis(25)).is_ok() {
                        return true;
                    }
                }
                false
            } else {
                !host.is_empty()
            }
        }
    }
}

pub fn runnable_drivers(drivers: &DriversFile) -> Vec<(&str, &DriverConfig)> {
    drivers
        .drivers
        .iter()
        .filter(|(_, cfg)| is_driver_runnable(cfg))
        .map(|(k, v)| (k.as_str(), v))
        .collect()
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
    out.push_str(&format!(
        "**Thread question:** {}\n",
        thread.config.question
    ));
    out.push_str(&format!(
        "**Verification mode:** {}\n\n",
        thread.config.mode
    ));

    if !thread.conventions.symbols.is_empty() {
        out.push_str("## Thread conventions (do not deviate silently)\n");
        for (k, cv) in &thread.conventions.symbols {
            let src = cv
                .source_notation
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .map(|s| format!(" [source notation: {}]", s.trim()))
                .unwrap_or_default();
            out.push_str(&format!(
                "- `{k}` ({}): {}{src}\n",
                cv.symbol, cv.definition
            ));
        }
        out.push('\n');
    }

    // Inject route board & dead ends for exploratory/proving roles, never for Referee
    // (keep the referee blind to search-history bias).
    if role != PromptRole::Referee && !thread.routes.routes.is_empty() {
        out.push_str("## Thread routes & dead ends (do not repeat refuted paths)\n");
        for (rid, r) in &thread.routes.routes {
            out.push_str(&format!("- `{rid}` [{}] **{}**", r.status.label(), r.title));
            if !r.summary.trim().is_empty() {
                out.push_str(&format!(" — {}", r.summary.trim()));
            }
            if !r.obstacle.trim().is_empty() {
                out.push_str(&format!(
                    "\n  Obstacle/counterexample: {}",
                    r.obstacle.trim()
                ));
            }
            if !r.revisit_when.trim().is_empty() {
                out.push_str(&format!("\n  Revisit when: {}", r.revisit_when.trim()));
            }
            if !r.claims.is_empty() {
                out.push_str(&format!("\n  Claims: {}", r.claims.join(", ")));
            }
            out.push('\n');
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
        if role == PromptRole::Referee {
            // Keep the referee strictly blind to unhashed `## Notes` so verdicts
            // grade only the Merkle-hashed mathematical statement and proof.
            out.push_str("```markdown\n");
            out.push_str(&format!(
                "# {}\n\n## Statement\n\n{}\n\n## Proof\n\n{}\n",
                claim.frontmatter.title,
                claim.statement_section.trim(),
                claim.proof_section.trim()
            ));
            out.push_str("```\n\n");
        } else {
            out.push_str("```markdown\n");
            out.push_str(claim.raw_text.trim());
            out.push_str("\n```\n\n");
        }

        if let Some(ref pf) = claim.frontmatter.proof_file
            && let Ok(p) = safe_join(&thread.dir, pf)
            && let Ok(tex) = fs::read_to_string(&p)
        {
            out.push_str(&format!(
                "### External proof file (`{pf}`)\n```latex\n{}\n```\n\n",
                tex.trim()
            ));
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
                if let Some(ex_slug) = ex_opt
                    && let Some(ex) = ws.library.excerpts.get(sid).and_then(|m| m.get(ex_slug))
                {
                    out.push_str(&format!(
                        "  > Excerpt `{sid}#{ex_slug}` ({}, status={}):\n  > {}\n",
                        ex.frontmatter.title,
                        ex.frontmatter.status.label(),
                        ex.body.trim().replace('\n', "\n  > ")
                    ));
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

            // Inject prior referee bug report into Develop/Falsify prompts so revisions address it.
            if matches!(role, PromptRole::Develop | PromptRole::Falsify)
                && let Some(ref r) = ev.referee
                && r.verdict != RefereeVerdict::Pass
            {
                let fresh = if r.claim_hash == st.merkle_hash {
                    "current hash"
                } else {
                    "prior hash"
                };
                out.push_str(&format!(
                    "### Prior referee bug report ({} by {}, {})\n{}\n\n",
                    r.verdict,
                    r.reviewer,
                    fresh,
                    r.notes.trim()
                ));
            }
        }

        if role == PromptRole::Referee {
            let pre = run_referee_prechecks(thread, &eval, cid);
            if !pre.blockers.is_empty() || !pre.warnings.is_empty() {
                out.push_str("### Deterministic pre-check notes\n");
                for b in &pre.blockers {
                    out.push_str(&format!("- [BLOCKER:{}] {}\n", b.code, b.message));
                }
                for w in &pre.warnings {
                    out.push_str(&format!("- [WARN:{}] {}\n", w.code, w.message));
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
                 Check `Thread routes & dead ends` above and skip already-refuted paths unless their revisit condition now holds. \
                 Do not write proofs yet.\n",
            );
        }
        PromptRole::Falsify => {
            out.push_str(
                "## Instructions (Falsification First)\n\
                 Your ONLY goal is to BREAK the target claim on small, boundary, or degenerate cases.\n\
                 Write a runnable falsification script under `checks/` (and register it with `kind = \"falsification\"` in frontmatter).\n\
                 If you find a counterexample, record the dead end in `threads/<thread>/routes.toml` (via `autocrank route add`).\n\
                 Do not touch `.evidence/`. Exit non-zero if a counterexample is found.\n",
            );
        }
        PromptRole::Develop => {
            out.push_str(
                "## Instructions (Develop)\n\
                 Develop the proof of ONLY this claim (or its `proof_file` / Lean target if formal/hybrid).\n\
                 - Never edit `.evidence/` (state is derived by autocrank).\n\
                 - Keep working remarks in `## Notes`; put rigorous mathematics in `## Statement` and `## Proof`.\n\
                 - Register every load-bearing external paper in `library/` (or `sources.toml`) with honest provenance and verified `#excerpt` pins.\n\
                 - If a prior referee bug report is attached above: fix every genuine error or gap rigorously. \
                 If you believe a referee item misunderstood a valid step, do NOT blindly rewrite it—add an explicit justification right where the confusion arose so a fresh referee cannot misread it.\n\
                 - If this approach hits a decisive obstruction, log it as a `dead_end` in `routes.toml` instead of papering over the gap.\n",
            );
        }
        PromptRole::Referee => {
            out.push_str(
                "## Instructions (Adversarial Referee — Bug Report Only)\n\
                 Your job is to FIND ERRORS and GAPS, NOT to agree and NOT to rewrite or fix the proof.\n\
                 Audit systematically:\n\
                 1. **Step-by-step logical validity:** flag every unjustified leap, handwave, sign/normalization slip, or circular step.\n\
                 2. **Unused-hypothesis audit:** list every assumption stated in `## Statement`. If any assumption is never used in `## Proof`, judge whether it is genuinely redundant or signals a missing argument/gap.\n\
                 3. **External citation & definition expansion:** for every cited source or `#excerpt`, check that the cited theorem's local definitions and hypotheses match this thread's `conventions.toml` and ambient objects.\n\
                 4. **Bound checks & Lean signatures:** verify whether bound checks actually test the main claim (and if Lean is present, that the printed Lean type matches the mathematical statement without vacuous hypotheses).\n\n\
                 Strict verdict rule: return `PASS` ONLY if BOTH `CRITICAL_ERRORS` and `GAPS` are `none`.\n\
                 End your response with this exact fenced verdict block so autocrank can record it:\n\
                 ```autocrank-verdict\n\
                 VERDICT: PASS | GAP | FAIL\n\
                 CRITICAL_ERRORS: none | <critical logical errors, false implications, invalid theorem uses>\n\
                 GAPS: none | <missing steps, unjustified transitions, unexplained unused hypotheses>\n\
                 UNUSED_HYPOTHESES: none | <any hypothesis in Statement not used in Proof>\n\
                 SUMMARY: <concise technical findings>\n\
                 ```\n",
            );
        }
    }

    Ok(out)
}

/// Invoke a configured driver (official CLI, OpenAI-compat HTTP, or Anthropic Messages API).
pub async fn invoke_driver(driver: &DriverConfig, prompt: &str, cwd: &Path) -> Result<String> {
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

fn is_empty_finding_field(lines: &[String]) -> bool {
    let joined = lines
        .iter()
        .map(|s| {
            s.trim()
                .trim_start_matches('-')
                .trim_start_matches('*')
                .trim()
        })
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let norm = joined
        .trim()
        .trim_matches(|c: char| matches!(c, '`' | '*' | '_' | '.' | ',' | ';'))
        .to_ascii_lowercase();
    norm.is_empty()
        || matches!(
            norm.as_str(),
            "none" | "n/a" | "na" | "nil" | "null" | "[]" | "0" | "no" | "none found"
        )
}

/// Parse a fenced `autocrank-verdict` block (or plain `VERDICT: PASS|GAP|FAIL` line) from LLM/HITL output.
/// Deterministically enforces verdict consistency: non-empty `CRITICAL_ERRORS` forces `FAIL`,
/// and non-empty `GAPS` demotes `PASS` to `GAP` so an LLM cannot sneak a `PASS` past its own findings.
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

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Field {
        None,
        CriticalErrors,
        Gaps,
        UnusedHypotheses,
        Summary,
    }

    let mut verdict = None;
    let mut critical_lines = Vec::new();
    let mut gap_lines = Vec::new();
    let mut unused_lines = Vec::new();
    let mut summary_lines = Vec::new();
    let mut active = Field::None;

    for line in block.lines() {
        let trimmed = line.trim();
        let upper = trimmed.to_ascii_uppercase();
        if upper.starts_with("VERDICT:") {
            let rest = &trimmed["VERDICT:".len()..];
            let token = rest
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
            active = Field::None;
        } else if upper.starts_with("CRITICAL_ERRORS:") || upper.starts_with("CRITICAL ERRORS:") {
            let colon = trimmed.find(':').unwrap();
            let rest = trimmed[colon + 1..].trim();
            active = Field::CriticalErrors;
            if !rest.is_empty() {
                critical_lines.push(rest.to_string());
            }
        } else if upper.starts_with("GAPS:") {
            let rest = trimmed["GAPS:".len()..].trim();
            active = Field::Gaps;
            if !rest.is_empty() {
                gap_lines.push(rest.to_string());
            }
        } else if upper.starts_with("UNUSED_HYPOTHESES:") || upper.starts_with("UNUSED HYPOTHESES:")
        {
            let colon = trimmed.find(':').unwrap();
            let rest = trimmed[colon + 1..].trim();
            active = Field::UnusedHypotheses;
            if !rest.is_empty() {
                unused_lines.push(rest.to_string());
            }
        } else if upper.starts_with("SUMMARY:") {
            let rest = trimmed["SUMMARY:".len()..].trim();
            active = Field::Summary;
            if !rest.is_empty() {
                summary_lines.push(rest.to_string());
            }
        } else {
            match active {
                Field::CriticalErrors => critical_lines.push(line.to_string()),
                Field::Gaps => gap_lines.push(line.to_string()),
                Field::UnusedHypotheses => unused_lines.push(line.to_string()),
                Field::Summary => summary_lines.push(line.to_string()),
                Field::None => {}
            }
        }
    }

    let mut verdict = verdict.ok_or_else(|| {
        anyhow!("could not parse `VERDICT: PASS | GAP | FAIL` from referee output")
    })?;

    let has_critical = !is_empty_finding_field(&critical_lines);
    let has_gaps = !is_empty_finding_field(&gap_lines);
    let has_unused = !is_empty_finding_field(&unused_lines);

    let mut guard_note: Option<String> = None;
    if has_critical && verdict != RefereeVerdict::Fail {
        guard_note = Some(format!(
            "[autocrank guard: demoted {verdict} -> FAIL because CRITICAL_ERRORS is non-empty]"
        ));
        verdict = RefereeVerdict::Fail;
    } else if has_gaps && verdict == RefereeVerdict::Pass {
        guard_note =
            Some("[autocrank guard: demoted PASS -> GAP because GAPS is non-empty]".to_string());
        verdict = RefereeVerdict::Gap;
    }

    let mut parts = Vec::new();
    if let Some(g) = guard_note {
        parts.push(g);
    }
    if !summary_lines.is_empty() {
        parts.push(summary_lines.join("\n").trim().to_string());
    }
    if has_critical {
        parts.push(format!(
            "Critical errors: {}",
            critical_lines.join("\n").trim()
        ));
    }
    if has_gaps {
        parts.push(format!("Gaps: {}", gap_lines.join("\n").trim()));
    }
    if has_unused {
        parts.push(format!(
            "Unused hypotheses: {}",
            unused_lines.join("\n").trim()
        ));
    }

    let notes = if parts.is_empty() {
        text.trim().to_string()
    } else {
        parts.join("\n")
    };
    Ok((verdict, notes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::workspace::{add_route, create_claim, init_workspace};
    use tempfile::tempdir;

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
    fn enforces_verdict_consistency_against_errors_and_gaps() {
        // PASS with critical error -> demoted to FAIL
        let bad_pass_crit = "```autocrank-verdict\nVERDICT: PASS\nCRITICAL_ERRORS: Division by zero when p = 2.\nGAPS: none\nUNUSED_HYPOTHESES: none\nSUMMARY: Looks mostly fine.\n```";
        let (v1, n1) = parse_referee_output(bad_pass_crit).unwrap();
        assert_eq!(v1, RefereeVerdict::Fail);
        assert!(n1.contains("demoted PASS -> FAIL"));
        assert!(n1.contains("Division by zero"));

        // PASS with gap -> demoted to GAP
        let bad_pass_gap = "```autocrank-verdict\nVERDICT: PASS\nCRITICAL_ERRORS: none\nGAPS: Convergence of tail not justified.\nSUMMARY: Almost complete.\n```";
        let (v2, n2) = parse_referee_output(bad_pass_gap).unwrap();
        assert_eq!(v2, RefereeVerdict::Gap);
        assert!(n2.contains("demoted PASS -> GAP"));
        assert!(n2.contains("Convergence of tail"));

        // GAP with critical error -> upgraded to FAIL
        let gap_with_crit = "```autocrank-verdict\nVERDICT: GAP\nCRITICAL_ERRORS: Counterexample at n = 3.\nGAPS: none\nSUMMARY: Broken.\n```";
        let (v3, n3) = parse_referee_output(gap_with_crit).unwrap();
        assert_eq!(v3, RefereeVerdict::Fail);
        assert!(n3.contains("demoted GAP -> FAIL"));

        // Clean PASS with explicit `none` fields stays PASS
        let clean = "```autocrank-verdict\nVERDICT: PASS\nCRITICAL_ERRORS: none\nGAPS: None.\nUNUSED_HYPOTHESES: none\nSUMMARY: All steps verified.\n```";
        let (v4, n4) = parse_referee_output(clean).unwrap();
        assert_eq!(v4, RefereeVerdict::Pass);
        assert_eq!(n4, "All steps verified.");
    }

    #[test]
    fn injects_routes_for_develop_but_hides_from_referee() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "demo", "t1", VerificationMode::Hybrid).unwrap();
        create_claim(dir.path(), "t1", "c1", "Claim 1").unwrap();
        add_route(
            dir.path(),
            "t1",
            Some("naive-sieve"),
            RouteEntry {
                title: "Naive Selberg sieve".into(),
                status: RouteStatus::DeadEnd,
                summary: "Try direct upper bound".into(),
                obstacle: "Parity barrier blocks factor of 2".into(),
                revisit_when: "If bilinear estimate improves".into(),
                claims: vec!["c1".into()],
                updated_at: None,
            },
        )
        .unwrap();

        let ws = Workspace::load(dir.path()).unwrap();
        let dev_prompt = compose_prompt(&ws, "t1", Some("c1"), PromptRole::Develop).unwrap();
        assert!(dev_prompt.contains("Naive Selberg sieve"));
        assert!(dev_prompt.contains("Parity barrier blocks factor of 2"));

        let ref_prompt = compose_prompt(&ws, "t1", Some("c1"), PromptRole::Referee).unwrap();
        assert!(!ref_prompt.contains("Naive Selberg sieve"));
        assert!(ref_prompt.contains("Unused-hypothesis audit"));
        assert!(ref_prompt.contains("CRITICAL_ERRORS:"));
    }

    #[test]
    fn hides_unhashed_notes_from_referee_prompt() {
        let dir = tempdir().unwrap();
        init_workspace(dir.path(), "demo", "t1", VerificationMode::Hybrid).unwrap();
        create_claim(dir.path(), "t1", "c1", "Claim 1").unwrap();
        let claim_path = dir.path().join("threads/t1/claims/c1.md");
        let raw = fs::read_to_string(&claim_path).unwrap();
        fs::write(
            &claim_path,
            format!("{raw}\nSECRET_UNHASHED_HINT: do not leak to referee\n"),
        )
        .unwrap();

        let ws = Workspace::load(dir.path()).unwrap();
        let dev_prompt = compose_prompt(&ws, "t1", Some("c1"), PromptRole::Develop).unwrap();
        assert!(dev_prompt.contains("SECRET_UNHASHED_HINT"));

        let ref_prompt = compose_prompt(&ws, "t1", Some("c1"), PromptRole::Referee).unwrap();
        assert!(!ref_prompt.contains("SECRET_UNHASHED_HINT"));
        assert!(ref_prompt.contains("## Statement"));
        assert!(ref_prompt.contains("## Proof"));
    }

    #[test]
    fn parses_openai_compat_and_legacy_alias() {
        let toml_new = "[drivers.local]\nkind = \"openai_compat\"\nbase_url = \"http://127.0.0.1:11434/v1\"\nmodel = \"qwen2.5:32b\"\n";
        let df: DriversFile = toml::from_str(toml_new).unwrap();
        assert!(matches!(
            df.drivers["local"],
            DriverConfig::OpenAiCompat { .. }
        ));

        let toml_old = "[drivers.local]\nkind = \"open_ai_compat\"\nbase_url = \"http://127.0.0.1:11434/v1\"\nmodel = \"qwen2.5:32b\"\n";
        let df2: DriversFile = toml::from_str(toml_old).unwrap();
        assert!(matches!(
            df2.drivers["local"],
            DriverConfig::OpenAiCompat { .. }
        ));
    }

    #[test]
    fn detects_runnable_vs_unconfigured_drivers() {
        let missing_cli = DriverConfig::Cli {
            cmd: vec!["autocrank-definitely-nonexistent-binary-xyz".into()],
            stdin_prompt: true,
        };
        assert!(!is_driver_runnable(&missing_cli));

        let present_cli = DriverConfig::Cli {
            cmd: vec!["sh".into()],
            stdin_prompt: true,
        };
        assert!(is_driver_runnable(&present_cli));

        let missing_key = DriverConfig::Anthropic {
            model: "claude-sonnet-4-20250514".into(),
            api_key_env: "AUTOCRANK_DEFINITELY_UNSET_KEY_XYZ".into(),
            max_tokens: 4096,
        };
        assert!(!is_driver_runnable(&missing_key));

        let dead_local = DriverConfig::OpenAiCompat {
            base_url: "http://127.0.0.1:1/v1".into(),
            model: "local".into(),
            api_key_env: None,
            max_tokens: Some(1024),
        };
        assert!(!is_driver_runnable(&dead_local));
    }
}
