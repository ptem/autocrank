use super::{ManuscriptPrecheckFinding, ManuscriptPrecheckReport};
use crate::bibtex::extract_bibtex_cite_keys;
use crate::library::{EffectiveExcerptStatus, parse_source_ref};
use crate::tex_scan::{
    find_balanced_delim_end, is_escaped_by_backslashes, mask_tex_comments, mask_typst_comments,
    mask_typst_math_and_escapes, parse_tex_cs, parse_tex_delim_arg_at_brace_zero,
    slice_before_end_document, strip_typst_comments_and_raw,
};
use crate::workspace::{ThreadData, Workspace, safe_join};
use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

const MAX_LOCAL_BIB_FILES: usize = 16;
const MAX_LOCAL_BIB_BYTES: usize = 4 * 1024 * 1024;

struct LineIndex {
    newline_offsets: Vec<usize>,
}

impl LineIndex {
    fn new(src: &str) -> Self {
        let mut newline_offsets = Vec::new();
        for (idx, &b) in src.as_bytes().iter().enumerate() {
            if b == b'\n' {
                newline_offsets.push(idx);
            }
        }
        Self { newline_offsets }
    }

    fn line_at(&self, byte_offset: usize, base_line: usize) -> usize {
        base_line + self.newline_offsets.partition_point(|&nl| nl < byte_offset)
    }
}

fn skip_ws(bytes: &[u8], mut i: usize) -> usize {
    while i < bytes.len() && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    i
}

/// Parse a TeX bracketed optional argument `[...]` closing at the first unescaped `]` at brace depth 0.
fn parse_tex_bracket_arg(src: &str, start: usize) -> Option<(usize, usize)> {
    parse_tex_delim_arg_at_brace_zero(src, start, b'[', b']')
}

fn parse_tex_paren_arg(src: &str, start: usize) -> Option<(usize, usize)> {
    parse_tex_delim_arg_at_brace_zero(src, start, b'(', b')')
}

fn parse_tex_brace_arg(src: &str, start: usize) -> Option<(usize, usize)> {
    find_balanced_delim_end(src.as_bytes(), start, b'{', b'}').map(|end| (start + 1, end - 1))
}

fn is_single_tex_cite_cs(cs: &str) -> bool {
    const NAMES: &[&str] = &[
        "cite",
        "citep",
        "citet",
        "citealt",
        "citealp",
        "citeauthor",
        "citeyear",
        "citeyearpar",
        "citenum",
        "autocite",
        "textcite",
        "parencite",
        "footcite",
        "fullcite",
        "smartcite",
        "supercite",
        "nocite",
    ];
    NAMES.iter().any(|n| cs.eq_ignore_ascii_case(n))
}

fn is_multi_tex_cite_cs(cs: &str) -> bool {
    const NAMES: &[&str] = &[
        "cites",
        "parencites",
        "textcites",
        "autocites",
        "footcites",
        "smartcites",
    ];
    NAMES.iter().any(|n| cs.eq_ignore_ascii_case(n))
}

fn push_comma_cite_keys(raw_list: &str, line_no: usize, out: &mut Vec<(usize, String)>) {
    for part in raw_list.split(',') {
        let key = part.trim();
        if key.is_empty()
            || key == "?"
            || key == "*"
            || key.starts_with('#')
            || key.starts_with('\\')
        {
            continue;
        }
        out.push((line_no, key.to_string()));
    }
}

struct TexCitationExtract {
    cites: Vec<(usize, String)>,
    bibitems: BTreeSet<String>,
    bib_paths: Vec<String>,
}

