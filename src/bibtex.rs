use crate::identifiers::{normalize_arxiv_id, normalize_doi};
use crate::model::SourceKind;
use anyhow::{Result, bail};
use std::collections::BTreeMap;

const MAX_MACROS: usize = 256;
const MAX_VALUE_BYTES: usize = 65_536;
const MAX_ENTRIES: usize = 2_000;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BibEntry {
    pub entry_type: String,
    pub cite_key: String,
    pub fields: BTreeMap<String, String>,
    pub raw_bibtex: String,
}

impl BibEntry {
    pub fn field(&self, name: &str) -> Option<&str> {
        self.fields
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
    }

    pub fn infer_kind(&self) -> SourceKind {
        match self.entry_type.as_str() {
            "book" | "inbook" | "incollection" | "booklet" => SourceKind::Book,
            "article" | "inproceedings" | "proceedings" | "conference" | "phdthesis"
            | "mastersthesis" | "techreport" => SourceKind::Paper,
            "software" => SourceKind::Formal,
            "unpublished" => SourceKind::Notes,
            _ => {
                let text = format!(
                    "{} {}",
                    self.field("title").unwrap_or(""),
                    self.field("howpublished").unwrap_or("")
                )
                .to_ascii_lowercase();
                if text.contains("lecture note") || text.contains("slides") {
                    SourceKind::Notes
                } else if self.clean_arxiv_id().is_some()
                    && self.field("journal").is_none()
                    && self.field("booktitle").is_none()
                    && self.field("publisher").is_none()
                {
                    SourceKind::Arxiv
                } else {
                    SourceKind::Reference
                }
            }
        }
    }

    pub fn clean_doi(&self) -> Option<String> {
        self.field("doi").and_then(normalize_doi)
    }

    pub fn clean_arxiv_id(&self) -> Option<String> {
        if let Some(eprint) = self.field("eprint") {
            let prefix_ok = self
                .field("archiveprefix")
                .or_else(|| self.field("eprinttype"))
                .is_none_or(|p| p.eq_ignore_ascii_case("arxiv"));
            if prefix_ok && let Some(aid) = normalize_arxiv_id(eprint) {
                return Some(aid);
            }
        }
        if let Some(doi) = self.field("doi")
            && let Some(aid) = normalize_arxiv_id(doi)
        {
            return Some(aid);
        }
        if let Some(url) = self.field("url")
            && let Some(aid) = normalize_arxiv_id(url)
        {
            return Some(aid);
        }
        None
    }

    /// Strict `http(s)://` URL only (rejects `javascript:` and whitespace/control bytes).
    pub fn clean_url(&self) -> Option<String> {
        let raw = self.field("url")?.trim();
        crate::model::is_safe_http_url(raw).then(|| raw.to_string())
    }

    pub fn clean_isbn(&self) -> Option<String> {
        let raw = self.field("isbn")?.trim();
        let low = raw.to_ascii_lowercase();
        let rest = if let Some(after) = low.strip_prefix("isbn") {
            raw[raw.len() - after.len()..]
                .trim_start_matches(|c: char| c.is_ascii_whitespace() || c == ':' || c == '-')
                .trim()
        } else {
            raw
        };
        if rest.is_empty() {
            None
        } else {
            Some(format!("ISBN {rest}"))
        }
    }

    pub fn format_citation(&self) -> String {
        let authors_raw = self.field("author").or_else(|| self.field("editor"));
        let author_str = authors_raw.map(format_authors).unwrap_or_default();
        let title_str = self
            .field("title")
            .map(clean_tex_text)
            .filter(|s| !s.is_empty());
        let venue = self
            .field("journal")
            .or_else(|| self.field("journaltitle"))
            .or_else(|| self.field("booktitle"))
            .or_else(|| self.field("publisher"))
            .or_else(|| self.field("howpublished"))
            .map(clean_tex_text)
            .filter(|s| !s.is_empty());
        let volume = self.field("volume").map(clean_tex_text);
        let year = self
            .field("year")
            .or_else(|| self.field("date").and_then(|d| d.get(..4)))
            .map(clean_tex_text)
            .filter(|s| !s.is_empty());

        let mut parts = Vec::new();
        if !author_str.is_empty() {
            parts.push(author_str);
        }
        if let Some(t) = title_str {
            parts.push(t);
        }
        if let Some(v) = venue {
            if let Some(vol) = volume.filter(|s| !s.is_empty()) {
                parts.push(format!("{v} {vol}"));
            } else {
                parts.push(v);
            }
        }
        let base = if parts.is_empty() {
            self.cite_key.clone()
        } else {
            parts.join(", ")
        };
        match year {
            Some(y) => format!("{base} ({y})"),
            None => base,
        }
    }
}

