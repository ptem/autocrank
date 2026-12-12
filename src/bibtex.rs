use crate::library::{normalize_arxiv_id, normalize_doi};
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
        let raw = self.field("url")?;
        if (raw.starts_with("https://") || raw.starts_with("http://"))
            && !raw.bytes().any(|b| b <= 0x20 || b == 0x7f)
        {
            Some(raw.to_string())
        } else {
            None
        }
    }

    pub fn clean_isbn(&self) -> Option<String> {
        self.field("isbn").map(|s| format!("ISBN {s}"))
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

fn format_authors(raw: &str) -> String {
    let cleaned = clean_tex_text(raw);
    let people: Vec<String> = split_bibtex_and(&cleaned)
        .into_iter()
        .map(|p| normalize_person_name(p.trim()))
        .filter(|p| !p.is_empty())
        .collect();
    match people.len() {
        0 => String::new(),
        1 => people[0].clone(),
        2 => format!("{} & {}", people[0], people[1]),
        _ => format!("{} et al.", people[0]),
    }
}

fn split_bibtex_and(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let words: Vec<&str> = s.split_whitespace().collect();
    for w in words {
        if w.eq_ignore_ascii_case("and") {
            if !cur.trim().is_empty() {
                out.push(cur.trim().to_string());
                cur.clear();
            }
        } else {
            if !cur.is_empty() {
                cur.push(' ');
            }
            cur.push_str(w);
        }
    }
    if !cur.trim().is_empty() {
        out.push(cur.trim().to_string());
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
/// while preserving inline `$...$` math intact.
pub fn clean_tex_text(raw: &str) -> String {
    let chars: Vec<char> = raw.chars().collect();
    let mut out = String::with_capacity(raw.len());
    let mut i = 0usize;
    let mut in_math = false;
    while i < chars.len() {
        let c = chars[i];
        if c == '$' && (i == 0 || chars[i - 1] != '\\') {
            in_math = !in_math;
            out.push(c);
            i += 1;
            continue;
        }
        if in_math {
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
            if next.is_ascii_alphabetic() {
                let mut j = i + 1;
                while j < chars.len() && chars[j].is_ascii_alphabetic() {
                    j += 1;
                }
                let cmd: String = chars[i + 1..j].iter().collect();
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
}