fn extract_tex_citations_in_slice(
    masked: &str,
    line_idx: &LineIndex,
    slice_offset: usize,
    base_line: usize,
    out_cites: &mut Vec<(usize, String)>,
    out_bibitems: &mut BTreeSet<String>,
) {
    let bytes = masked.as_bytes();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'\\' || is_escaped_by_backslashes(bytes, i) {
            i += 1;
            continue;
        }
        let Some((raw_cs, mut pos)) = parse_tex_cs(masked, i) else {
            i += 1;
            continue;
        };
        let cs = raw_cs.strip_prefix('\\').unwrap_or(raw_cs);
        if cs == "bibitem" {
            pos = skip_ws(bytes, pos);
            if let Some((_, br_end)) = parse_tex_bracket_arg(masked, pos) {
                pos = skip_ws(bytes, br_end + 1);
            }
            if let Some((b_start, b_end)) = parse_tex_brace_arg(masked, pos) {
                let key = masked[b_start..b_end].trim();
                if !key.is_empty() {
                    out_bibitems.insert(key.to_ascii_lowercase());
                }
                i = b_end + 1;
                continue;
            }
            i = pos;
            continue;
        }
        if is_single_tex_cite_cs(cs) {
            let cmd_line = line_idx.line_at(slice_offset + i, base_line);
            if bytes.get(pos) == Some(&b'*') {
                pos += 1;
            }
            for _ in 0..2 {
                pos = skip_ws(bytes, pos);
                if let Some((br_start, br_end)) = parse_tex_bracket_arg(masked, pos) {
                    extract_tex_citations_in_slice(
                        &masked[br_start..br_end],
                        line_idx,
                        slice_offset + br_start,
                        base_line,
                        out_cites,
                        out_bibitems,
                    );
                    pos = br_end + 1;
                } else {
                    break;
                }
            }
            pos = skip_ws(bytes, pos);
            if let Some((b_start, b_end)) = parse_tex_brace_arg(masked, pos) {
                push_comma_cite_keys(&masked[b_start..b_end], cmd_line, out_cites);
                i = b_end + 1;
                continue;
            }
            i = pos;
            continue;
        }
        if is_multi_tex_cite_cs(cs) {
            let cmd_line = line_idx.line_at(slice_offset + i, base_line);
            if bytes.get(pos) == Some(&b'*') {
                pos += 1;
            }
            for _ in 0..2 {
                pos = skip_ws(bytes, pos);
                if let Some((_, p_end)) = parse_tex_paren_arg(masked, pos) {
                    pos = p_end + 1;
                } else {
                    break;
                }
            }
            loop {
                let mut cur = pos;
                for _ in 0..2 {
                    cur = skip_ws(bytes, cur);
                    if let Some((br_start, br_end)) = parse_tex_bracket_arg(masked, cur) {
                        extract_tex_citations_in_slice(
                            &masked[br_start..br_end],
                            line_idx,
                            slice_offset + br_start,
                            base_line,
                            out_cites,
                            out_bibitems,
                        );
                        cur = br_end + 1;
                    } else {
                        break;
                    }
                }
                cur = skip_ws(bytes, cur);
                if let Some((b_start, b_end)) = parse_tex_brace_arg(masked, cur) {
                    push_comma_cite_keys(&masked[b_start..b_end], cmd_line, out_cites);
                    pos = b_end + 1;
                } else {
                    break;
                }
            }
            i = pos;
            continue;
        }
        i = pos;
    }
}

fn extract_tex_bib_paths(masked_full: &str) -> Vec<String> {
    let bytes = masked_full.as_bytes();
    let mut paths = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'\\' || is_escaped_by_backslashes(bytes, i) {
            i += 1;
            continue;
        }
        let Some((raw_cs, mut pos)) = parse_tex_cs(masked_full, i) else {
            i += 1;
            continue;
        };
        let cs = raw_cs.strip_prefix('\\').unwrap_or(raw_cs);
        if cs == "addbibresource" {
            pos = skip_ws(bytes, pos);
            if let Some((_, br_end)) = parse_tex_bracket_arg(masked_full, pos) {
                pos = skip_ws(bytes, br_end + 1);
            }
            if let Some((b_start, b_end)) = parse_tex_brace_arg(masked_full, pos) {
                let p = masked_full[b_start..b_end].trim();
                if !p.is_empty() {
                    paths.push(p.to_string());
                }
                i = b_end + 1;
                continue;
            }
        } else if cs == "bibliography" {
            pos = skip_ws(bytes, pos);
            if let Some((b_start, b_end)) = parse_tex_brace_arg(masked_full, pos) {
                for part in masked_full[b_start..b_end].split(',') {
                    let p = part.trim();
                    if !p.is_empty() {
                        paths.push(p.to_string());
                    }
                }
                i = b_end + 1;
                continue;
            }
        }
        i = pos;
    }
    paths
}

fn subslice_range(outer: &str, inner: &str) -> Option<(usize, usize)> {
    let outer_start = outer.as_ptr() as usize;
    let outer_end = outer_start + outer.len();
    let inner_start = inner.as_ptr() as usize;
    let inner_end = inner_start + inner.len();
    if inner_start >= outer_start && inner_end <= outer_end {
        Some((inner_start - outer_start, inner_end - outer_start))
    } else {
        None
    }
}