fn default_month_macros() -> BTreeMap<String, String> {
    [
        ("jan", "January"),
        ("feb", "February"),
        ("mar", "March"),
        ("apr", "April"),
        ("may", "May"),
        ("jun", "June"),
        ("jul", "July"),
        ("aug", "August"),
        ("sep", "September"),
        ("oct", "October"),
        ("nov", "November"),
        ("dec", "December"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect()
}

struct Parser<'a> {
    src: &'a str,
    bytes: &'a [u8],
    pos: usize,
    macros: BTreeMap<String, String>,
}

impl<'a> Parser<'a> {
    fn new(src: &'a str) -> Self {
        Self {
            src,
            bytes: src.as_bytes(),
            pos: 0,
            macros: default_month_macros(),
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if b.is_ascii_whitespace() {
                self.pos += 1;
            } else if b == b'%' {
                while self.pos < self.bytes.len() && self.bytes[self.pos] != b'\n' {
                    self.pos += 1;
                }
            } else {
                break;
            }
        }
    }

    fn skip_top_level_to_at(&mut self) -> Option<usize> {
        while self.pos < self.bytes.len() {
            match self.bytes[self.pos] {
                b'%' => {
                    while self.pos < self.bytes.len() && self.bytes[self.pos] != b'\n' {
                        self.pos += 1;
                    }
                }
                b'@' => return Some(self.pos),
                _ => self.pos += 1,
            }
        }
        None
    }

    fn read_ident(&mut self) -> &'a str {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b':' | b'.' | b'+' | b'/') {
                self.pos += 1;
            } else {
                break;
            }
        }
        &self.src[start..self.pos]
    }

    fn read_cite_key(&mut self, close_delim: u8) -> &'a str {
        let start = self.pos;
        while let Some(b) = self.peek() {
            if b == b',' || b == close_delim || b.is_ascii_whitespace() {
                break;
            }
            self.pos += 1;
        }
        &self.src[start..self.pos]
    }

    fn skip_balanced_block(&mut self, open_delim: u8) -> Result<()> {
        let close_delim = if open_delim == b'(' { b')' } else { b'}' };
        let mut depth = 1usize;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            if b == b'\\' && self.pos < self.bytes.len() {
                self.pos += 1;
                continue;
            }
            if b == open_delim {
                depth += 1;
            } else if b == close_delim {
                depth -= 1;
                if depth == 0 {
                    return Ok(());
                }
            }
        }
        bail!(
            "unterminated BibTeX block (missing `{}`)",
            close_delim as char
        );
    }

    fn read_braced_value(&mut self) -> Result<String> {
        if self.peek() != Some(b'{') {
            bail!("expected `{{` in BibTeX value");
        }
        self.pos += 1;
        let start = self.pos;
        let mut depth = 1usize;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'\\' && self.pos + 1 < self.bytes.len() {
                self.pos += 2;
                continue;
            }
            if b == b'{' {
                depth += 1;
                self.pos += 1;
            } else if b == b'}' {
                depth -= 1;
                if depth == 0 {
                    let out = self.src[start..self.pos].to_string();
                    self.pos += 1;
                    return Ok(out);
                }
                self.pos += 1;
            } else {
                self.pos += 1;
            }
        }
        bail!("unterminated `{{...}}` value in BibTeX");
    }

    fn read_quoted_value(&mut self) -> Result<String> {
        if self.peek() != Some(b'"') {
            bail!("expected `\"` in BibTeX value");
        }
        self.pos += 1;
        let start = self.pos;
        let mut brace_depth = 0usize;
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            if b == b'\\' && self.pos + 1 < self.bytes.len() {
                self.pos += 2;
                continue;
            }
            if b == b'{' {
                brace_depth += 1;
                self.pos += 1;
            } else if b == b'}' {
                brace_depth = brace_depth.saturating_sub(1);
                self.pos += 1;
            } else if b == b'"' && brace_depth == 0 {
                let out = self.src[start..self.pos].to_string();
                self.pos += 1;
                return Ok(out);
            } else {
                self.pos += 1;
            }
        }
        bail!("unterminated quoted value in BibTeX");
    }

    fn read_value(&mut self) -> Result<String> {
        let mut combined = String::new();
        loop {
            self.skip_ws();
            let part = match self.peek() {
                Some(b'{') => self.read_braced_value()?,
                Some(b'"') => self.read_quoted_value()?,
                Some(_) => {
                    let tok = self.read_ident();
                    if tok.is_empty() {
                        bail!("unexpected token in BibTeX value at byte {}", self.pos);
                    }
                    let key = tok.to_ascii_lowercase();
                    self.macros
                        .get(&key)
                        .cloned()
                        .unwrap_or_else(|| tok.to_string())
                }
                None => bail!("unexpected end of input in BibTeX value"),
            };
            if combined.len().saturating_add(part.len()) > MAX_VALUE_BYTES {
                bail!("BibTeX field value exceeds {MAX_VALUE_BYTES} byte safety limit");
            }
            combined.push_str(&part);
            self.skip_ws();
            if self.peek() == Some(b'#') {
                self.pos += 1;
                continue;
            }
            break;
        }
        Ok(combined)
    }

    fn parse_all(&mut self) -> Result<Vec<BibEntry>> {
        let mut entries = Vec::new();
        while let Some(entry_start) = self.skip_top_level_to_at() {
            self.pos = entry_start + 1;
            self.skip_ws();
            let raw_type = self.read_ident();
            if raw_type.is_empty() {
                continue;
            }
            let entry_type = raw_type.to_ascii_lowercase();
            self.skip_ws();
            let Some(open_delim) = self.peek().filter(|&b| b == b'{' || b == b'(') else {
                continue;
            };
            let close_delim = if open_delim == b'(' { b')' } else { b'}' };
            self.pos += 1;

            if matches!(entry_type.as_str(), "comment" | "preamble") {
                self.skip_balanced_block(open_delim)?;
                continue;
            }

            if entry_type == "string" {
                self.skip_ws();
                let name = self.read_ident().to_ascii_lowercase();
                self.skip_ws();
                if self.peek() != Some(b'=') {
                    bail!("expected `=` in @string macro `{name}`");
                }
                self.pos += 1;
                let val = self.read_value()?;
                self.skip_ws();
                if self.peek() != Some(close_delim) {
                    bail!(
                        "expected `{}` closing @string `{name}`",
                        close_delim as char
                    );
                }
                self.pos += 1;
                if self.macros.len() < MAX_MACROS {
                    self.macros.insert(name, val);
                }
                continue;
            }

            if entries.len() >= MAX_ENTRIES {
                bail!("BibTeX input exceeds maximum of {MAX_ENTRIES} entries");
            }

            self.skip_ws();
            let cite_key = self.read_cite_key(close_delim).trim().to_string();
            if cite_key.is_empty() {
                bail!("BibTeX `@{entry_type}` entry is missing a citation key");
            }
            self.skip_ws();
            let mut fields = BTreeMap::new();
            if self.peek() == Some(b',') {
                self.pos += 1;
                loop {
                    self.skip_ws();
                    if self.peek() == Some(close_delim) {
                        self.pos += 1;
                        break;
                    }
                    let field_name = self.read_ident().to_ascii_lowercase();
                    if field_name.is_empty() {
                        bail!(
                            "malformed field in BibTeX entry `{cite_key}` at byte {}",
                            self.pos
                        );
                    }
                    self.skip_ws();
                    if self.peek() != Some(b'=') {
                        bail!(
                            "expected `=` after field `{field_name}` in BibTeX entry `{cite_key}`"
                        );
                    }
                    self.pos += 1;
                    let val = self.read_value()?;
                    fields.insert(field_name.clone(), val);
                    self.skip_ws();
                    match self.peek() {
                        Some(b',') => {
                            self.pos += 1;
                        }
                        Some(b) if b == close_delim => {
                            self.pos += 1;
                            break;
                        }
                        _ => {
                            bail!(
                                "expected `,` or `{}` after field `{field_name}` in BibTeX entry `{cite_key}`",
                                close_delim as char
                            );
                        }
                    }
                }
            } else if self.peek() == Some(close_delim) {
                self.pos += 1;
            } else {
                bail!(
                    "expected `,` or `{}` after citation key `{cite_key}`",
                    close_delim as char
                );
            }

            let raw_bibtex = self.src[entry_start..self.pos].trim().to_string();
            entries.push(BibEntry {
                entry_type,
                cite_key,
                fields,
                raw_bibtex,
            });
        }
        Ok(entries)
    }
}

