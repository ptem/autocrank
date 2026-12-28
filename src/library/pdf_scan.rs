use super::scan_core::{
    MAX_RAW_PDF_SCAN_BYTES, MIN_VISIBLE_PAGE_WORDS, ScanCollector, count_prose_stats,
    detect_llm_chat_artifact_line, detect_prompt_injection_line, is_substantial_prose,
};
use std::collections::BTreeMap;
use std::path::Path;
use std::time::Duration;
use tokio::io::AsyncReadExt;

const MAX_PDFTOHTML_XML_BYTES: usize = 8 * 1024 * 1024;
const PDFTOHTML_MAX_PAGES: &str = "200";
const PDFTOHTML_TIMEOUT: Duration = Duration::from_secs(10);

fn extract_pdf_literal_strings(block: &str) -> String {
    let bytes = block.as_bytes();
    let mut out = String::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'(' {
            i += 1;
            let mut depth = 1usize;
            if !out.is_empty() && !out.ends_with(' ') {
                out.push(' ');
            }
            while i < bytes.len() && depth > 0 {
                let b = bytes[i];
                if b == b'\\' && i + 1 < bytes.len() {
                    let nxt = bytes[i + 1];
                    match nxt {
                        b'(' | b')' | b'\\' => out.push(nxt as char),
                        b'n' | b'r' | b't' => out.push(' '),
                        _ => {}
                    }
                    i += 2;
                    continue;
                }
                if b == b'(' {
                    depth += 1;
                    out.push('(');
                } else if b == b')' {
                    depth -= 1;
                    if depth > 0 {
                        out.push(')');
                    }
                } else if b.is_ascii_graphic() || b == b' ' {
                    out.push(b as char);
                }
                i += 1;
            }
        } else {
            i += 1;
        }
    }
    out
}

fn parse_pdf_tf_size(block: &str) -> Option<f32> {
    let tokens: Vec<&str> = block.split_whitespace().collect();
    for (idx, &tok) in tokens.iter().enumerate() {
        if tok == "Tf"
            && idx >= 1
            && let Ok(sz) = tokens[idx - 1].parse::<f32>()
        {
            return Some(sz);
        }
    }
    None
}

fn block_has_pdf_white_fill(block: &str) -> bool {
    let tokens: Vec<&str> = block.split_whitespace().collect();
    for (idx, &tok) in tokens.iter().enumerate() {
        if tok == "g"
            && idx >= 1
            && let Ok(v) = tokens[idx - 1].parse::<f32>()
            && v >= 0.97
        {
            return true;
        }
        if tok == "rg"
            && idx >= 3
            && let (Ok(r), Ok(g), Ok(b)) = (
                tokens[idx - 3].parse::<f32>(),
                tokens[idx - 2].parse::<f32>(),
                tokens[idx - 1].parse::<f32>(),
            )
            && r >= 0.97
            && g >= 0.97
            && b >= 0.97
        {
            return true;
        }
    }
    false
}

fn block_has_pdf_invisible_tr(block: &str) -> bool {
    let tokens: Vec<&str> = block.split_whitespace().collect();
    tokens.windows(2).any(|w| w[0] == "3" && w[1] == "Tr")
}