fn extract_tex_citation_data(raw: &str, body: &str, body_start_line: usize) -> TexCitationExtract {
    let before_end = slice_before_end_document(raw);
    let masked_full = mask_tex_comments(before_end);
    let bib_paths = extract_tex_bib_paths(&masked_full);

    let owned_body;
    let masked_body: &str = if let Some((s, e)) = subslice_range(before_end, body)
        && masked_full.len() == before_end.len()
        && masked_full.is_char_boundary(s)
        && masked_full.is_char_boundary(e)
    {
        &masked_full[s..e]
    } else {
        owned_body = mask_tex_comments(body);
        &owned_body
    };
    let line_idx = LineIndex::new(masked_body);
    let mut cites = Vec::new();
    let mut bibitems = BTreeSet::new();
    extract_tex_citations_in_slice(
        masked_body,
        &line_idx,
        0,
        body_start_line,
        &mut cites,
        &mut bibitems,
    );
    TexCitationExtract {
        cites,
        bibitems,
        bib_paths,
    }
}

fn is_typst_label_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b':' | b'.')
}

fn prev_non_ws_byte(bytes: &[u8], idx: usize) -> Option<u8> {
    let mut j = idx;
    while j > 0 {
        j -= 1;
        if !bytes[j].is_ascii_whitespace() {
            return Some(bytes[j]);
        }
    }
    None
}

fn parse_quoted_string_literals(slice: &str) -> Vec<String> {
    let bytes = slice.as_bytes();
    let mut out = Vec::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            i += 1;
            let mut val = String::new();
            while i < bytes.len() {
                if bytes[i] == b'\\' && i + 1 < bytes.len() {
                    val.push(bytes[i + 1] as char);
                    i += 2;
                    continue;
                }
                if bytes[i] == b'"' {
                    i += 1;
                    break;
                }
                val.push(bytes[i] as char);
                i += 1;
            }
            let t = val.trim();
            if !t.is_empty() {
                out.push(t.to_string());
            }
        } else {
            i += 1;
        }
    }
    out
}

fn extract_typst_bib_paths(raw: &str) -> Vec<String> {
    let clean = strip_typst_comments_and_raw(raw);
    let bytes = clean.as_bytes();
    let mut out = Vec::new();
    let mut offset = 0usize;
    while let Some(rel) = clean[offset..].find("bibliography(") {
        let start = offset + rel;
        let prev_ok = start == 0 || !bytes[start - 1].is_ascii_alphanumeric();
        let paren_start = start + "bibliography".len();
        if prev_ok && let Some((arg_start, arg_end)) = parse_tex_paren_arg(&clean, paren_start) {
            let arg_slice = &clean[arg_start..arg_end];
            let first_arg = if arg_slice.trim_start().starts_with('(') {
                parse_tex_paren_arg(arg_slice, arg_slice.find('(').unwrap_or(0))
                    .map(|(a, b)| &arg_slice[a..b])
                    .unwrap_or(arg_slice)
            } else {
                arg_slice.split(',').next().unwrap_or(arg_slice)
            };
            out.extend(parse_quoted_string_literals(first_arg));
            offset = arg_end + 1;
            continue;
        }
        offset = paren_start + 1;
    }
    out
}

fn extract_typst_citation_data(raw: &str) -> (Vec<(usize, String)>, Vec<String>) {
    let bib_paths = extract_typst_bib_paths(raw);
    let masked = mask_typst_comments(raw);
    let line_idx = LineIndex::new(&masked);
    let math_masked_bytes = mask_typst_math_and_escapes(masked.as_bytes());
    let len = math_masked_bytes.len();

    let mut defined_labels: BTreeSet<String> = BTreeSet::new();
    let mut i = 0usize;
    while i < len {
        if math_masked_bytes[i] == b'<' {
            let selector_ctx = matches!(
                prev_non_ws_byte(&math_masked_bytes, i),
                Some(b'(' | b',' | b':' | b'=')
            );
            if !selector_ctx {
                let mut j = i + 1;
                while j < len && is_typst_label_byte(math_masked_bytes[j]) {
                    j += 1;
                }
                if j > i + 1 && j < len && math_masked_bytes[j] == b'>' {
                    let lbl = &masked[i + 1..j];
                    if lbl.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) {
                        defined_labels.insert(lbl.to_ascii_lowercase());
                    }
                    i = j + 1;
                    continue;
                }
            }
        }
        i += 1;
    }

    let mut cites: Vec<(usize, String)> = Vec::new();
    let mut offset = 0usize;
    while let Some(rel) = masked[offset..].find("cite(") {
        let start = offset + rel;
        let prev_ok = start == 0
            || !(math_masked_bytes[start - 1].is_ascii_alphanumeric()
                || math_masked_bytes[start - 1] == b'_');
        let paren_pos = start + "cite".len();
        if prev_ok
            && math_masked_bytes[start] == b'c'
            && let Some((a_start, a_end)) = parse_tex_paren_arg(&masked, paren_pos)
        {
            let inner = masked[a_start..a_end].trim_start();
            if let Some(after_lt) = inner.strip_prefix('<')
                && let Some(gt) = after_lt.find('>')
            {
                let key = after_lt[..gt].trim();
                if !key.is_empty() && key != "?" {
                    let lno = line_idx.line_at(start, 1);
                    cites.push((lno, key.to_string()));
                }
            }
            offset = a_end + 1;
            continue;
        }
        offset = paren_pos + 1;
    }

    let mut idx = 0usize;
    while idx < len {
        if math_masked_bytes[idx] == b'@' {
            let escaped = is_escaped_by_backslashes(&math_masked_bytes, idx);
            let bad_prev = idx > 0
                && (math_masked_bytes[idx - 1].is_ascii_alphanumeric()
                    || matches!(
                        math_masked_bytes[idx - 1],
                        b'.' | b'_' | b'%' | b'+' | b'-' | b'/'
                    ));
            if !escaped && !bad_prev {
                let mut end = idx + 1;
                while end < len && is_typst_label_byte(math_masked_bytes[end]) {
                    end += 1;
                }
                let raw_tok = &masked[idx + 1..end];
                let clean_tok = raw_tok.trim_end_matches(['.', ':']);
                if !clean_tok.is_empty()
                    && clean_tok
                        .as_bytes()
                        .first()
                        .is_some_and(u8::is_ascii_alphabetic)
                    && !defined_labels.contains(&clean_tok.to_ascii_lowercase())
                {
                    let lno = line_idx.line_at(idx, 1);
                    cites.push((lno, clean_tok.to_string()));
                }
                idx = end;
                continue;
            }
        }
        idx += 1;
    }

    (cites, bib_paths)
}