/// True iff `input` contains any top-level BibTeX `@preamble` directive (including whitespace or
/// `%` comments between `@` and `preamble`, such as `@ preamble{...}` or `@%\npreamble(...)`).
pub fn bibtex_has_preamble_directive(input: &str) -> bool {
    let norm = input
        .strip_prefix('\u{feff}')
        .unwrap_or(input)
        .replace("\r\n", "\n");
    let mut parser = Parser::new(&norm);
    while let Some(entry_start) = parser.skip_top_level_to_at() {
        parser.pos = entry_start + 1;
        parser.skip_ws();
        let raw_type = parser.read_ident();
        if raw_type.is_empty() {
            continue;
        }
        let entry_type = raw_type.to_ascii_lowercase();
        parser.skip_ws();
        let Some(open_delim) = parser.peek().filter(|&b| b == b'{' || b == b'(') else {
            continue;
        };
        if entry_type == "preamble" {
            return true;
        }
        parser.pos += 1;
        if parser.skip_balanced_block(open_delim).is_err() {
            // Malformed entry block after `@`: fail conservative if any `@` + `preamble` exists.
            break;
        }
    }
    false
}

/// Quick syntactic check for whether a pasted snippet starts with a BibTeX `@type{` / `@type(` entry.
pub fn looks_like_bibtex(raw: &str) -> bool {
    let stripped = raw.strip_prefix('\u{feff}').unwrap_or(raw);
    for line in stripped.lines() {
        let t = line.trim();
        if t.is_empty() || t.starts_with('%') {
            continue;
        }
        let Some(rest) = t.strip_prefix('@') else {
            return false;
        };
        let rest = rest.trim_start();
        let ident_len = rest.bytes().take_while(|b| b.is_ascii_alphabetic()).count();
        if ident_len == 0 {
            return false;
        }
        let after = rest[ident_len..].trim_start();
        return after.starts_with('{') || after.starts_with('(');
    }
    false
}

/// Parse one or more BibTeX entries from a `.bib` file or pasted snippet.
pub fn parse_bibtex(input: &str) -> Result<Vec<BibEntry>> {
    let norm = input
        .strip_prefix('\u{feff}')
        .unwrap_or(input)
        .replace("\r\n", "\n");
    let mut parser = Parser::new(&norm);
    let entries = parser.parse_all()?;
    if entries.is_empty() {
        bail!("no BibTeX entries found (expected `@article{{...}}`, `@book{{...}}`, etc.)");
    }
    Ok(entries)
}