/// Pure-Rust scan of uncompressed PDF `BT ... ET` text blocks (works without `poppler-utils`).
pub(super) fn scan_pdf_raw_bytes(bytes: &[u8], out: &mut ScanCollector) {
    let slice = &bytes[..bytes.len().min(MAX_RAW_PDF_SCAN_BYTES)];
    let lossy = String::from_utf8_lossy(slice);
    let mut visible_words = 0usize;
    let mut tr3_chars = 0usize;
    let mut tr3_words = 0usize;
    let mut white_or_tiny_chars = 0usize;
    let mut white_or_tiny_words = 0usize;
    let mut hidden_reason: Option<&'static str> = None;

    let mut rest = lossy.as_ref();
    while let Some(bt) = rest.find("BT") {
        let after_bt = &rest[bt + 2..];
        let bt_ok = (bt == 0
            || rest.as_bytes()[bt - 1].is_ascii_whitespace()
            || rest.as_bytes()[bt - 1] == b'\n')
            && after_bt
                .as_bytes()
                .first()
                .is_some_and(|b| b.is_ascii_whitespace());
        if !bt_ok {
            rest = after_bt;
            continue;
        }
        let Some(et) = after_bt.find("ET") else {
            break;
        };
        let block = &after_bt[..et];
        rest = &after_bt[et + 2..];
        let text = extract_pdf_literal_strings(block);
        let (chars, words) = count_prose_stats(&text);
        if chars == 0 {
            continue;
        }
        let is_tr3 = block_has_pdf_invisible_tr(block);
        let is_white = block_has_pdf_white_fill(block);
        let is_tiny = parse_pdf_tf_size(block).is_some_and(|sz| sz > 0.0 && sz <= 2.5);
        if let Some(pat) = detect_prompt_injection_line(&text) {
            out.record(
                "prompt_injection",
                format!("prompt-injection phrase `{pat}` (PDF)"),
            );
            if is_tr3 || is_white || is_tiny {
                let kind = if is_tr3 {
                    "invisible 3 Tr"
                } else if is_white {
                    "white-on-white"
                } else {
                    "tiny-font"
                };
                out.record(
                    "hidden_pdf_text",
                    format!("{kind} text containing injection directive (PDF)"),
                );
            }
        }
        if is_tr3 {
            tr3_chars += chars;
            tr3_words += words;
        } else if is_white || is_tiny {
            white_or_tiny_chars += chars;
            white_or_tiny_words += words;
            hidden_reason.get_or_insert(if is_white {
                "white-on-white"
            } else {
                "tiny-font"
            });
        } else {
            visible_words += words;
        }
    }

    if is_substantial_prose(white_or_tiny_chars, white_or_tiny_words) {
        let kind = hidden_reason.unwrap_or("hidden");
        out.record(
            "hidden_pdf_text",
            format!("{kind} text run (~{white_or_tiny_chars} chars, PDF)"),
        );
    } else if visible_words >= MIN_VISIBLE_PAGE_WORDS && is_substantial_prose(tr3_chars, tr3_words)
    {
        out.record(
            "hidden_pdf_text",
            format!("invisible 3 Tr text run (~{tr3_chars} chars, PDF)"),
        );
    }
}

#[derive(Debug, Clone, Copy)]
struct PdfXmlFontSpec {
    size: f32,
    near_white: bool,
    invisible_opacity: bool,
}

fn parse_xml_attr<'a>(tag: &'a str, name: &str) -> Option<&'a str> {
    let needle = format!("{name}=\"");
    let start = tag.find(&needle)? + needle.len();
    let end = tag[start..].find('"')?;
    Some(&tag[start..start + end])
}

fn is_near_white_hex(hex: &str) -> bool {
    let clean = hex.trim().trim_start_matches('#');
    if clean.len() != 6 || !clean.is_ascii() {
        return false;
    }
    let (Ok(r), Ok(g), Ok(b)) = (
        u8::from_str_radix(&clean[0..2], 16),
        u8::from_str_radix(&clean[2..4], 16),
        u8::from_str_radix(&clean[4..6], 16),
    ) else {
        return false;
    };
    r >= 0xf8 && g >= 0xf8 && b >= 0xf8
}

fn strip_inner_xml_tags_and_decode(raw: &str) -> String {
    let mut stripped = String::with_capacity(raw.len());
    let mut in_tag = false;
    for ch in raw.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => stripped.push(ch),
            _ => {}
        }
    }
    super::scan_core::decode_xml_entities(&stripped)
}

#[derive(Default)]
struct PageXmlStats {
    visible_chars: usize,
    visible_words: usize,
    hidden_chars: usize,
    hidden_words: usize,
    hidden_kind: Option<&'static str>,
}

struct PdfXmlTextRun {
    page: u32,
    is_hidden: bool,
    kind: &'static str,
    body: String,
}