fn normalize_ws_rel_path(base_rel: &Path, candidate: &str) -> Option<String> {
    let mut parts: Vec<String> = Vec::new();
    for comp in base_rel
        .components()
        .chain(Path::new(candidate).components())
    {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                parts.pop()?;
            }
            Component::Normal(seg) => parts.push(seg.to_str()?.to_string()),
            Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

fn extract_yaml_top_level_keys(input: &str) -> Vec<String> {
    let mut keys = Vec::new();
    for line in input.lines() {
        if line.is_empty() || line.starts_with([' ', '\t', '#', '-']) {
            continue;
        }
        if let Some((k, _)) = line.split_once(':') {
            let key = k.trim().trim_matches(['"', '\'']);
            if !key.is_empty() && !key.contains(char::is_whitespace) {
                keys.push(key.to_string());
            }
        }
    }
    keys
}

fn collect_local_bib_keys(
    ws: &Workspace,
    td: Option<&ThreadData>,
    rel_path: &str,
    bib_paths: &[String],
    is_typst: bool,
) -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    if bib_paths.is_empty() {
        return keys;
    }
    let mut bases: Vec<PathBuf> = Vec::new();
    if let Some(td) = td {
        let thread_rel = PathBuf::from("threads").join(&td.slug);
        if let Some(parent) = Path::new(rel_path).parent()
            && !parent.as_os_str().is_empty()
        {
            bases.push(thread_rel.join(parent));
        }
        bases.push(thread_rel);
    } else if let Some(parent) = Path::new(rel_path).parent()
        && !parent.as_os_str().is_empty()
    {
        bases.push(parent.to_path_buf());
    }
    bases.push(PathBuf::new());

    let mut visited_files: BTreeSet<PathBuf> = BTreeSet::new();
    for raw_p in bib_paths {
        if visited_files.len() >= MAX_LOCAL_BIB_FILES {
            break;
        }
        let trimmed = raw_p.trim();
        if trimmed.is_empty() || trimmed.starts_with("http://") || trimmed.starts_with("https://") {
            continue;
        }
        let candidate = if Path::new(trimmed).extension().is_none() {
            format!("{trimmed}.bib")
        } else {
            trimmed.to_string()
        };
        let ext = Path::new(&candidate)
            .extension()
            .and_then(|e| e.to_str())
            .map(|s| s.to_ascii_lowercase())
            .unwrap_or_default();
        let allowed_ext = ext == "bib" || (is_typst && (ext == "yml" || ext == "yaml"));
        if !allowed_ext {
            continue;
        }
        for base in &bases {
            let Some(norm_rel) = normalize_ws_rel_path(base, &candidate) else {
                continue;
            };
            let Ok(abs) = safe_join(&ws.root, &norm_rel) else {
                continue;
            };
            if !abs.is_file() || !visited_files.insert(abs.clone()) {
                continue;
            }
            if let Ok(mut f) = fs::File::open(&abs) {
                let mut buf = Vec::new();
                if f.by_ref()
                    .take((MAX_LOCAL_BIB_BYTES + 1) as u64)
                    .read_to_end(&mut buf)
                    .is_ok()
                {
                    let text = String::from_utf8_lossy(&buf);
                    let extracted = if ext == "bib" {
                        extract_bibtex_cite_keys(&text)
                    } else {
                        extract_yaml_top_level_keys(&text)
                    };
                    for k in extracted {
                        keys.insert(k.to_ascii_lowercase());
                    }
                }
            }
            break;
        }
    }
    keys
}