/// Resilient, lightweight BibTeX citation-key extractor for offline manuscript prechecks.
/// Skips `%` comments and `@comment`/`@preamble`/`@string` directives, avoids field-map
/// allocations, imposes no 2,000-entry cap, and recovers past single-entry syntax quirks.
pub(crate) fn extract_bibtex_cite_keys(input: &str) -> Vec<String> {
    let src = input.strip_prefix('\u{feff}').unwrap_or(input);
    let bytes = src.as_bytes();
    let len = bytes.len();
    let mut keys = Vec::new();
    let mut i = 0usize;

    while i < len {
        if bytes[i] == b'%' {
            while i < len && bytes[i] != b'\n' {
                i += 1;
            }
            continue;
        }
        if bytes[i] != b'@' {
            i += 1;
            continue;
        }
        i += 1;
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        let type_start = i;
        while i < len && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_' || bytes[i] == b'-')
        {
            i += 1;
        }
        if i == type_start {
            continue;
        }
        let etype = &src[type_start..i];
        while i < len && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if i >= len || (bytes[i] != b'{' && bytes[i] != b'(') {
            continue;
        }
        let open = bytes[i];
        let close = if open == b'{' { b'}' } else { b')' };
        i += 1;

        let is_meta = etype.eq_ignore_ascii_case("comment")
            || etype.eq_ignore_ascii_case("preamble")
            || etype.eq_ignore_ascii_case("string");
        if !is_meta {
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            let key_start = i;
            while i < len
                && !bytes[i].is_ascii_whitespace()
                && bytes[i] != b','
                && bytes[i] != close
                && bytes[i] != b'{'
                && bytes[i] != b'}'
            {
                i += 1;
            }
            let key = src[key_start..i].trim();
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            if !key.is_empty() && i < len && (bytes[i] == b',' || bytes[i] == close) {
                keys.push(key.to_string());
            }
        }

        // Skip balanced entry body so nested `@` inside field values (e.g. emails) are ignored.
        let mut depth = 1usize;
        let mut in_quotes = false;
        while i < len && depth > 0 {
            let b = bytes[i];
            if b == b'\\' && i + 1 < len {
                i += 2;
                continue;
            }
            if b == b'"' && depth == 1 {
                in_quotes = !in_quotes;
            } else if !in_quotes {
                if b == open {
                    depth += 1;
                } else if b == close {
                    depth -= 1;
                }
            }
            i += 1;
        }
    }
    keys
}

fn is_top_level_braced(s: &str) -> bool {
    let trimmed = s.trim();
    if !(trimmed.starts_with('{') && trimmed.ends_with('}')) {
        return false;
    }
    let bytes = trimmed.as_bytes();
    let mut depth = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\' && i + 1 < bytes.len() {
            i += 2;
            continue;
        }
        match bytes[i] {
            b'{' => depth += 1,
            b'}' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return i + 1 == bytes.len();
                }
            }
            _ => {}
        }
        i += 1;
    }
    false
}

pub fn format_authors(raw: &str) -> String {
    let people = extract_author_names(raw);
    match people.len() {
        0 => String::new(),
        1 => people[0].clone(),
        2 => format!("{} & {}", people[0], people[1]),
        _ => format!("{} et al.", people[0]),
    }
}

/// Parse BibTeX `and`-separated author names into normalized `"First Last"` (or corporate) strings.
pub fn extract_author_names(raw: &str) -> Vec<String> {
    split_bibtex_and(raw)
        .into_iter()
        .filter_map(|piece| {
            let trimmed = piece.trim();
            if trimmed.is_empty() {
                return None;
            }
            let corporate = is_top_level_braced(trimmed);
            let cleaned = clean_tex_text(trimmed);
            if cleaned.is_empty() {
                return None;
            }
            if corporate {
                Some(cleaned)
            } else {
                Some(normalize_person_name(&cleaned))
            }
        })
        .collect()
}

/// Split a BibTeX author/editor list on whitespace-bounded case-insensitive `and`
/// ONLY at brace depth 0 so corporate authors like `{Algebra and Number Theory Group}` stay intact.
fn split_bibtex_and(s: &str) -> Vec<String> {
    let bytes = s.as_bytes();
    let len = bytes.len();
    let mut out = Vec::new();
    let mut seg_start = 0usize;
    let mut depth = 0usize;
    let mut i = 0usize;

    while i < len {
        if bytes[i] == b'\\' && i + 1 < len {
            i += 2;
            continue;
        }
        match bytes[i] {
            b'{' => {
                depth += 1;
                i += 1;
                continue;
            }
            b'}' => {
                depth = depth.saturating_sub(1);
                i += 1;
                continue;
            }
            _ => {}
        }
        if depth == 0
            && i > 0
            && bytes[i - 1].is_ascii_whitespace()
            && i + 3 < len
            && bytes[i..i + 3].eq_ignore_ascii_case(b"and")
            && bytes[i + 3].is_ascii_whitespace()
        {
            let seg = s[seg_start..i].trim();
            if !seg.is_empty() {
                out.push(seg.to_string());
            }
            i += 3;
            while i < len && bytes[i].is_ascii_whitespace() {
                i += 1;
            }
            seg_start = i;
            continue;
        }
        i += 1;
    }
    let tail = s[seg_start..].trim();
    if !tail.is_empty() {
        out.push(tail.to_string());
    }
    out
}

fn normalize_person_name(person: &str) -> String {
    if let Some((last, first)) = person.split_once(',') {
        let l = last.trim();
        let f = first.trim();
        if !l.is_empty() && !f.is_empty() {
            return format!("{f} {l}");
        }
    }
    person.to_string()
}