fn parse_pdftohtml_pages(xml: &str) -> (BTreeMap<u32, PageXmlStats>, Vec<PdfXmlTextRun>) {
    let mut fonts: BTreeMap<String, PdfXmlFontSpec> = BTreeMap::new();
    let mut pages: BTreeMap<u32, PageXmlStats> = BTreeMap::new();
    let mut texts: Vec<PdfXmlTextRun> = Vec::new();
    let mut cur_page = 1u32;

    let mut rest = xml;
    while let Some(lt) = rest.find('<') {
        rest = &rest[lt..];
        if rest.starts_with("<page ") {
            if let Some(gt) = rest.find('>') {
                let tag = &rest[..gt];
                if let Some(n) = parse_xml_attr(tag, "number").and_then(|v| v.parse::<u32>().ok()) {
                    cur_page = n;
                }
                rest = &rest[gt + 1..];
                continue;
            }
            break;
        }
        if rest.starts_with("<fontspec ") {
            if let Some(gt) = rest.find('>') {
                let tag = &rest[..gt];
                if let Some(id) = parse_xml_attr(tag, "id") {
                    let size = parse_xml_attr(tag, "size")
                        .and_then(|v| v.parse::<f32>().ok())
                        .unwrap_or(10.0);
                    let near_white = parse_xml_attr(tag, "color").is_some_and(is_near_white_hex);
                    let invisible_opacity = parse_xml_attr(tag, "opacity")
                        .and_then(|v| v.parse::<f32>().ok())
                        .is_some_and(|op| op < 0.05);
                    fonts.insert(
                        id.to_string(),
                        PdfXmlFontSpec {
                            size,
                            near_white,
                            invisible_opacity,
                        },
                    );
                }
                rest = &rest[gt + 1..];
                continue;
            }
            break;
        }
        if rest.starts_with("<text ") {
            if let Some(gt) = rest.find('>') {
                let tag = &rest[..gt];
                let after = &rest[gt + 1..];
                let Some(end) = after.find("</text>") else {
                    break;
                };
                let body = strip_inner_xml_tags_and_decode(&after[..end]);
                let spec = parse_xml_attr(tag, "font")
                    .and_then(|id| fonts.get(id))
                    .copied();
                let (is_hidden, kind) = match spec {
                    Some(s) if s.invisible_opacity => (true, "zero-opacity"),
                    Some(s) if s.near_white => (true, "white-on-white"),
                    Some(s) if s.size > 0.0 && s.size <= 2.0 => (true, "tiny-font"),
                    _ => (false, "visible"),
                };
                let (chars, words) = count_prose_stats(&body);
                if chars > 0 {
                    let entry = pages.entry(cur_page).or_default();
                    if is_hidden {
                        entry.hidden_chars += chars;
                        entry.hidden_words += words;
                        entry.hidden_kind.get_or_insert(kind);
                    } else {
                        entry.visible_chars += chars;
                        entry.visible_words += words;
                    }
                    texts.push(PdfXmlTextRun {
                        page: cur_page,
                        is_hidden,
                        kind,
                        body,
                    });
                }
                rest = &after[end + "</text>".len()..];
                continue;
            }
            break;
        }
        rest = &rest[1..];
    }
    (pages, texts)
}

/// Analyze `pdftohtml -xml -zoom 1` output (and optional `-hidden` output) into soft flags.
#[cfg(test)]
pub(crate) fn analyze_pdftohtml_xml(xml: &str, hidden_xml: Option<&str>) -> Vec<String> {
    let mut collector = ScanCollector::default();
    analyze_pdftohtml_xml_into(xml, hidden_xml, &mut collector);
    collector.into_flags()
}

pub(super) fn analyze_pdftohtml_xml_into(
    xml: &str,
    hidden_xml: Option<&str>,
    out: &mut ScanCollector,
) {
    let (vis_pages, vis_texts) = parse_pdftohtml_pages(xml);
    for run in &vis_texts {
        if let Some(pat) = detect_prompt_injection_line(&run.body) {
            out.record(
                "prompt_injection",
                format!("prompt-injection phrase `{pat}` (PDF p. {})", run.page),
            );
            if run.is_hidden {
                out.record(
                    "hidden_pdf_text",
                    format!(
                        "{} text containing injection directive (PDF p. {})",
                        run.kind, run.page
                    ),
                );
            }
        }
        if !run.is_hidden
            && let Some(pat) = detect_llm_chat_artifact_line(&run.body)
        {
            out.record(
                "llm_artifact",
                format!("leftover LLM phrase `{pat}` (PDF p. {})", run.page),
            );
        }
    }
    for (page, st) in &vis_pages {
        if is_substantial_prose(st.hidden_chars, st.hidden_words) {
            let kind = st.hidden_kind.unwrap_or("hidden");
            out.record(
                "hidden_pdf_text",
                format!(
                    "{kind} text run (~{} chars, PDF p. {page})",
                    st.hidden_chars
                ),
            );
            break;
        }
    }
    if let Some(hxml) = hidden_xml {
        let (hid_pages, hid_texts) = parse_pdftohtml_pages(hxml);
        for run in &hid_texts {
            if let Some(pat) = detect_prompt_injection_line(&run.body) {
                out.record(
                    "prompt_injection",
                    format!("prompt-injection phrase `{pat}` (PDF p. {})", run.page),
                );
                let vis_has_match = vis_texts
                    .iter()
                    .any(|v| v.page == run.page && detect_prompt_injection_line(&v.body).is_some());
                if !vis_has_match {
                    out.record(
                        "hidden_pdf_text",
                        format!(
                            "invisible 3 Tr text containing injection directive (PDF p. {})",
                            run.page
                        ),
                    );
                }
            }
        }
        for (page, hst) in &hid_pages {
            let Some(vst) = vis_pages.get(page) else {
                continue;
            };
            // Only flag 3 Tr hidden delta on pages that also have visible text (never OCR scans).
            if vst.visible_words < MIN_VISIBLE_PAGE_WORDS {
                continue;
            }
            let h_tot_chars = hst.visible_chars + hst.hidden_chars;
            let v_tot_chars = vst.visible_chars + vst.hidden_chars;
            let h_tot_words = hst.visible_words + hst.hidden_words;
            let v_tot_words = vst.visible_words + vst.hidden_words;
            let delta_chars = h_tot_chars.saturating_sub(v_tot_chars);
            let delta_words = h_tot_words.saturating_sub(v_tot_words);
            if is_substantial_prose(delta_chars, delta_words) {
                out.record(
                    "hidden_pdf_text",
                    format!("invisible 3 Tr text run (~{delta_chars} chars, PDF p. {page})"),
                );
                break;
            }
        }
    }
}