/// Fault-tolerant reverse map of workspace manuscripts citing library sources and excerpts.
/// Malformed manifests under `manuscripts/*` are skipped individually so one broken draft never
/// breaks Library views or hides healthy manuscripts.
#[derive(Debug, Default, Clone)]
pub struct WorkspaceManuscriptCitations {
    /// `(slug, title)` of every healthy manuscript in `manuscripts/`.
    pub manuscripts: Vec<(String, String)>,
    /// `source_id -> BTreeSet<manuscript_slug>` (direct `\cite` / `@cite` OR via placed/backing card).
    pub by_source: BTreeMap<String, BTreeSet<String>>,
    /// `(source_id, excerpt_slug) -> BTreeSet<manuscript_slug>` (via placed/backing cards).
    pub by_excerpt: BTreeMap<(String, String), BTreeSet<String>>,
}

impl WorkspaceManuscriptCitations {
    pub fn collect(ws: &Workspace) -> Self {
        let mut out = Self::default();
        let ms_root = ws.root.join("manuscripts");
        let Ok(entries) = fs::read_dir(&ms_root) else {
            return out;
        };
        let mut slugs: Vec<String> = entries
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_ok_and(|ft| ft.is_dir()))
            .filter_map(|e| e.file_name().to_str().map(str::to_string))
            .filter(|s| crate::workspace::is_valid_slug(s))
            .collect();
        slugs.sort();

        // Precompute lowercase citation-key -> library source_id map (slug + BibTeX cite keys).
        let mut lib_key_map: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (sid, src) in &ws.library.index.sources {
            lib_key_map
                .entry(sid.to_ascii_lowercase())
                .or_default()
                .push(sid.clone());
            if let Some(ref bib) = src.bibtex {
                for bk in extract_bibtex_cite_keys(bib) {
                    let low = bk.to_ascii_lowercase();
                    let entry = lib_key_map.entry(low).or_default();
                    if !entry.contains(sid) {
                        entry.push(sid.clone());
                    }
                }
            }
        }

        for slug in slugs {
            let Ok(manifest) = super::load_paper_manifest(&ws.root, &slug) else {
                continue;
            };
            out.manuscripts.push((slug.clone(), manifest.title.clone()));

            // 1. Card-backed citations (placed + backing cards) give exact excerpt-level attribution.
            let mut card_refs: BTreeSet<String> = BTreeSet::new();
            for (cref, _, _, _) in manifest.placed_cards() {
                card_refs.insert(cref);
            }
            for cref in manifest.backing_cards() {
                card_refs.insert(cref);
            }
            for cref in card_refs {
                let Some((t_slug, c_slug)) = cref.split_once('/') else {
                    continue;
                };
                let Some(card) = ws.card(t_slug, c_slug) else {
                    continue;
                };
                for raw in &card.frontmatter.sources {
                    if crate::identifiers::parse_spool_ref(raw).is_some() {
                        continue;
                    }
                    let (sid, ex_opt) = parse_source_ref(raw);
                    if !sid.is_empty() {
                        out.by_source
                            .entry(sid.to_string())
                            .or_default()
                            .insert(slug.clone());
                        if let Some(ex) = ex_opt {
                            out.by_excerpt
                                .entry((sid.to_string(), ex.to_string()))
                                .or_default()
                                .insert(slug.clone());
                        }
                    }
                }
                if let Some(ref ae) = card.frontmatter.audited_excerpt {
                    let (sid, ex_opt) = parse_source_ref(ae);
                    if !sid.is_empty() {
                        out.by_source
                            .entry(sid.to_string())
                            .or_default()
                            .insert(slug.clone());
                        if let Some(ex) = ex_opt {
                            out.by_excerpt
                                .entry((sid.to_string(), ex.to_string()))
                                .or_default()
                                .insert(slug.clone());
                        }
                    }
                }
            }

            // 2. Direct `\cite{...}` / `@key` citations in the manuscript's `.tex`/`.typ` file.
            let rel_src = manifest.rel_source_path(&slug);
            if let Ok(abs_src) = safe_join(&ws.root, &rel_src)
                && let Ok(raw) = fs::read_to_string(&abs_src)
            {
                let cites: Vec<(usize, String)> = if rel_src.to_ascii_lowercase().ends_with(".typ")
                {
                    extract_typst_citation_data(&raw).0
                } else {
                    let body = crate::tex_scan::extract_document_body(&raw);
                    extract_tex_citation_data(&raw, body, 1).cites
                };
                for (_, key) in cites {
                    let low = key.to_ascii_lowercase();
                    if let Some(sids) = lib_key_map.get(&low) {
                        for sid in sids {
                            out.by_source
                                .entry(sid.clone())
                                .or_default()
                                .insert(slug.clone());
                        }
                    }
                }
            }
        }
        out
    }
}