fn apply_tex_accent(accent: char, base: char) -> Option<char> {
    match (accent, base) {
        ('\'', 'a') => Some('á'),
        ('\'', 'e') => Some('é'),
        ('\'', 'i') => Some('í'),
        ('\'', 'o') => Some('ó'),
        ('\'', 'u') => Some('ú'),
        ('\'', 'y') => Some('ý'),
        ('\'', 'c') => Some('ć'),
        ('\'', 'n') => Some('ń'),
        ('\'', 's') => Some('ś'),
        ('\'', 'z') => Some('ź'),
        ('\'', 'A') => Some('Á'),
        ('\'', 'E') => Some('É'),
        ('\'', 'I') => Some('Í'),
        ('\'', 'O') => Some('Ó'),
        ('\'', 'U') => Some('Ú'),
        ('`', 'a') => Some('à'),
        ('`', 'e') => Some('è'),
        ('`', 'i') => Some('ì'),
        ('`', 'o') => Some('ò'),
        ('`', 'u') => Some('ù'),
        ('`', 'A') => Some('À'),
        ('`', 'E') => Some('È'),
        ('"', 'a') => Some('ä'),
        ('"', 'e') => Some('ë'),
        ('"', 'i') => Some('ï'),
        ('"', 'o') => Some('ö'),
        ('"', 'u') => Some('ü'),
        ('"', 'y') => Some('ÿ'),
        ('"', 'A') => Some('Ä'),
        ('"', 'E') => Some('Ë'),
        ('"', 'O') => Some('Ö'),
        ('"', 'U') => Some('Ü'),
        ('^', 'a') => Some('â'),
        ('^', 'e') => Some('ê'),
        ('^', 'i') => Some('î'),
        ('^', 'o') => Some('ô'),
        ('^', 'u') => Some('û'),
        ('~', 'a') => Some('ã'),
        ('~', 'n') => Some('ñ'),
        ('~', 'o') => Some('õ'),
        ('~', 'N') => Some('Ñ'),
        ('c', 'c') => Some('ç'),
        ('c', 'C') => Some('Ç'),
        ('c', 's') => Some('ş'),
        ('v', 'c') => Some('č'),
        ('v', 's') => Some('š'),
        ('v', 'z') => Some('ž'),
        ('v', 'r') => Some('ř'),
        ('v', 'C') => Some('Č'),
        ('v', 'S') => Some('Š'),
        ('v', 'Z') => Some('Ž'),
        ('H', 'o') => Some('ő'),
        ('H', 'u') => Some('ű'),
        ('u', 'a') => Some('ă'),
        ('=', 'a') => Some('ā'),
        ('=', 'e') => Some('ē'),
        ('=', 'o') => Some('ō'),
        ('=', 'u') => Some('ū'),
        _ => None,
    }
}