pub(super) async fn run_pdftohtml_xml(
    pdf_path: &Path,
    ws_root: Option<&Path>,
    include_hidden: bool,
) -> Option<String> {
    let pdf_canon = pdf_path
        .canonicalize()
        .unwrap_or_else(|_| pdf_path.to_path_buf());
    let path_str = pdf_canon.to_str()?;
    let mut args: Vec<String> = vec![
        "-xml".into(),
        "-stdout".into(),
        "-i".into(),
        "-noframes".into(),
        "-zoom".into(),
        "1".into(),
        "-l".into(),
        PDFTOHTML_MAX_PAGES.into(),
    ];
    if include_hidden {
        args.push("-hidden".into());
    }
    args.push(path_str.to_string());
    let ws_root_guess = ws_root.or_else(|| {
        pdf_path
            .parent()
            .and_then(|p| p.parent())
            .and_then(|p| p.parent())
            .filter(|ws| ws.join("project.toml").is_file())
    });
    let sb_cfg = crate::sandbox::load_effective_sandbox_config(ws_root_guess);
    let sb_spec = crate::sandbox::SandboxSpec {
        surface: crate::sandbox::SandboxSurface::PdfParsers,
        network: crate::sandbox::NetworkPolicy::Deny,
        chdir: std::path::PathBuf::from("/"),
        ws_root_canon: None,
        ro_paths: vec![pdf_canon],
        rw_paths: Vec::new(),
        ro_file_mounts: Vec::new(),
        mask_paths: Vec::new(),
        work_tmpfs: None,
        env_profile: crate::sandbox::RunnerEnvProfile::PdfParser,
        env_root: None,
    };
    let mut prepared = match crate::sandbox::prepare_sandboxed_command(
        &sb_spec,
        &sb_cfg,
        crate::sandbox::SandboxOverride::Default,
        "pdftohtml",
        &args,
    ) {
        Ok(p) => p,
        Err(e) => {
            eprintln!(
                "warning: pdftohtml XML scan skipped for {} ({e}); falling back to raw PDF byte scan",
                pdf_path.display()
            );
            return None;
        }
    };
    for notice in &prepared.notices {
        eprintln!("[autocrank] {notice}");
    }
    crate::subprocess::configure_process_group(&mut prepared.command);
    prepared
        .command
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null());
    let mut child = crate::subprocess::spawn_tokio_command(&mut prepared.command)
        .await
        .ok()?;
    let stdout = child.stdout.take()?;
    let read_fut = async {
        let mut buf = Vec::new();
        let _ = stdout
            .take((MAX_PDFTOHTML_XML_BYTES + 1) as u64)
            .read_to_end(&mut buf)
            .await;
        let hit_cap = buf.len() > MAX_PDFTOHTML_XML_BYTES;
        if hit_cap {
            buf.truncate(MAX_PDFTOHTML_XML_BYTES);
            if let Some(pid) = child.id() {
                crate::subprocess::kill_process_group_id(pid);
            }
            let _ = child.kill().await;
            let _ = child.wait().await;
            eprintln!(
                "warning: pdftohtml XML scan for {} exceeded {} MB cap; scanning truncated prefix",
                pdf_path.display(),
                MAX_PDFTOHTML_XML_BYTES / (1024 * 1024)
            );
            return (!buf.is_empty()).then(|| String::from_utf8_lossy(&buf).into_owned());
        }
        let status = child.wait().await.ok()?;
        (status.success() && !buf.is_empty()).then(|| String::from_utf8_lossy(&buf).into_owned())
    };
    match tokio::time::timeout(PDFTOHTML_TIMEOUT, read_fut).await {
        Ok(res) => res,
        Err(_) => {
            eprintln!(
                "warning: pdftohtml XML scan for {} timed out after {}s; falling back to raw PDF byte scan",
                pdf_path.display(),
                PDFTOHTML_TIMEOUT.as_secs()
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn is_near_white_hex_rejects_multibyte_utf8_without_panic() {
        assert!(!is_near_white_hex("€€"));
        assert!(!is_near_white_hex("#€€"));
        assert!(is_near_white_hex("#ffffff"));
        assert!(is_near_white_hex("f8f9fa"));
        assert!(!is_near_white_hex("112233"));
    }
}