pub(super) fn extract_document_cite_keys(raw: &str, is_typst: bool) -> Vec<(usize, String)> {
    if is_typst {
        extract_typst_citation_data(raw).0
    } else {
        let body = crate::tex_scan::extract_document_body(raw);
        extract_tex_citation_data(raw, body, 1).cites
    }
}

/// Extract citation keys directly from a document-body fragment (without stripping
/// `\begin{document}` / `\end{document}` boundaries) for Gerby chapter export.
pub(super) fn extract_body_cite_keys(body: &str, is_typst: bool) -> Vec<(usize, String)> {
    if is_typst {
        extract_typst_citation_data(body).0
    } else {
        extract_tex_citation_data(body, body, 1).cites
    }
}

struct CitationIndex<'a> {
    known_keys: BTreeSet<String>,
    lib_key_map: BTreeMap<String, Vec<String>>,
    spool_key_map: BTreeMap<String, Vec<String>>,
    spool_canonical_keys: BTreeMap<String, String>,
    thread_src_map: BTreeMap<String, Vec<String>>,
    thread_cited_excerpts: BTreeMap<&'a str, BTreeSet<&'a str>>,
}

fn build_citation_index<'a>(
    bibitems: BTreeSet<String>,
    bib_paths: &[String],
    rel_path: &str,
    is_typst: bool,
    ws: Option<&'a Workspace>,
    td: Option<&'a ThreadData>,
) -> CitationIndex<'a> {
    let mut known_keys = bibitems;
    let mut lib_key_map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut spool_key_map: BTreeMap<String, Vec<String>> = BTreeMap::new();
    let mut spool_canonical_keys: BTreeMap<String, String> = BTreeMap::new();
    let mut thread_src_map: BTreeMap<String, Vec<String>> = BTreeMap::new();

    if let Some(ws) = ws {
        for (sid, src) in &ws.library.index.sources {
            let low = sid.to_ascii_lowercase();
            known_keys.insert(low.clone());
            lib_key_map.entry(low).or_default().push(sid.clone());
            if let Some(ref bib) = src.bibtex {
                for bk in extract_bibtex_cite_keys(bib) {
                    let bk_low = bk.to_ascii_lowercase();
                    known_keys.insert(bk_low.clone());
                    let entry = lib_key_map.entry(bk_low).or_default();
                    if !entry.contains(sid) {
                        entry.push(sid.clone());
                    }
                }
            }
        }
        for (mount, m) in &ws.spools.config.spools {
            let mut candidates = vec![
                mount.clone(),
                format!("spool-{}", m.pack_name),
                format!("spool-{mount}"),
            ];
            let mut canonical_key = format!("spool-{}", m.pack_name);
            if let Ok(Some(reader)) = crate::spool::open_mounted_spool(&ws.spools, mount) {
                let mf = reader.manifest();
                canonical_key = mf.effective_cite_key();
                candidates.push(canonical_key.clone());
                if let Some(ref bib) = mf.bibtex {
                    candidates.extend(extract_bibtex_cite_keys(bib));
                }
            }
            spool_canonical_keys.insert(mount.clone(), canonical_key);
            for ck in candidates {
                let low = ck.to_ascii_lowercase();
                if low.is_empty() {
                    continue;
                }
                known_keys.insert(low.clone());
                let entry = spool_key_map.entry(low).or_default();
                if !entry.contains(mount) {
                    entry.push(mount.clone());
                }
            }
        }
        known_keys.extend(collect_local_bib_keys(
            ws, td, rel_path, bib_paths, is_typst,
        ));
    }

    let mut thread_cited_excerpts: BTreeMap<&'a str, BTreeSet<&'a str>> = BTreeMap::new();
    let thread_iter: Vec<&'a ThreadData> = if let Some(td) = td {
        vec![td]
    } else if let Some(ws) = ws {
        ws.threads.values().collect()
    } else {
        Vec::new()
    };
    for t in &thread_iter {
        for sid in t.sources.sources.keys() {
            let low = sid.to_ascii_lowercase();
            known_keys.insert(low.clone());
            let entry = thread_src_map.entry(low).or_default();
            if !entry.contains(sid) {
                entry.push(sid.clone());
            }
        }
        for card in t.claims.values() {
            for raw_src in &card.frontmatter.sources {
                if let (sid, Some(ex)) = parse_source_ref(raw_src) {
                    thread_cited_excerpts.entry(sid).or_default().insert(ex);
                }
            }
            if let Some(ref ae) = card.frontmatter.audited_excerpt
                && let (sid, Some(ex)) = parse_source_ref(ae)
            {
                thread_cited_excerpts.entry(sid).or_default().insert(ex);
            }
        }
    }

    CitationIndex {
        known_keys,
        lib_key_map,
        spool_key_map,
        spool_canonical_keys,
        thread_src_map,
        thread_cited_excerpts,
    }
}