/// Clean common BibTeX accents and protective braces for human-readable display citations
/// while preserving inline `$...$` and display `$$...$$` math intact.
pub fn clean_tex_text(raw: &str) -> String {
    #[derive(Clone, Copy, PartialEq, Eq)]
    enum MathMode {
        None,
        Inline,
        Display,
    }

    let chars: Vec<char> = raw.chars().collect();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0usize;
    let mut math_mode = MathMode::None;
    while i < chars.len() {
        let c = chars[i];
        if c == '$' {
            let mut bs = 0usize;
            let mut k = i;
            while k > 0 && chars[k - 1] == '\\' {
                bs += 1;
                k -= 1;
            }
            if bs.is_multiple_of(2) {
                let is_double = i + 1 < chars.len() && chars[i + 1] == '$';
                match (math_mode, is_double) {
                    (MathMode::None, true) => {
                        math_mode = MathMode::Display;
                        out.push_str("$$");
                        i += 2;
                    }
                    (MathMode::Display, true) => {
                        math_mode = MathMode::None;
                        out.push_str("$$");
                        i += 2;
                    }
                    (MathMode::None, false) => {
                        math_mode = MathMode::Inline;
                        out.push('$');
                        i += 1;
                    }
                    (MathMode::Inline, _) => {
                        math_mode = MathMode::None;
                        out.push('$');
                        i += 1;
                    }
                    (MathMode::Display, false) => {
                        out.push('$');
                        i += 1;
                    }
                }
                continue;
            }
        }
        if math_mode != MathMode::None {
            out.push(c);
            i += 1;
            continue;
        }
        if c == '\\' && i + 1 < chars.len() {
            let next = chars[i + 1];
            // Single-symbol accents: \'e, \"o, \`a, \^o, \~n, \=a
            if matches!(next, '\'' | '`' | '"' | '^' | '~' | '=') {
                let mut j = i + 2;
                let braced = j < chars.len() && chars[j] == '{';
                if braced {
                    j += 1;
                }
                // Handle \i (dotless i) inside accents like \'{\i}
                let base_opt = if j + 1 < chars.len() && chars[j] == '\\' && chars[j + 1] == 'i' {
                    j += 2;
                    Some('i')
                } else if j < chars.len() {
                    let b = chars[j];
                    j += 1;
                    Some(b)
                } else {
                    None
                };
                if braced && j < chars.len() && chars[j] == '}' {
                    j += 1;
                }
                if let Some(base) = base_opt
                    && let Some(ch) = apply_tex_accent(next, base)
                {
                    out.push(ch);
                    i = j;
                    continue;
                }
            }
            // Letter commands: \c{c}, \v{s}, \H{o}, \u{a}, \l, \L, \o, \O, \ss, \ae, \AE, \oe, \OE, \aa, \AA
            // and formatting wrappers like \emph{...}, \textit{...}, \textbf{...}.
            if next.is_ascii_alphabetic() {
                let mut j = i + 1;
                while j < chars.len() && chars[j].is_ascii_alphabetic() {
                    j += 1;
                }
                let cmd: String = chars[i + 1..j].iter().collect();
                if matches!(
                    cmd.as_str(),
                    "emph"
                        | "textit"
                        | "textbf"
                        | "textrm"
                        | "text"
                        | "texttt"
                        | "textsc"
                        | "textup"
                        | "textsl"
                        | "underline"
                        | "mbox"
                ) {
                    let mut k = j;
                    while k < chars.len() && chars[k].is_ascii_whitespace() {
                        k += 1;
                    }
                    i = if k < chars.len() && chars[k] == '{' {
                        k
                    } else {
                        j
                    };
                    continue;
                }
                if matches!(cmd.as_str(), "c" | "v" | "H" | "u") {
                    let mut k = j;
                    while k < chars.len() && chars[k].is_ascii_whitespace() {
                        k += 1;
                    }
                    let braced = k < chars.len() && chars[k] == '{';
                    if braced {
                        k += 1;
                    }
                    if k < chars.len() {
                        let base = chars[k];
                        k += 1;
                        if braced && k < chars.len() && chars[k] == '}' {
                            k += 1;
                        }
                        if let Some(accent) = cmd.chars().next()
                            && let Some(ch) = apply_tex_accent(accent, base)
                        {
                            out.push(ch);
                            i = k;
                            continue;
                        }
                    }
                }
                let special = match cmd.as_str() {
                    "l" => Some("ł"),
                    "L" => Some("Ł"),
                    "o" => Some("ø"),
                    "O" => Some("Ø"),
                    "ss" => Some("ß"),
                    "ae" => Some("æ"),
                    "AE" => Some("Æ"),
                    "oe" => Some("œ"),
                    "OE" => Some("Œ"),
                    "aa" => Some("å"),
                    "AA" => Some("Å"),
                    _ => None,
                };
                if let Some(rep) = special {
                    out.push_str(rep);
                    if j < chars.len() && chars[j] == ' ' {
                        j += 1;
                    }
                    i = j;
                    continue;
                }
            }
            if matches!(next, '&' | '%' | '_' | '#' | '$') {
                out.push(next);
                i += 2;
                continue;
            }
        }
        if c == '{' || c == '}' {
            i += 1;
            continue;
        }
        if c == '~' {
            out.push(' ');
            i += 1;
            continue;
        }
        out.push(c);
        i += 1;
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Ensure every `{` and `}` inside a BibTeX `{...}` field value is strictly balanced (remembering
/// that BibTeX counts literal `{` and `}` even when preceded by `\`). Any unmatched `{` or `}` is
/// replaced with `\textbraceleft ` or `\textbraceright ` so re-parsing and BibTeX compilation
/// never see a premature brace breakout.
pub fn balance_bibtex_braces(raw: &str) -> String {
    let chars: Vec<char> = raw.chars().collect();
    let mut open_stack: Vec<usize> = Vec::new();
    let mut replace_idx: Vec<bool> = vec![false; chars.len()];
    for (i, &c) in chars.iter().enumerate() {
        if c == '{' {
            open_stack.push(i);
        } else if c == '}' && open_stack.pop().is_none() {
            replace_idx[i] = true;
        }
    }
    for unmatched_open in open_stack {
        replace_idx[unmatched_open] = true;
    }
    let mut out = String::with_capacity(raw.len() + 16);
    let mut i = 0usize;
    while i < chars.len() {
        let c = chars[i];
        if c == '\r' || c == '\n' {
            out.push(' ');
            i += 1;
            continue;
        }
        if c == '\\'
            && i + 1 < chars.len()
            && replace_idx[i + 1]
            && matches!(chars[i + 1], '{' | '}')
        {
            // Drop the escaping backslash right before an unmatched brace we are replacing.
            i += 1;
            continue;
        }
        if replace_idx[i] {
            if c == '{' {
                out.push_str("\\textbraceleft ");
            } else {
                out.push_str("\\textbraceright ");
            }
        } else if !c.is_control() {
            out.push(c);
        }
        i += 1;
    }
    out
}

/// Format a parsed BibTeX entry with safe, macro-expanded, brace-balanced `{...}` fields so
/// exported `.bib` files always round-trip cleanly through `parse_bibtex` and BibTeX/Biber.
pub fn format_bibtex_entry_safe(
    entry_type: &str,
    cite_key: &str,
    fields: &BTreeMap<String, String>,
) -> String {
    let clean_type: String = entry_type
        .chars()
        .filter(|c| c.is_ascii_alphabetic())
        .collect();
    let etype = if clean_type.is_empty() {
        "misc"
    } else {
        clean_type.as_str()
    };
    let clean_key: String = cite_key
        .chars()
        .filter(|c| {
            !c.is_whitespace() && !c.is_control() && !matches!(c, ',' | '{' | '}' | '(' | ')' | '%')
        })
        .collect();
    let key = if clean_key.is_empty() {
        "entry"
    } else {
        clean_key.as_str()
    };
    let mut out = format!("@{etype}{{{key},\n");
    for (k, v) in fields {
        let clean_field: String = k
            .chars()
            .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
            .collect();
        if clean_field.is_empty() {
            continue;
        }
        let safe_val = balance_bibtex_braces(v);
        out.push_str(&format!("  {clean_field} = {{{safe_val}}},\n"));
    }
    out.push('}');
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_mathscinet_and_crossref_bibtex_edge_cases() {
        let bib = r#"
@preamble{"\newcommand{\noop}[1]{}"}
@comment{ignored comment block}
@string{annals = "Ann. of Math."}

@article{Erdos1965,
  author = "P. Erd{\H{o}}s and K. G{\"o}del",
  title = "The {\"A}-genus, Poincar{\'e} duality, and {G}rothendieck's $\ell$-adic trace",
  journal = annals # " (2)",
  volume = 82,
  month = oct,
  year = 1965,
  doi = {10.2307/1970703},
  url = {javascript:alert(1)},
}

@book(Hartshorne1977,
  author = {Hartshorne, Robin},
  title = {Algebraic Geometry},
  publisher = {Springer-Verlag},
  year = 1977,
  isbn = {0-387-90244-9},
)
"#;
        let entries = parse_bibtex(bib).unwrap();
        assert_eq!(entries.len(), 2);

        let e0 = &entries[0];
        assert_eq!(e0.cite_key, "Erdos1965");
        assert_eq!(e0.infer_kind(), SourceKind::Paper);
        assert_eq!(e0.field("month"), Some("October"));
        assert_eq!(e0.field("journal"), Some("Ann. of Math. (2)"));
        assert_eq!(e0.clean_doi().as_deref(), Some("10.2307/1970703"));
        assert!(e0.clean_url().is_none(), "javascript: URL must be rejected");
        let cit0 = e0.format_citation();
        assert!(cit0.contains("P. Erdős & K. Gödel"), "got: {cit0}");
        assert!(cit0.contains("Ä-genus, Poincaré duality"), "got: {cit0}");
        assert!(cit0.contains("$\\ell$-adic"), "math preserved: {cit0}");
        assert!(cit0.contains("Ann. of Math. (2) 82 (1965)"), "got: {cit0}");

        let e1 = &entries[1];
        assert_eq!(e1.cite_key, "Hartshorne1977");
        assert_eq!(e1.infer_kind(), SourceKind::Book);
        let cit1 = e1.format_citation();
        assert!(cit1.contains("Robin Hartshorne"), "got: {cit1}");
        assert!(cit1.contains("Algebraic Geometry"), "got: {cit1}");
        assert!(cit1.contains("(1977)"), "got: {cit1}");
    }

    #[test]
    fn blocks_string_macro_expansion_bomb() {
        let mut bomb = String::from("@string{s0 = \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"}\n");
        for i in 1..20 {
            bomb.push_str(&format!("@string{{s{i} = s{} # s{}}}\n", i - 1, i - 1));
        }
        bomb.push_str("@misc{k, title = s19}\n");
        let err = parse_bibtex(&bomb).unwrap_err().to_string();
        assert!(err.contains("safety limit"), "unexpected error: {err}");
    }

    #[test]
    fn parse_bibtex_skips_percent_comments_with_at_signs_and_between_fields() {
        let bib = "\u{feff}% Encoding: UTF-8\n\
% Exported by user@uni.edu (March 2026)\n\
% @article{Phantom2020, title = {Should be ignored}}\n\
@article{Smith2025,\n\
  % inline field comment\n\
  author = {Alice Smith},\n\
  title = {100% Pure Algebra},\n\
  url = {https://example.org/a%20b},\n\
  year = {2025},\n\
}\n";
        let entries = parse_bibtex(bib).unwrap();
        assert_eq!(entries.len(), 1);
        let e = &entries[0];
        assert_eq!(e.cite_key, "Smith2025");
        assert_eq!(e.field("title"), Some("100% Pure Algebra"));
        assert_eq!(e.clean_url().as_deref(), Some("https://example.org/a%20b"));
    }

    #[test]
    fn bibtex_corporate_authors_tex_cleanup_isbn_arxiv_and_malformed_errors() {
        // 1. Braced corporate authors keep internal `and` and commas intact; `\emph`, `\textit`,
        //    `$$a_{10}$$`, `\'{\i}`, and ISBN prefix idempotence all work cleanly.
        let bib = r#"
@misc{Group2025,
  author = {{Algebra, Geometry, and Number Theory Group}},
  title = {A \emph{sharp} and \textit{uniform} bound for $$a_{10}$$ with Poincar\'{\i} accents},
  isbn = {ISBN: 0-387-90244-9},
  date = {2025-06-01},
}

@article{Many2024,
  editor = {Alice Alpha and Beta, Bob and {Carol and Dan Collective}},
  title = {\textbf{Spectral} \texttt{Gaps}},
  eprint = {2401.12345},
  archiveprefix = {arXiv},
}

@article{NonArxivEprint,
  author = {Zoe Zeta},
  eprint = {2401.12345},
  eprinttype = {hal},
  doi = {10.48550/arXiv.2402.54321},
}

@misc{UrlArxiv,
  url = {https://arxiv.org/abs/2403.11111v2},
}
"#;
        let entries = parse_bibtex(bib).unwrap();
        assert_eq!(entries.len(), 4);

        let g = &entries[0];
        let g_cit = g.format_citation();
        assert!(
            g_cit.starts_with("Algebra, Geometry, and Number Theory Group, "),
            "corporate author must not split on `and` or invert commas: {g_cit}"
        );
        assert!(
            g_cit.contains("A sharp and uniform bound for $$a_{10}$$ with Poincari")
                || g_cit.contains("A sharp and uniform bound for $$a_{10}$$ with Poincarí"),
            "formatting commands and display math must clean properly: {g_cit}"
        );
        assert!(g_cit.contains("Poincarí"), "dotless i accent: {g_cit}");
        assert!(g_cit.contains("(2025)"), "date fallback year: {g_cit}");
        assert_eq!(g.clean_isbn().as_deref(), Some("ISBN 0-387-90244-9"));

        let m = &entries[1];
        assert_eq!(m.clean_arxiv_id().as_deref(), Some("2401.12345"));
        assert!(
            m.format_citation()
                .starts_with("Alice Alpha et al., Spectral Gaps"),
            "3+ editors format with et al.: {}",
            m.format_citation()
        );

        let na = &entries[2];
        assert_eq!(
            na.clean_arxiv_id().as_deref(),
            Some("2402.54321"),
            "non-arXiv eprinttype must skip eprint and fall back to arXiv DOI"
        );

        let ua = &entries[3];
        assert_eq!(ua.clean_arxiv_id().as_deref(), Some("2403.11111v2"));
        assert_eq!(
            ua.format_citation(),
            "UrlArxiv",
            "entry without author/title/venue/year falls back to cite key"
        );

        // 2. Direct helper checks (`clean_tex_text`, `clean_isbn` variants, corporate + person mix).
        assert_eq!(
            format_authors("{Stacks Project, Authors} and Smith, Jane"),
            "Stacks Project, Authors & Jane Smith"
        );
        assert_eq!(
            clean_tex_text(r"\underline{Hello} \textsc{World} $$x_{12} + y^{34}$$ $z_{9}$"),
            "Hello World $$x_{12} + y^{34}$$ $z_{9}$"
        );

        // 3. Malformed BibTeX error paths.
        for bad in [
            "",
            "@article{, title = {Missing Key}}",
            "@article{K, title = {Unterminated}",
            "@article{K, title = \"Unterminated}",
            "@comment{unterminated comment",
            "@article{K, title {Missing Equals}}",
            "@article{K, title = {A} year = {2020}}",
        ] {
            assert!(
                parse_bibtex(bad).is_err(),
                "malformed BibTeX must return Err: {bad:?}"
            );
        }

        // 4. `MAX_MACROS` cap ignores macros defined past the table limit rather than growing unboundedly.
        let mut too_many_macros = String::new();
        for i in 0..=MAX_MACROS {
            too_many_macros.push_str(&format!("@string{{m{i} = \"expanded-{i}\"}}\n"));
        }
        too_many_macros.push_str(&format!("@misc{{k, title = m0, note = m{MAX_MACROS}}}\n"));
        let capped = parse_bibtex(&too_many_macros).unwrap();
        assert_eq!(capped[0].field("title"), Some("expanded-0"));
        assert_eq!(
            capped[0].field("note"),
            Some(format!("m{MAX_MACROS}").as_str()),
            "macro beyond MAX_MACROS must not be inserted into macro table"
        );

        // 5. `MAX_ENTRIES` cap.
        let mut too_many_entries = String::new();
        for i in 0..=MAX_ENTRIES {
            too_many_entries.push_str(&format!("@misc{{k{i}, title = {{t}}}}\n"));
        }
        assert!(parse_bibtex(&too_many_entries).is_err());
    }

    #[test]
    fn format_bibtex_entry_safe_balances_unmatched_braces_and_roundtrips() {
        let bib = r#"
@string{fullj = "Annals of Mathematics"}
@article{UnbalQuote2025,
  title = "Half-open interval [0, 1} in BibTeX quoted value",
  journal = fullj,
  year = 2025
}
"#;
        let entries = parse_bibtex(bib).unwrap();
        assert_eq!(entries.len(), 1);
        let formatted = format_bibtex_entry_safe(
            &entries[0].entry_type,
            &entries[0].cite_key,
            &entries[0].fields,
        );
        assert!(formatted.contains("Annals of Mathematics"), "{formatted}");
        let reparsed = parse_bibtex(&formatted)
            .expect("safe-formatted BibTeX with unmatched quote brace must re-parse cleanly");
        assert_eq!(reparsed.len(), 1);
        assert_eq!(reparsed[0].field("journal"), Some("Annals of Mathematics"));

        assert!(bibtex_has_preamble_directive(
            "@ preamble{\"\\\\def\\\\x{1}\"}\n@article{k1, title = {Clean}}"
        ));
        assert!(bibtex_has_preamble_directive(
            "@% sneak\npreamble(\"\\\\def\\\\x{1}\")\n@article{k1, title = {Clean}}"
        ));
        assert!(!bibtex_has_preamble_directive(
            "@article{k1, title = {About @preamble in prose}}"
        ));
    }
}