fn audit_spool_citation(
    ws: &Workspace,
    mount: &str,
    canonical_key: Option<&str>,
    lno: usize,
    key: &str,
    reported: &mut BTreeSet<(&'static str, String)>,
    report: &mut ManuscriptPrecheckReport,
) {
    let Some(m) = ws.spools.get_mount(mount) else {
        return;
    };
    if let Some(canon) = canonical_key
        && !canon.is_empty()
        && !key.eq_ignore_ascii_case(canon)
        && reported.insert(("cite_key_alias", format!("{mount}:{key}")))
    {
        report.warnings.push(ManuscriptPrecheckFinding {
            code: "cite_key_alias".into(),
            message: format!(
                "Line {lno}: citation `{key}` resolves to spool `@{mount}`, but `references.bib` uses `{canon}`. Replace with `{canon}` so BibTeX resolves it."
            ),
        });
    }
    if !m.scan_flags.is_empty() && reported.insert(("flagged_spool", mount.to_string())) {
        report.warnings.push(ManuscriptPrecheckFinding {
            code: "flagged_source".into(),
            message: format!(
                "Line {lno}: cites spool `{key}` (`@{mount}`) which has {} scan flag(s): {}",
                m.scan_flags.len(),
                m.scan_flags.join("; ")
            ),
        });
    }
    if let Some(pf) = ws.spools.pins.get(mount)
        && !pf.suspect.is_empty()
        && reported.insert(("suspect_spool", mount.to_string()))
    {
        report.warnings.push(ManuscriptPrecheckFinding {
            code: "suspect_source_citation".into(),
            message: format!(
                "Line {lno}: cites spool `{key}` (`@{mount}`) which has {} suspect item(s) pinned.",
                pf.suspect.len()
            ),
        });
    }
    if m.trust == crate::model::SpoolTrust::Adopted
        && reported.insert(("adopted_spool", mount.to_string()))
    {
        report.warnings.push(ManuscriptPrecheckFinding {
            code: "unverified_source".into(),
            message: format!(
                "Line {lno}: cites spool `{key}` (`@{mount}`) with trust `adopted` (promote to `trusted` in Library or via `autocrank spool trust {mount}` to clear caveat)."
            ),
        });
    }
}

fn audit_library_source_citation(
    ws: &Workspace,
    sid: &str,
    lno: usize,
    key: &str,
    thread_cited_excerpts: &BTreeMap<&str, BTreeSet<&str>>,
    reported: &mut BTreeSet<(&'static str, String)>,
    report: &mut ManuscriptPrecheckReport,
) {
    let Some(src) = ws.library.index.sources.get(sid) else {
        return;
    };
    if !src.scan_flags.is_empty() && reported.insert(("flagged", sid.to_string())) {
        report.warnings.push(ManuscriptPrecheckFinding {
            code: "flagged_source".into(),
            message: format!(
                "Line {lno}: cites `{key}` (`{sid}`) which has {} import scan flag(s): {}",
                src.scan_flags.len(),
                src.scan_flags.join("; ")
            ),
        });
    }
    let ex_map = ws.library.excerpts.get(sid);
    let ex_total = ex_map.map_or(0, |m| m.len());
    let mut verified_ex = 0usize;
    let mut has_suspect = false;
    let mut has_erratum = false;
    let mut has_integrity_issue = false;
    let mut has_thread_draft_ex = false;
    let td_ex_set = thread_cited_excerpts.get(sid);
    if let Some(ex_map) = ex_map {
        for (ex_slug, ex_doc) in ex_map {
            has_suspect |= ex_doc.frontmatter.suspect;
            has_erratum |= ex_doc.frontmatter.has_erratum();
            match ws.library.effective_excerpt_status(sid, ex_slug) {
                EffectiveExcerptStatus::Verified => verified_ex += 1,
                EffectiveExcerptStatus::ModifiedAfterVerify
                | EffectiveExcerptStatus::UnreadableReceipt
                | EffectiveExcerptStatus::MissingReceipt => {
                    has_integrity_issue = true;
                }
                EffectiveExcerptStatus::Draft | EffectiveExcerptStatus::OcrUnverified => {
                    has_thread_draft_ex |=
                        td_ex_set.is_some_and(|set| set.contains(ex_slug.as_str()));
                }
                EffectiveExcerptStatus::Missing => {}
            }
        }
    }
    for (flag, code, desc) in [
        (has_suspect, "suspect_source_citation", "a suspect-flagged"),
        (
            has_erratum,
            "erratum_source_citation",
            "a confirmed erratum",
        ),
    ] {
        if flag && reported.insert((code, sid.to_string())) {
            report.warnings.push(ManuscriptPrecheckFinding {
                code: code.into(),
                message: format!(
                    "Line {lno}: cites `{key}` (`{sid}`) which has {desc} excerpt in Library."
                ),
            });
        }
    }
    let unverified_reason = if src.provenance.is_caveat_source() {
        Some(format!("provenance `{}`", src.provenance.label()))
    } else if has_integrity_issue {
        Some("unverified or modified excerpt receipt".to_string())
    } else if src.provenance.is_tainted() && verified_ex == 0 {
        Some(format!(
            "provenance `{}` with 0 verified excerpts",
            src.provenance.label()
        ))
    } else if ex_total > 0 && verified_ex == 0 {
        Some(format!("0/{ex_total} library excerpts verified"))
    } else if has_thread_draft_ex {
        Some("cites a draft/ocr_unverified excerpt in this thread".to_string())
    } else {
        None
    };
    if let Some(reason) = unverified_reason
        && reported.insert(("unverified", format!("lib:{sid}")))
    {
        report.warnings.push(ManuscriptPrecheckFinding {
            code: "unverified_source".into(),
            message: format!("Line {lno}: cites `{key}` (`{sid}`): {reason}."),
        });
    }
}

pub(super) fn check_citations_and_sources(
    raw: &str,
    body: &str,
    body_start_line: usize,
    rel_path: &str,
    ws: Option<&Workspace>,
    td: Option<&ThreadData>,
    report: &mut ManuscriptPrecheckReport,
) {
    let is_typst = rel_path.to_ascii_lowercase().ends_with(".typ");
    let (cites, bibitems, bib_paths) = if is_typst {
        let (c, bp) = extract_typst_citation_data(raw);
        (c, BTreeSet::new(), bp)
    } else {
        let ex = extract_tex_citation_data(raw, body, body_start_line);
        (ex.cites, ex.bibitems, ex.bib_paths)
    };
    if cites.is_empty() {
        return;
    }

    let idx = build_citation_index(bibitems, &bib_paths, rel_path, is_typst, ws, td);
    let mut reported: BTreeSet<(&'static str, String)> = BTreeSet::new();

    for (lno, key) in cites {
        let low = key.to_ascii_lowercase();
        if (ws.is_some() || td.is_some()) && !idx.known_keys.contains(&low) {
            if reported.insert(("unknown", low)) {
                report.warnings.push(ManuscriptPrecheckFinding {
                    code: "unknown_citation".into(),
                    message: format!(
                        "Line {lno}: citation `{key}` not found in `library/index.toml`, `spools.toml`, thread `sources.toml`, local `.bib`, or `\\bibitem`."
                    ),
                });
            }
            continue;
        }
        if let Some(ws) = ws
            && let Some(mounts) = idx.spool_key_map.get(&low)
        {
            for mount in mounts {
                let canon = idx.spool_canonical_keys.get(mount).map(String::as_str);
                audit_spool_citation(ws, mount, canon, lno, &key, &mut reported, report);
            }
        }
        if let Some(ws) = ws
            && let Some(sids) = idx.lib_key_map.get(&low)
        {
            for sid in sids {
                audit_library_source_citation(
                    ws,
                    sid,
                    lno,
                    &key,
                    &idx.thread_cited_excerpts,
                    &mut reported,
                    report,
                );
            }
        }
        if let Some(td) = td
            && let Some(tids) = idx.thread_src_map.get(&low)
        {
            for tid in tids {
                if let Some(entry) = td.sources.sources.get(tid)
                    && entry.provenance.is_tainted()
                    && reported.insert(("unverified", format!("thread:{tid}")))
                {
                    report.warnings.push(ManuscriptPrecheckFinding {
                        code: "unverified_source".into(),
                        message: format!(
                            "Line {lno}: cites thread source `{key}` (`{tid}`): provenance `{}`.",
                            entry.provenance.label()
                        ),
                    });
                }
            }
        }
    }
}
