use super::schema::*;
use crate::model::SpoolTaintEntry;
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OpenFlags, OptionalExtension, config::DbConfig, limits::Limit, params};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::Duration;

/// Immutable metadata and thread-safe derived caches shared across pooled read-only connections
/// to the same `.spool` blob.
pub struct SpoolShared {
    manifest: SpoolManifest,
    has_item_rank: bool,
    item_rank_v2: bool,
    fts_contentless_v2: bool,
    has_scope_expanded_tex: bool,
    has_scope_expanded_typst: bool,
    has_vendored: bool,
    max_in_degree: usize,
    exported_count: OnceLock<usize>,
    unfiltered_facets: OnceLock<SpoolFacets>,
    unfiltered_browse: OnceLock<(usize, Vec<SpoolSearchHit>)>,
}

/// Lightweight manifest summary read with `mmap_size = 0` and zero table scans (used by
/// `spool store list` and `GET /api/spools/store` so multi-GB blobs never stall or get hidden).
#[derive(Debug, Clone)]
pub struct ManifestOnlyInfo {
    pub manifest: SpoolManifest,
    pub item_count: Option<usize>,
    pub compatible: bool,
    pub compat_error: Option<String>,
}

/// Read-only, hardened SQLite reader for a single `.spool` file.
pub struct SpoolReader {
    conn: Connection,
    shared: Arc<SpoolShared>,
}

/// Return true if an error chain originated from `sqlite3_interrupt` (`SQLITE_INTERRUPT`).
pub fn is_sqlite_interrupted(err: &anyhow::Error) -> bool {
    err.chain().any(|cause| {
        cause
            .downcast_ref::<rusqlite::Error>()
            .and_then(|e| e.sqlite_error_code())
            == Some(rusqlite::ErrorCode::OperationInterrupted)
    })
}

#[derive(Debug, Clone)]
pub struct SpoolLintRow {
    pub id: String,
    pub title: String,
    pub statement: String,
    pub proof: String,
    pub notes: String,
}

fn sqlite_immutable_ro_uri(path: &Path) -> Result<String> {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let raw = abs.to_string_lossy();
    let mut encoded = String::with_capacity(raw.len() + 32);
    encoded.push_str("file:");
    for ch in raw.chars() {
        match ch {
            '?' => encoded.push_str("%3F"),
            '#' => encoded.push_str("%23"),
            '%' => encoded.push_str("%25"),
            _ => encoded.push(ch),
        }
    }
    encoded.push_str("?mode=ro&immutable=1");
    Ok(encoded)
}

const FTS_RERANK_POOL: usize = 600;
const FTS_EXACT_FACET_CAP: usize = FTS_RERANK_POOL;
const FTS_BOUNDED_FACET_SAMPLE: usize = 600;
const LARGE_SPOOL_SUGGEST_THRESHOLD: usize = 25_000;

fn is_high_freq_stopword(tok: &str) -> bool {
    matches!(
        tok,
        "a" | "an"
            | "and"
            | "as"
            | "at"
            | "be"
            | "by"
            | "for"
            | "if"
            | "in"
            | "is"
            | "it"
            | "let"
            | "of"
            | "on"
            | "or"
            | "the"
            | "to"
            | "we"
    )
}

fn next_nocase_prefix_bound(prefix: &str) -> Option<(String, String)> {
    let lower = prefix.to_ascii_lowercase();
    if lower.is_empty() || !lower.is_ascii() {
        return None;
    }
    let mut upper = lower.as_bytes().to_vec();
    while let Some(last) = upper.pop() {
        if last < 0x7e {
            let next = last + 1;
            // Skip ASCII uppercase range (A..=Z) since COLLATE NOCASE folds uppercase to lowercase.
            let bumped = if next.is_ascii_uppercase() {
                b'['
            } else {
                next
            };
            upper.push(bumped);
            return String::from_utf8(upper).ok().map(|u| (lower, u));
        }
    }
    None
}

fn tally_facets_from_hits(hits: &[SpoolSearchHit]) -> SpoolFacets {
    let mut kind_map: BTreeMap<String, usize> = BTreeMap::new();
    let mut chap_map: BTreeMap<String, usize> = BTreeMap::new();
    for h in hits {
        *kind_map.entry(h.kind.clone()).or_insert(0) += 1;
        if !h.chapter.is_empty() {
            *chap_map.entry(h.chapter.clone()).or_insert(0) += 1;
        }
    }
    let mut kinds: Vec<(String, usize)> = kind_map.into_iter().collect();
    kinds.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    let mut chapters: Vec<(String, usize)> = chap_map.into_iter().collect();
    chapters.sort_by_key(|a| a.0.to_ascii_lowercase());
    chapters.truncate(500);
    SpoolFacets { kinds, chapters }
}

fn extract_statement_snippet(statement: &str, q_tokens: &[String]) -> String {
    let trimmed = statement.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    let chars: Vec<char> = trimmed.chars().collect();
    if chars.len() <= 160 {
        return trimmed.to_string();
    }
    let low = trimmed.to_ascii_lowercase();
    let mut best_byte: Option<usize> = None;
    for tok in q_tokens {
        if tok.len() < 2 {
            continue;
        }
        if let Some(pos) = low.find(tok.as_str()) {
            best_byte = Some(best_byte.map_or(pos, |cur| cur.min(pos)));
        }
    }
    let match_char = best_byte
        .map(|b| trimmed[..b.min(trimmed.len())].chars().count())
        .unwrap_or(0);
    let start = match_char.saturating_sub(40);
    let end = (start + 160).min(chars.len());
    let mut out = String::with_capacity(180);
    if start > 0 {
        out.push_str("...");
    }
    for &ch in &chars[start..end] {
        out.push(ch);
    }
    if end < chars.len() {
        out.push_str("...");
    }
    out
}

fn strip_possessives(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let chars: Vec<char> = raw.chars().collect();
    let mut i = 0usize;
    while i < chars.len() {
        if matches!(chars[i], '\'' | '\u{2019}')
            && i > 0
            && chars[i - 1].is_alphanumeric()
            && i + 1 < chars.len()
            && chars[i + 1].eq_ignore_ascii_case(&'s')
            && (i + 2 == chars.len() || !chars[i + 2].is_alphanumeric())
        {
            out.push(' ');
            i += 2;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn fold_diacritic_char(ch: char) -> char {
    match ch {
        'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' | 'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' => 'a',
        'è' | 'é' | 'ê' | 'ë' | 'È' | 'É' | 'Ê' | 'Ë' => 'e',
        'ì' | 'í' | 'î' | 'ï' | 'Ì' | 'Í' | 'Î' | 'Ï' => 'i',
        'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' | 'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' => 'o',
        'ù' | 'ú' | 'û' | 'ü' | 'Ù' | 'Ú' | 'Û' | 'Ü' => 'u',
        'ç' | 'č' | 'ć' | 'Ç' | 'Č' | 'Ć' => 'c',
        'š' | 'ś' | 'Š' | 'Ś' => 's',
        'ñ' | 'ń' | 'Ñ' | 'Ń' => 'n',
        'ł' | 'Ł' => 'l',
        'ž' | 'ź' | 'ż' | 'Ž' | 'Ź' | 'Ż' => 'z',
        other => other.to_ascii_lowercase(),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FtsQueryMode {
    SearchSmart,
    Suggest,
    Prefix3,
}

fn build_safe_fts_query_mode(raw: &str, mode: FtsQueryMode) -> Option<String> {
    let trailing_space = raw.chars().last().is_some_and(char::is_whitespace);
    let cleaned = strip_possessives(raw);
    let mut raw_tokens: Vec<String> = Vec::new();
    for piece in cleaned.split(|c: char| !c.is_alphanumeric() && c != '_') {
        let t = piece.trim();
        if t.is_empty() {
            continue;
        }
        raw_tokens.push(t.to_string());
        if raw_tokens.len() >= 12 {
            break;
        }
    }
    if raw_tokens.is_empty() {
        return None;
    }
    let count = raw_tokens.len();
    let last_idx = count - 1;
    let terms: Vec<String> = raw_tokens
        .into_iter()
        .enumerate()
        .map(|(idx, tok)| {
            let escaped = tok.replace('"', "\"\"");
            let use_prefix = if idx != last_idx || trailing_space {
                false
            } else {
                match mode {
                    FtsQueryMode::Prefix3 => tok.len() >= 3,
                    FtsQueryMode::Suggest => tok.len() >= 4 || (count >= 2 && tok.len() >= 3),
                    FtsQueryMode::SearchSmart => tok.len() >= 5 || (count >= 2 && tok.len() >= 4),
                }
            };
            if use_prefix {
                format!("\"{escaped}\"*")
            } else {
                format!("\"{escaped}\"")
            }
        })
        .collect();
    Some(terms.join(" "))
}

/// Convert a free-form user query into a safe FTS5 `MATCH` expression so punctuation,
/// possessives (`Zariski's`), backslashes, or operators never trigger FTS5 syntax errors,
/// while preserving mathematical variables like `scheme over S` or `Spec S`.
#[cfg(test)]
pub fn build_safe_fts_query(raw: &str) -> Option<String> {
    build_safe_fts_query_mode(raw, FtsQueryMode::Prefix3)
}

fn compose_v2_fts_expr(
    base_fts: &str,
    kind_filter: Option<&str>,
    chapter_filter: Option<&str>,
) -> String {
    let mut expr = format!("{{title aliases_text statement}} : ({base_fts})");
    if let Some(k) = kind_filter {
        let ktok = fts_facet_token('k', &k.to_ascii_lowercase());
        expr.push_str(&format!(" AND facet_toks : {ktok}"));
    }
    if let Some(ch) = chapter_filter {
        let ctok = fts_facet_token('c', ch);
        expr.push_str(&format!(" AND facet_toks : {ctok}"));
    }
    expr
}

fn normalize_rank_text(s: &str) -> String {
    let cleaned = strip_possessives(s);
    let mut out = Vec::new();
    for piece in cleaned.split(|c: char| !c.is_alphanumeric()) {
        if piece.is_empty() {
            continue;
        }
        let folded: String = piece.chars().map(fold_diacritic_char).collect();
        out.push(folded);
    }
    out.join(" ")
}

fn kind_ranking_prior(kind: &str) -> f64 {
    match kind.to_ascii_lowercase().as_str() {
        "theorem" | "definition" => 4.0,
        "proposition" => 2.5,
        "lemma" | "claim" => 1.0,
        "situation" => -2.0,
        "remark" | "example" | "exercise" => -1.5,
        _ => 0.0,
    }
}

fn token_matches_title(title_words: &[&str], q_tok: &str) -> bool {
    title_words
        .iter()
        .any(|w| *w == q_tok || (q_tok.len() >= 3 && w.starts_with(q_tok)))
}

fn rerank_hit_score(
    bm25_raw: f64,
    title: &str,
    kind: &str,
    in_degree: usize,
    norm_q: &str,
    q_tokens: &[String],
) -> (u8, f64) {
    let norm_t = normalize_rank_text(title);
    let title_words: Vec<&str> = norm_t.split_whitespace().collect();
    let (match_tier, title_boost) = if norm_q.is_empty() {
        (4u8, 0.0)
    } else if norm_t == norm_q {
        (1u8, if q_tokens.len() >= 2 { 28.0 } else { 18.0 })
    } else if norm_t.starts_with(&format!("{norm_q} ")) {
        (2u8, 15.0)
    } else if !q_tokens.is_empty()
        && q_tokens
            .iter()
            .all(|tk| token_matches_title(&title_words, tk))
    {
        (3u8, 10.0)
    } else {
        (4u8, 0.0)
    };
    let auth_boost = 3.0 * ((1.0 + in_degree as f64).ln());
    (
        match_tier,
        bm25_raw - title_boost - kind_ranking_prior(kind) - auth_boost,
    )
}

#[derive(Debug, Clone, Default)]
pub struct InspectStats {
    pub total_items: usize,
    pub duplicate_titles: usize,
    pub empty_statements: usize,
    pub empty_proofs: usize,
    pub items_with_diagrams: usize,
    pub missing_chapter_locator: usize,
}

#[derive(Debug, Clone)]
pub struct InspectRow {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub locator: String,
    pub scope_id: String,
    pub aliases: String,
    pub statement: String,
    pub proof: String,
    pub notes: String,
    pub in_degree: usize,
}

fn parse_item_taints(raw_json: &str) -> (Vec<SpoolTaintEntry>, bool) {
    let Ok(val) = serde_json::from_str::<serde_json::Value>(raw_json) else {
        return (Vec::new(), false);
    };
    let mut taints = Vec::new();
    let mut waived_gap = false;
    if let Some(arr) = val.as_array() {
        for entry in arr {
            if let Some(obj) = entry.as_object() {
                if obj
                    .get("waived_gap")
                    .and_then(|v| v.as_bool())
                    .unwrap_or(false)
                {
                    waived_gap = true;
                }
                if let (Some(cat), Some(msg)) = (
                    obj.get("category").and_then(|v| v.as_str()),
                    obj.get("message").and_then(|v| v.as_str()),
                ) {
                    taints.push(SpoolTaintEntry {
                        category: cat.to_string(),
                        message: msg.to_string(),
                    });
                }
            }
        }
    }
    (taints, waived_gap)
}

struct FtsHydrateCtx<'a> {
    mount: &'a str,
    cite_key: &'a str,
    exact_id: Option<&'a str>,
    norm_q: &'a str,
    q_tokens: &'a [String],
}

const SPOOL_ALLOWED_TABLES: &[&str] = &[
    "manifest",
    "scopes",
    "scope_defaults",
    "scope_symbols",
    "items",
    "bodies",
    "deps",
    "links",
    "external_refs",
    "retired",
    "item_rank",
    "fts",
    "fts_data",
    "fts_idx",
    "fts_content",
    "fts_docsize",
    "fts_config",
    "sqlite_stat1",
    "sqlite_stat2",
    "sqlite_stat3",
    "sqlite_stat4",
    "sqlite_sequence",
];

const SPOOL_INSPECT_TIMEOUT: Duration = Duration::from_secs(10);
const SPOOL_QUERY_TIMEOUT: Duration = Duration::from_secs(10);
const MAX_STAT_FACETS_KINDS_BYTES: usize = 64 * 1024;
const MAX_STAT_FACETS_CHAPTERS_BYTES: usize = 256 * 1024;
const MAX_STAT_FACET_KINDS: usize = 200;
const MAX_STAT_FACET_CHAPTERS: usize = 500;
const MAX_STAT_FACET_LABEL_CHARS: usize = 256;

struct WatchdogState {
    next_id: u64,
    deadlines: BTreeMap<(std::time::Instant, u64), rusqlite::InterruptHandle>,
}

struct SpoolWatchdog {
    state: Mutex<WatchdogState>,
    cvar: Condvar,
}

fn global_spool_watchdog() -> &'static Arc<SpoolWatchdog> {
    static INSTANCE: OnceLock<Arc<SpoolWatchdog>> = OnceLock::new();
    INSTANCE.get_or_init(|| {
        let wd = Arc::new(SpoolWatchdog {
            state: Mutex::new(WatchdogState {
                next_id: 1,
                deadlines: BTreeMap::new(),
            }),
            cvar: Condvar::new(),
        });
        let wd_bg = Arc::clone(&wd);
        let _ = std::thread::Builder::new()
            .name("spool-sqlite-watchdog".into())
            .spawn(move || -> ! {
                loop {
                    let mut guard = wd_bg.state.lock().unwrap_or_else(|e| e.into_inner());
                    let now = std::time::Instant::now();
                    let mut expired = Vec::new();
                    while let Some((&(deadline, id), _)) = guard.deadlines.first_key_value() {
                        if deadline <= now {
                            if let Some(h) = guard.deadlines.remove(&(deadline, id)) {
                                expired.push(h);
                            }
                        } else {
                            break;
                        }
                    }
                    let next_wait = guard
                        .deadlines
                        .first_key_value()
                        .map(|(&(deadline, _), _)| deadline.saturating_duration_since(now));
                    if !expired.is_empty() {
                        drop(guard);
                        for h in expired {
                            h.interrupt();
                        }
                        continue;
                    }
                    match next_wait {
                        Some(dur) => {
                            let (g, _) = wd_bg
                                .cvar
                                .wait_timeout(guard, dur)
                                .unwrap_or_else(|e| e.into_inner());
                            drop(g);
                        }
                        None => {
                            let g = wd_bg.cvar.wait(guard).unwrap_or_else(|e| e.into_inner());
                            drop(g);
                        }
                    }
                }
            });
        wd
    })
}

/// Scoped watchdog backed by a single shared timer thread that calls `sqlite3_interrupt` if a
/// read-only SQLite operation exceeds `timeout`, preventing hostile B-trees or crafted queries
/// from stalling a thread indefinitely without per-query thread spawn overhead.
pub struct ScopedSpoolTimeout {
    key: (std::time::Instant, u64),
}

impl ScopedSpoolTimeout {
    pub fn arm(handle: rusqlite::InterruptHandle, timeout: Duration) -> Self {
        let wd = global_spool_watchdog();
        let deadline = std::time::Instant::now() + timeout;
        let mut guard = wd.state.lock().unwrap_or_else(|e| e.into_inner());
        let id = guard.next_id;
        guard.next_id = guard.next_id.wrapping_add(1);
        let prev_earliest = guard.deadlines.first_key_value().map(|(&k, _)| k);
        let key = (deadline, id);
        guard.deadlines.insert(key, handle);
        if prev_earliest.is_none_or(|p| key < p) {
            wd.cvar.notify_one();
        }
        Self { key }
    }
}

impl Drop for ScopedSpoolTimeout {
    fn drop(&mut self) {
        let wd = global_spool_watchdog();
        let mut guard = wd.state.lock().unwrap_or_else(|e| e.into_inner());
        guard.deadlines.remove(&self.key);
    }
}

fn normalize_ddl_ws(sql: &str) -> String {
    sql.split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_ascii_lowercase()
}

fn has_sql_comment(sql: &str) -> bool {
    sql.contains("/*") || sql.contains("*/") || sql.contains("--")
}

fn contains_keyword_followed_by_lparen(norm_sql: &str, keyword: &str) -> bool {
    let bytes = norm_sql.as_bytes();
    let kw_len = keyword.len();
    let mut pos = 0usize;
    while let Some(rel) = norm_sql[pos..].find(keyword) {
        let start = pos + rel;
        let end = start + kw_len;
        let prev_ok =
            start == 0 || !(bytes[start - 1].is_ascii_alphanumeric() || bytes[start - 1] == b'_');
        if prev_ok {
            let mut j = end;
            while j < bytes.len() && bytes[j].is_ascii_whitespace() {
                j += 1;
            }
            if j < bytes.len() && bytes[j] == b'(' {
                return true;
            }
        }
        pos = end;
    }
    false
}

fn is_allowed_fts_ddl(raw_sql: &str, norm_sql: &str) -> bool {
    if has_sql_comment(raw_sql) || norm_sql.contains(';') {
        return false;
    }
    let valid_prefix = norm_sql.starts_with("create virtual table fts using fts5(")
        || norm_sql.starts_with("create virtual table \"fts\" using fts5(")
        || norm_sql.starts_with("create virtual table `fts` using fts5(");
    if !valid_prefix {
        return false;
    }
    let mut search_from = 0usize;
    while let Some(rel) = norm_sql[search_from..].find("tokenize") {
        let pos = search_from + rel;
        let rest = &norm_sql[pos + "tokenize".len()..];
        let trimmed = rest.trim_start();
        let Some(after_eq) = trimmed.strip_prefix('=') else {
            return false;
        };
        let after_eq = after_eq.trim_start();
        let spec = if let Some(q @ (b'\'' | b'"')) = after_eq.as_bytes().first().copied() {
            let inner = &after_eq[1..];
            let Some(end) = inner.find(q as char) else {
                return false;
            };
            &inner[..end]
        } else {
            let end = after_eq.find([',', ')']).unwrap_or(after_eq.len());
            &after_eq[..end]
        };
        for tok in spec.split_whitespace() {
            let ok = matches!(
                tok,
                "porter"
                    | "unicode61"
                    | "ascii"
                    | "trigram"
                    | "remove_diacritics"
                    | "0"
                    | "1"
                    | "2"
            );
            if !ok {
                return false;
            }
        }
        search_from = pos + "tokenize".len();
    }
    true
}

fn validate_spool_sqlite_master(conn: &Connection, path: &Path) -> Result<()> {
    let mut stmt = conn
        .prepare("SELECT type, name, tbl_name, sql FROM sqlite_master")
        .with_context(|| format!("inspect sqlite_master of `{}`", path.display()))?;
    let rows = stmt.query_map([], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, String>(2)?,
            r.get::<_, Option<String>>(3)?,
        ))
    })?;
    for row in rows {
        let (obj_type, name, tbl_name, sql_opt) = row?;
        match obj_type.as_str() {
            "table" => {
                if !SPOOL_ALLOWED_TABLES.contains(&name.as_str()) {
                    bail!(
                        "spool `{}` contains unexpected SQLite table `{name}`",
                        path.display()
                    );
                }
                let Some(sql) = sql_opt else {
                    bail!(
                        "spool `{}` table `{name}` is missing SQL definition",
                        path.display()
                    );
                };
                let norm = normalize_ddl_ws(&sql);
                if name == "fts" {
                    if !is_allowed_fts_ddl(&sql, &norm) {
                        bail!(
                            "spool `{}` has disallowed virtual table DDL for `fts`",
                            path.display()
                        );
                    }
                } else if has_sql_comment(&sql)
                    || !norm.starts_with("create table ")
                    || norm.contains(';')
                    || norm.contains("generated")
                    || contains_keyword_followed_by_lparen(&norm, "check")
                    || contains_keyword_followed_by_lparen(&norm, "as")
                {
                    bail!(
                        "spool `{}` has disallowed table DDL on `{name}`",
                        path.display()
                    );
                }
            }
            "index" => {
                if !SPOOL_ALLOWED_TABLES.contains(&tbl_name.as_str()) {
                    bail!(
                        "spool `{}` index `{name}` targets unexpected table `{tbl_name}`",
                        path.display()
                    );
                }
                match sql_opt {
                    None => {
                        if !name.starts_with("sqlite_autoindex_") {
                            bail!(
                                "spool `{}` has unnamed/system index `{name}` outside sqlite_autoindex_*",
                                path.display()
                            );
                        }
                    }
                    Some(sql) => {
                        let norm = normalize_ddl_ws(&sql);
                        let valid_prefix = norm.starts_with("create index ")
                            || norm.starts_with("create unique index ");
                        let parens_open = norm.bytes().filter(|&b| b == b'(').count();
                        let parens_close = norm.bytes().filter(|&b| b == b')').count();
                        if has_sql_comment(&sql)
                            || !valid_prefix
                            || norm.contains(';')
                            || parens_open != 1
                            || parens_close != 1
                        {
                            bail!(
                                "spool `{}` has disallowed index DDL on `{name}`",
                                path.display()
                            );
                        }
                    }
                }
            }
            other => {
                bail!(
                    "spool `{}` contains disallowed SQLite object type `{other}` (`{name}`)",
                    path.display()
                );
            }
        }
    }
    Ok(())
}

fn open_hardened_ro_connection(path: &Path, cache_kib: i64) -> Result<Connection> {
    let uri = sqlite_immutable_ro_uri(path)?;
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_NO_MUTEX
        | OpenFlags::SQLITE_OPEN_URI;
    let conn = Connection::open_with_flags(&uri, flags)
        .with_context(|| format!("open spool `{}`", path.display()))?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_VIEW, false)?;
    conn.set_db_config(DbConfig::SQLITE_DBCONFIG_ENABLE_TRIGGER, false)?;
    conn.pragma_update(None, "query_only", "ON")?;
    conn.pragma_update(None, "cell_size_check", "ON")?;
    conn.pragma_update(None, "mmap_size", 0_i64)?;
    let _ = conn.pragma_update(None, "cache_size", -cache_kib);
    conn.set_limit(Limit::SQLITE_LIMIT_LENGTH, 64 * 1024 * 1024);
    conn.set_limit(Limit::SQLITE_LIMIT_SQL_LENGTH, 64 * 1024);
    conn.set_limit(Limit::SQLITE_LIMIT_COLUMN, 64);
    conn.set_limit(Limit::SQLITE_LIMIT_EXPR_DEPTH, 64);
    conn.set_limit(Limit::SQLITE_LIMIT_COMPOUND_SELECT, 16);
    conn.set_limit(Limit::SQLITE_LIMIT_ATTACHED, 0);
    conn.set_limit(Limit::SQLITE_LIMIT_TRIGGER_DEPTH, 0);

    let _guard = ScopedSpoolTimeout::arm(conn.get_interrupt_handle(), SPOOL_INSPECT_TIMEOUT);
    let app_id: i32 = conn
        .pragma_query_value(None, "application_id", |r| r.get(0))
        .context("read spool application_id")?;
    if app_id != SPOOL_APPLICATION_ID {
        bail!(
            "`{}` is not a valid autocrank .spool file (application_id = 0x{app_id:08x}, expected 0x{SPOOL_APPLICATION_ID:08x})",
            path.display()
        );
    }
    validate_spool_sqlite_master(&conn, path)?;
    Ok(conn)
}

fn table_has_column(conn: &Connection, table: &str, col: &str) -> bool {
    let sql = format!("PRAGMA table_info({table})");
    let Ok(mut stmt) = conn.prepare(&sql) else {
        return false;
    };
    let Ok(rows) = stmt.query_map([], |r| r.get::<_, String>(1)) else {
        return false;
    };
    rows.flatten().any(|name| name == col)
}

impl SpoolReader {
    /// Open a `.spool` file read-only (`?mode=ro&immutable=1`, `query_only=ON`, `DEFENSIVE`,
    /// `TRUSTED_SCHEMA=OFF`, views/triggers disabled, schema allowlisted) and verify
    /// `application_id`, reader schema compatibility, and `hash_spec`.
    pub fn open(path: &Path) -> Result<Self> {
        let conn = open_hardened_ro_connection(path, 8_192)?;
        let _open_guard =
            ScopedSpoolTimeout::arm(conn.get_interrupt_handle(), SPOOL_INSPECT_TIMEOUT);
        let manifest = Self::read_manifest(&conn)?;
        if manifest.min_reader_major > READER_SCHEMA_MAJOR
            || (manifest.min_reader_major == READER_SCHEMA_MAJOR
                && manifest.min_reader_minor > READER_SCHEMA_MINOR)
        {
            bail!(
                "spool `{}` requires reader schema {}.{} (this autocrank supports {}.{})",
                manifest.name,
                manifest.min_reader_major,
                manifest.min_reader_minor,
                READER_SCHEMA_MAJOR,
                READER_SCHEMA_MINOR
            );
        }
        if manifest.hash_spec != SPOOL_HASH_SPEC {
            bail!(
                "spool `{}` uses unsupported hash_spec `{}` (expected `{SPOOL_HASH_SPEC}`)",
                manifest.name,
                manifest.hash_spec
            );
        }
        if !crate::identifiers::is_valid_spool_mount(&manifest.name) {
            bail!(
                "spool manifest has invalid canonical name `{}`",
                manifest.name
            );
        }
        let has_item_rank: bool = conn
            .query_row(
                "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'item_rank' LIMIT 1",
                [],
                |_| Ok(true),
            )
            .optional()
            .unwrap_or(None)
            .unwrap_or(false);
        let item_rank_v2 = has_item_rank && table_has_column(&conn, "item_rank", "item_rowid");
        let fts_contentless_v2 = table_has_column(&conn, "fts", "facet_toks");
        let has_scope_expanded_tex = table_has_column(&conn, "scope_symbols", "expanded_tex");
        let has_scope_expanded_typst = table_has_column(&conn, "scope_symbols", "expanded_typst");
        let max_in_degree: usize = manifest
            .extra
            .get("stat_max_in_degree")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or_else(|| {
                if has_item_rank {
                    let n: i64 = conn
                        .query_row(
                            "SELECT COALESCE(MAX(in_degree), 0) FROM item_rank",
                            [],
                            |r| r.get(0),
                        )
                        .unwrap_or(0);
                    usize::try_from(n.max(0)).unwrap_or(0)
                } else {
                    0
                }
            });
        let has_vendored: bool = manifest
            .extra
            .get("stat_vendored_count")
            .and_then(|s| s.parse::<usize>().ok())
            .map(|n| n > 0)
            .unwrap_or_else(|| {
                conn.query_row("SELECT 1 FROM items WHERE exported = 0 LIMIT 1", [], |_| {
                    Ok(true)
                })
                .optional()
                .unwrap_or(None)
                .unwrap_or(false)
            });
        let exported_count = OnceLock::new();
        if let Some(n) = manifest
            .extra
            .get("stat_exported_count")
            .and_then(|s| s.parse::<usize>().ok())
        {
            let _ = exported_count.set(n);
        }
        let unfiltered_facets = OnceLock::new();
        if let (Some(k_raw), Some(c_raw)) = (
            manifest.extra.get("stat_facets_kinds_json"),
            manifest.extra.get("stat_facets_chapters_json"),
        ) && k_raw.len() <= MAX_STAT_FACETS_KINDS_BYTES
            && c_raw.len() <= MAX_STAT_FACETS_CHAPTERS_BYTES
            && let (Ok(mut kinds), Ok(mut chapters)) = (
                serde_json::from_str::<Vec<(String, usize)>>(k_raw),
                serde_json::from_str::<Vec<(String, usize)>>(c_raw),
            )
            && kinds.len() <= MAX_STAT_FACET_KINDS
            && chapters.len() <= MAX_STAT_FACET_CHAPTERS
            && kinds.iter().chain(chapters.iter()).all(|(lbl, _)| {
                lbl.chars().count() <= MAX_STAT_FACET_LABEL_CHARS
                    && crate::fsutil::validate_no_control_bytes(lbl, "facet").is_ok()
            })
        {
            kinds.truncate(MAX_STAT_FACET_KINDS);
            chapters.truncate(MAX_STAT_FACET_CHAPTERS);
            let _ = unfiltered_facets.set(SpoolFacets { kinds, chapters });
        }
        let shared = Arc::new(SpoolShared {
            manifest,
            has_item_rank,
            item_rank_v2,
            fts_contentless_v2,
            has_scope_expanded_tex,
            has_scope_expanded_typst,
            has_vendored,
            max_in_degree,
            exported_count,
            unfiltered_facets,
            unfiltered_browse: OnceLock::new(),
        });
        Ok(Self { conn, shared })
    }

    /// Lightweight manifest-only inspection for cached store enumeration (`mmap_size = 0`,
    /// `cache_size = -512`, zero `items`/`item_rank` scans).
    pub fn inspect_blob_manifest_only(path: &Path) -> Result<ManifestOnlyInfo> {
        let conn = open_hardened_ro_connection(path, 512)?;
        let _guard = ScopedSpoolTimeout::arm(conn.get_interrupt_handle(), SPOOL_INSPECT_TIMEOUT);
        let manifest = Self::read_manifest(&conn)?;
        let mut compat_error = None;
        if manifest.min_reader_major > READER_SCHEMA_MAJOR
            || (manifest.min_reader_major == READER_SCHEMA_MAJOR
                && manifest.min_reader_minor > READER_SCHEMA_MINOR)
        {
            compat_error = Some(format!(
                "requires reader schema {}.{} (supported {}.{})",
                manifest.min_reader_major,
                manifest.min_reader_minor,
                READER_SCHEMA_MAJOR,
                READER_SCHEMA_MINOR
            ));
        } else if manifest.hash_spec != SPOOL_HASH_SPEC {
            compat_error = Some(format!("unsupported hash_spec `{}`", manifest.hash_spec));
        }
        let item_count = manifest
            .extra
            .get("stat_exported_count")
            .and_then(|s| s.parse::<usize>().ok());
        Ok(ManifestOnlyInfo {
            compatible: compat_error.is_none(),
            compat_error,
            item_count,
            manifest,
        })
    }

    /// Open an additional pooled read-only connection reusing already-verified `SpoolShared` state.
    pub fn open_with_shared(path: &Path, shared: Arc<SpoolShared>) -> Result<Self> {
        let conn = open_hardened_ro_connection(path, 8_192)?;
        Ok(Self { conn, shared })
    }

    pub fn shared(&self) -> Arc<SpoolShared> {
        Arc::clone(&self.shared)
    }

    pub fn interrupt_handle(&self) -> rusqlite::InterruptHandle {
        self.conn.get_interrupt_handle()
    }

    fn read_manifest(conn: &Connection) -> Result<SpoolManifest> {
        let mut stmt = conn.prepare("SELECT key, value FROM manifest ORDER BY key")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        let mut kv = BTreeMap::new();
        for row in rows {
            let (k, v) = row?;
            kv.insert(k, v);
        }
        let req = |k: &str| -> Result<String> {
            kv.get(k)
                .cloned()
                .filter(|v| !v.trim().is_empty())
                .ok_or_else(|| anyhow::anyhow!("spool manifest missing required key `{k}`"))
        };
        let req_u32 = |k: &str| -> Result<u32> {
            req(k)?
                .parse::<u32>()
                .with_context(|| format!("invalid integer for manifest key `{k}`"))
        };
        let known = [
            "schema_major",
            "schema_minor",
            "min_reader_major",
            "min_reader_minor",
            "hash_spec",
            "name",
            "kind",
            "version",
            "content_hash",
            "built_at",
            "cite_key",
            "bibtex",
            "citation",
            "url_template",
            "locator_template",
        ];
        let extra = kv
            .iter()
            .filter(|(k, _)| !known.contains(&k.as_str()))
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        Ok(SpoolManifest {
            schema_major: req_u32("schema_major")?,
            schema_minor: req_u32("schema_minor")?,
            min_reader_major: req_u32("min_reader_major")?,
            min_reader_minor: req_u32("min_reader_minor")?,
            hash_spec: req("hash_spec")?,
            name: req("name")?,
            kind: req("kind")?,
            version: kv.get("version").cloned().unwrap_or_default(),
            content_hash: req("content_hash")?,
            built_at: kv.get("built_at").cloned().unwrap_or_default(),
            cite_key: kv.get("cite_key").cloned().filter(|s| !s.trim().is_empty()),
            bibtex: kv.get("bibtex").cloned().filter(|s| !s.trim().is_empty()),
            citation: kv.get("citation").cloned().filter(|s| !s.trim().is_empty()),
            url_template: kv
                .get("url_template")
                .cloned()
                .filter(|s| !s.trim().is_empty()),
            locator_template: kv
                .get("locator_template")
                .cloned()
                .filter(|s| !s.trim().is_empty()),
            extra,
        })
    }

    pub fn manifest(&self) -> &SpoolManifest {
        &self.shared.manifest
    }

    pub fn max_in_degree(&self) -> usize {
        self.shared.max_in_degree
    }

    pub fn list_scope_macros(&self, scope_id: &str) -> Result<Vec<(String, String)>> {
        let mut stmt = self.conn.prepare(
            "SELECT stem, tex FROM scope_symbols WHERE scope_id = ?1 AND tex != '' ORDER BY stem",
        )?;
        let rows = stmt.query_map(params![scope_id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("list spool scope macros")
    }

    pub fn item_count(&self) -> Result<usize> {
        if let Some(&n) = self.shared.exported_count.get() {
            return Ok(n);
        }
        if let Some(facets) = self.shared.unfiltered_facets.get() {
            let sum: usize = facets
                .kinds
                .iter()
                .fold(0usize, |acc, (_, c)| acc.saturating_add(*c));
            let _ = self.shared.exported_count.set(sum);
            return Ok(sum);
        }
        let n: i64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM items WHERE exported = 1", [], |r| {
                    r.get(0)
                })?;
        let count = usize::try_from(n.max(0)).unwrap_or(0);
        let _ = self.shared.exported_count.set(count);
        Ok(count)
    }

    pub fn get_item(&self, id: &str) -> Result<Option<SpoolItem>> {
        let _guard = ScopedSpoolTimeout::arm(self.interrupt_handle(), SPOOL_QUERY_TIMEOUT);
        self.conn
            .query_row(
                "SELECT id, slug, kind, title, statement, interface_hash, full_hash, \
                 exported, origin_pack, origin_id, state, taints_json, scope_id, locator, aliases_text \
                 FROM items WHERE id = ?1",
                params![id],
                |r| {
                    let taints_raw: String = r.get(11)?;
                    let (taints, waived_gap) = parse_item_taints(&taints_raw);
                    let raw_state: String = r.get(10)?;
                    Ok(SpoolItem {
                        id: r.get(0)?,
                        slug: r.get(1)?,
                        kind: r.get(2)?,
                        title: r.get(3)?,
                        statement: r.get(4)?,
                        interface_hash: r.get(5)?,
                        full_hash: r.get(6)?,
                        exported: r.get::<_, i64>(7)? != 0,
                        origin_pack: r.get(8)?,
                        origin_id: r.get(9)?,
                        state: SpoolItem::normalized_state(&raw_state),
                        taints,
                        waived_gap,
                        scope_id: r.get(12)?,
                        locator: r.get(13)?,
                        aliases_text: r.get(14)?,
                    })
                },
            )
            .optional()
            .context("query spool item")
    }

    pub fn get_body(&self, id: &str) -> Result<Option<SpoolBody>> {
        self.conn
            .query_row(
                "SELECT item_id, proof_or_prose, notes FROM bodies WHERE item_id = ?1",
                params![id],
                |r| {
                    Ok(SpoolBody {
                        item_id: r.get(0)?,
                        proof_or_prose: r.get(1)?,
                        notes: r.get(2)?,
                    })
                },
            )
            .optional()
            .context("query spool body")
    }

    pub fn get_scope(&self, scope_id: &str) -> Result<SpoolScope> {
        let sa: String = self
            .conn
            .query_row(
                "SELECT standing_assumptions FROM scopes WHERE scope_id = ?1",
                params![scope_id],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or_default();

        let mut defaults = BTreeMap::new();
        {
            let mut stmt = self.conn.prepare(
                "SELECT key, value FROM scope_defaults WHERE scope_id = ?1 ORDER BY key",
            )?;
            let rows = stmt.query_map(params![scope_id], |r| {
                Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
            })?;
            for row in rows {
                let (k, v) = row?;
                defaults.insert(k, v);
            }
        }

        let mut symbols = BTreeMap::new();
        {
            let exp_tex_col = if self.shared.has_scope_expanded_tex {
                "expanded_tex"
            } else {
                "''"
            };
            let exp_typ_col = if self.shared.has_scope_expanded_typst {
                "expanded_typst"
            } else {
                "''"
            };
            let sql = format!(
                "SELECT stem, tex, typst, definition, {exp_tex_col}, {exp_typ_col} FROM scope_symbols WHERE scope_id = ?1 ORDER BY stem"
            );
            let mut stmt = self.conn.prepare(&sql)?;
            let rows = stmt.query_map(params![scope_id], |r| {
                Ok(SpoolSymbol {
                    scope_id: scope_id.to_string(),
                    stem: r.get(0)?,
                    tex: r.get(1)?,
                    typst: r.get(2)?,
                    definition: r.get(3)?,
                    expanded_tex: r.get(4)?,
                    expanded_typst: r.get(5)?,
                })
            })?;
            for row in rows {
                let sym = row?;
                symbols.insert(sym.stem.clone(), sym);
            }
        }

        Ok(SpoolScope {
            scope_id: scope_id.to_string(),
            standing_assumptions: sa,
            defaults,
            symbols,
        })
    }

    pub fn list_deps(&self, from_id: &str) -> Result<Vec<SpoolDep>> {
        let mut stmt = self.conn.prepare(
            "SELECT from_id, to_id, origin_pack, origin_id FROM deps WHERE from_id = ?1 ORDER BY to_id",
        )?;
        let rows = stmt.query_map(params![from_id], |r| {
            Ok(SpoolDep {
                from_id: r.get(0)?,
                to_id: r.get(1)?,
                origin_pack: r.get(2)?,
                origin_id: r.get(3)?,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("list spool deps")
    }

    pub fn list_reverse_deps(&self, to_id: &str) -> Result<Vec<SpoolDep>> {
        let mut stmt = self.conn.prepare(
            "SELECT from_id, to_id, origin_pack, origin_id FROM deps WHERE to_id = ?1 ORDER BY from_id",
        )?;
        let rows = stmt.query_map(params![to_id], |r| {
            Ok(SpoolDep {
                from_id: r.get(0)?,
                to_id: r.get(1)?,
                origin_pack: r.get(2)?,
                origin_id: r.get(3)?,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("list reverse spool deps")
    }

    pub fn list_links(&self, from_id: &str) -> Result<Vec<SpoolLink>> {
        let mut stmt = self.conn.prepare(
            "SELECT from_id, to_id, relation, anchor_text FROM links WHERE from_id = ?1 ORDER BY to_id, relation",
        )?;
        let rows = stmt.query_map(params![from_id], |r| {
            Ok(SpoolLink {
                from_id: r.get(0)?,
                to_id: r.get(1)?,
                relation: r.get(2)?,
                anchor_text: r.get(3)?,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("list spool links")
    }

    pub fn list_reverse_links(&self, to_id: &str) -> Result<Vec<SpoolLink>> {
        let mut stmt = self.conn.prepare(
            "SELECT from_id, to_id, relation, anchor_text FROM links WHERE to_id = ?1 ORDER BY from_id, relation",
        )?;
        let rows = stmt.query_map(params![to_id], |r| {
            Ok(SpoolLink {
                from_id: r.get(0)?,
                to_id: r.get(1)?,
                relation: r.get(2)?,
                anchor_text: r.get(3)?,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("list reverse spool links")
    }

    pub fn get_retired(&self, old_id: &str) -> Result<Option<SpoolRetired>> {
        self.conn
            .query_row(
                "SELECT old_id, reason, targets_json, note FROM retired WHERE old_id = ?1",
                params![old_id],
                |r| {
                    let tj: String = r.get(2)?;
                    let targets: Vec<String> = serde_json::from_str(&tj).map_err(|e| {
                        rusqlite::Error::FromSqlConversionFailure(
                            2,
                            rusqlite::types::Type::Text,
                            Box::new(e),
                        )
                    })?;
                    Ok(SpoolRetired {
                        old_id: r.get(0)?,
                        reason: r.get(1)?,
                        targets,
                        note: r.get(3)?,
                    })
                },
            )
            .optional()
            .context("query spool retired")
    }

    /// Collect transitive `Definition` dependencies (including `exported = 0` vendored stubs)
    /// reachable from `item_id` within this spool, bounded by `max_items`.
    pub fn collect_definition_closure(
        &self,
        item_id: &str,
        max_items: usize,
    ) -> Result<Vec<SpoolItem>> {
        let mut out = Vec::new();
        let mut visited = BTreeSet::new();
        visited.insert(item_id.to_string());
        let mut queue = VecDeque::new();
        queue.push_back(item_id.to_string());
        while let Some(cur) = queue.pop_front() {
            if out.len() >= max_items {
                break;
            }
            for dep in self.list_deps(&cur)? {
                if !visited.insert(dep.to_id.clone()) {
                    continue;
                }
                if let Some(item) = self.get_item(&dep.to_id)?
                    && item.kind.eq_ignore_ascii_case("definition")
                {
                    let next_id = item.id.clone();
                    out.push(item);
                    queue.push_back(next_id);
                }
            }
        }
        Ok(out)
    }

    pub fn get_item_loose(&self, raw_q: &str) -> Result<Option<SpoolItem>> {
        let mut q = raw_q.trim();
        if q.is_empty() {
            return Ok(None);
        }
        if let Some(rest) = q.strip_prefix('@')
            && let Some((_, id_part)) = rest.split_once('/')
        {
            q = id_part.trim();
        }
        if q.len() > 4 && q[..4].eq_ignore_ascii_case("tag ") {
            q = q[4..].trim();
        }
        if q.is_empty() {
            return Ok(None);
        }
        if let Some(exact) = self.get_item(q)? {
            return Ok(Some(exact));
        }
        if let Some(id) = self
            .conn
            .query_row(
                "SELECT id FROM items WHERE id = ?1 COLLATE NOCASE LIMIT 1",
                params![q],
                |r| r.get::<_, String>(0),
            )
            .optional()?
        {
            return self.get_item(&id);
        }
        if let Some(id) = self
            .conn
            .query_row(
                "SELECT item_id FROM external_refs WHERE ref_key = ?1 COLLATE NOCASE LIMIT 1",
                params![q],
                |r| r.get::<_, String>(0),
            )
            .optional()?
        {
            return self.get_item(&id);
        }
        Ok(None)
    }

    pub fn item_in_degree(&self, id: &str) -> Result<usize> {
        if self.shared.has_item_rank {
            let n: i64 = self
                .conn
                .query_row(
                    "SELECT in_degree FROM item_rank WHERE item_id = ?1",
                    params![id],
                    |r| r.get(0),
                )
                .optional()?
                .unwrap_or(0);
            return Ok(usize::try_from(n.max(0)).unwrap_or(0));
        }
        let d: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM deps WHERE to_id = ?1",
            params![id],
            |r| r.get(0),
        )?;
        let l: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM links WHERE to_id = ?1",
            params![id],
            |r| r.get(0),
        )?;
        Ok(usize::try_from((d + l).max(0)).unwrap_or(0))
    }

    pub fn item_chapter(&self, id: &str) -> Result<String> {
        if self.shared.has_item_rank {
            return Ok(self
                .conn
                .query_row(
                    "SELECT chapter FROM item_rank WHERE item_id = ?1",
                    params![id],
                    |r| r.get::<_, String>(0),
                )
                .optional()?
                .unwrap_or_default());
        }
        Ok(String::new())
    }

    pub fn list_hydrated_deps(&self, from_id: &str) -> Result<Vec<SpoolEdgeStub>> {
        let mut stmt = self.conn.prepare(
            "SELECT i.id, i.kind, i.title, i.locator \
             FROM deps d JOIN items i ON i.id = d.to_id \
             WHERE d.from_id = ?1 ORDER BY i.id",
        )?;
        let rows = stmt.query_map(params![from_id], |r| {
            Ok(SpoolEdgeStub {
                id: r.get(0)?,
                kind: r.get(1)?,
                title: r.get(2)?,
                locator: r.get(3)?,
                relation: "dep".to_string(),
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("list hydrated spool deps")
    }

    pub fn list_hydrated_links_capped(
        &self,
        from_id: &str,
        exclude_deps: bool,
        limit: usize,
    ) -> Result<(Vec<SpoolEdgeStub>, usize)> {
        let count_sql = if exclude_deps {
            "SELECT COUNT(*) FROM links l \
             WHERE l.from_id = ?1 AND l.to_id NOT IN (SELECT to_id FROM deps WHERE from_id = ?1)"
        } else {
            "SELECT COUNT(*) FROM links WHERE from_id = ?1"
        };
        let total_i64: i64 = self
            .conn
            .query_row(count_sql, params![from_id], |r| r.get(0))?;
        let total = usize::try_from(total_i64.max(0)).unwrap_or(0);
        if total == 0 || limit == 0 {
            return Ok((Vec::new(), total));
        }
        let lim = i64::try_from(limit.min(200)).unwrap_or(30);
        let sql = match (exclude_deps, self.shared.has_item_rank) {
            (true, true) => {
                "SELECT i.id, i.kind, i.title, i.locator, l.relation \
                 FROM links l JOIN items i ON i.id = l.to_id \
                 LEFT JOIN item_rank r ON r.item_id = i.id \
                 WHERE l.from_id = ?1 \
                   AND l.to_id NOT IN (SELECT to_id FROM deps WHERE from_id = ?1) \
                 ORDER BY COALESCE(r.in_degree, 0) DESC, i.id ASC, l.relation ASC LIMIT ?2"
            }
            (true, false) => {
                "SELECT i.id, i.kind, i.title, i.locator, l.relation \
                 FROM links l JOIN items i ON i.id = l.to_id \
                 WHERE l.from_id = ?1 \
                   AND l.to_id NOT IN (SELECT to_id FROM deps WHERE from_id = ?1) \
                 ORDER BY i.id ASC, l.relation ASC LIMIT ?2"
            }
            (false, true) => {
                "SELECT i.id, i.kind, i.title, i.locator, l.relation \
                 FROM links l JOIN items i ON i.id = l.to_id \
                 LEFT JOIN item_rank r ON r.item_id = i.id \
                 WHERE l.from_id = ?1 \
                 ORDER BY COALESCE(r.in_degree, 0) DESC, i.id ASC, l.relation ASC LIMIT ?2"
            }
            (false, false) => {
                "SELECT i.id, i.kind, i.title, i.locator, l.relation \
                 FROM links l JOIN items i ON i.id = l.to_id \
                 WHERE l.from_id = ?1 \
                 ORDER BY i.id ASC, l.relation ASC LIMIT ?2"
            }
        };
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map(params![from_id, lim], |r| {
            Ok(SpoolEdgeStub {
                id: r.get(0)?,
                kind: r.get(1)?,
                title: r.get(2)?,
                locator: r.get(3)?,
                relation: r.get(4)?,
            })
        })?;
        let stubs = rows
            .collect::<rusqlite::Result<Vec<_>>>()
            .context("list capped hydrated spool links")?;
        Ok((stubs, total))
    }

    pub fn list_hydrated_reverse_edges(
        &self,
        to_id: &str,
        limit: usize,
    ) -> Result<(Vec<SpoolEdgeStub>, usize)> {
        let total_i64: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM (\
                SELECT from_id FROM deps WHERE to_id = ?1 \
                UNION \
                SELECT from_id FROM links WHERE to_id = ?1\
            )",
            params![to_id],
            |r| r.get(0),
        )?;
        let total = usize::try_from(total_i64.max(0)).unwrap_or(0);
        if total == 0 || limit == 0 {
            return Ok((Vec::new(), total));
        }
        let lim = i64::try_from(limit.min(200)).unwrap_or(25);
        let sql = if self.shared.has_item_rank {
            "SELECT i.id, i.kind, i.title, i.locator, e.rel \
             FROM (\
                 SELECT from_id, MIN(rel) AS rel FROM (\
                     SELECT from_id, 'dep' AS rel FROM deps WHERE to_id = ?1 \
                     UNION ALL \
                     SELECT from_id, relation AS rel FROM links WHERE to_id = ?1\
                 ) GROUP BY from_id\
             ) e \
             JOIN items i ON i.id = e.from_id \
             LEFT JOIN item_rank r ON r.item_id = i.id \
             ORDER BY COALESCE(r.in_degree, 0) DESC, i.id ASC LIMIT ?2"
        } else {
            "SELECT i.id, i.kind, i.title, i.locator, e.rel \
             FROM (\
                 SELECT from_id, MIN(rel) AS rel FROM (\
                     SELECT from_id, 'dep' AS rel FROM deps WHERE to_id = ?1 \
                     UNION ALL \
                     SELECT from_id, relation AS rel FROM links WHERE to_id = ?1\
                 ) GROUP BY from_id\
             ) e \
             JOIN items i ON i.id = e.from_id \
             ORDER BY i.id ASC LIMIT ?2"
        };
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map(params![to_id, lim], |r| {
            Ok(SpoolEdgeStub {
                id: r.get(0)?,
                kind: r.get(1)?,
                title: r.get(2)?,
                locator: r.get(3)?,
                relation: r.get(4)?,
            })
        })?;
        let stubs = rows
            .collect::<rusqlite::Result<Vec<_>>>()
            .context("list hydrated reverse spool edges")?;
        Ok((stubs, total))
    }

    pub fn list_facets(&self) -> Result<SpoolFacets> {
        self.list_facets_filtered(None, None, None)
    }

    pub fn list_facets_filtered(
        &self,
        query: Option<&str>,
        kind_filter: Option<&str>,
        chapter_filter: Option<&str>,
    ) -> Result<SpoolFacets> {
        let _guard = ScopedSpoolTimeout::arm(self.interrupt_handle(), SPOOL_QUERY_TIMEOUT);
        let trimmed_q = query.map(str::trim).filter(|s| !s.is_empty());
        let kind_f = kind_filter.map(str::trim).filter(|s| !s.is_empty());
        let chap_f = chapter_filter.map(str::trim).filter(|s| !s.is_empty());
        if trimmed_q.is_none() && kind_f.is_none() && chap_f.is_none() {
            if let Some(cached) = self.shared.unfiltered_facets.get() {
                return Ok(cached.clone());
            }
            let computed = self.query_facets_filtered(None, None, None)?;
            let _ = self.shared.unfiltered_facets.set(computed.clone());
            return Ok(computed);
        }
        self.query_facets_filtered(trimmed_q, kind_f, chap_f)
    }

    fn has_fts_match(&self, fts_q: &str) -> Result<bool> {
        let hit = self
            .conn
            .query_row(
                "SELECT 1 FROM fts WHERE fts MATCH ?1 LIMIT 1",
                params![fts_q],
                |_| Ok(true),
            )
            .optional()?;
        Ok(hit.unwrap_or(false))
    }

    fn count_fts_matches(&self, fts_q: &str) -> Result<usize> {
        let n: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM fts WHERE fts MATCH ?1",
            params![fts_q],
            |r| r.get(0),
        )?;
        Ok(usize::try_from(n.max(0)).unwrap_or(0))
    }

    fn fts_top_ids(&self, fts_q: &str, limit: usize) -> Result<Vec<(String, f64)>> {
        let lim_i64 = i64::try_from(limit).unwrap_or(600);
        let mut stmt = self.conn.prepare(
            "SELECT item_id, bm25(fts, 0.0, 12.0, 2.5, 1.0) AS b \
             FROM fts WHERE fts MATCH ?1 ORDER BY b LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![fts_q, lim_i64], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("query top fts item ids")
    }

    fn fts_top_rowids_v2(&self, fts_expr: &str, limit: usize) -> Result<Vec<(i64, f64)>> {
        let lim_i64 = i64::try_from(limit).unwrap_or(600);
        let mut stmt = self.conn.prepare(
            "SELECT rowid, bm25(fts, 12.0, 2.5, 1.0, 0.0) AS b \
             FROM fts WHERE fts MATCH ?1 ORDER BY b LIMIT ?2",
        )?;
        let rows = stmt.query_map(params![fts_expr, lim_i64], |r| {
            Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("query top v2 fts rowids")
    }

    fn hydrate_fts_hits_by_key<K: rusqlite::ToSql>(
        &self,
        ctx: &FtsHydrateCtx<'_>,
        sql: &str,
        keys: &[(K, f64)],
    ) -> Result<Vec<SpoolSearchHit>> {
        let mut stmt = self.conn.prepare(sql)?;
        let mut out = Vec::with_capacity(keys.len());
        for (key, bm25_raw) in keys {
            let row = stmt
                .query_row(params![key], |r| {
                    Ok((
                        r.get::<_, String>(0)?,
                        r.get::<_, String>(1)?,
                        r.get::<_, String>(2)?,
                        r.get::<_, String>(3)?,
                        r.get::<_, String>(4)?,
                        r.get::<_, i64>(5)?,
                        r.get::<_, String>(6)?,
                    ))
                })
                .optional()?;
            let Some((id, kind, title, locator, raw_state, deg_i64, chapter)) = row else {
                continue;
            };
            if ctx.exact_id == Some(id.as_str()) {
                continue;
            }
            let in_degree = usize::try_from(deg_i64.max(0)).unwrap_or(0);
            let (match_tier, score) = rerank_hit_score(
                *bm25_raw,
                &title,
                &kind,
                in_degree,
                ctx.norm_q,
                ctx.q_tokens,
            );
            out.push(SpoolSearchHit {
                mount: ctx.mount.to_string(),
                pack_name: self.shared.manifest.name.clone(),
                spool_kind: self.shared.manifest.kind.clone(),
                cite_key: ctx.cite_key.to_string(),
                id,
                kind,
                title,
                locator,
                state: SpoolItem::normalized_state(&raw_state),
                snippet: String::new(),
                score,
                in_degree,
                match_tier,
                chapter,
            });
        }
        Ok(out)
    }

    fn hydrate_fts_hits_v2(
        &self,
        ctx: &FtsHydrateCtx<'_>,
        rowids: &[(i64, f64)],
    ) -> Result<Vec<SpoolSearchHit>> {
        self.hydrate_fts_hits_by_key(
            ctx,
            "SELECT i.id, i.kind, i.title, i.locator, i.state, \
                    COALESCE(r.in_degree, 0), COALESCE(r.chapter, '') \
             FROM items i LEFT JOIN item_rank r ON r.item_id = i.id \
             WHERE i.seq = ?1 AND i.exported = 1",
            rowids,
        )
    }

    fn hydrate_fts_hits(
        &self,
        ctx: &FtsHydrateCtx<'_>,
        fts_ids: &[(String, f64)],
    ) -> Result<Vec<SpoolSearchHit>> {
        let sql = if self.shared.has_item_rank {
            "SELECT i.id, i.kind, i.title, i.locator, i.state, \
                    COALESCE(r.in_degree, 0), COALESCE(r.chapter, '') \
             FROM items i LEFT JOIN item_rank r ON r.item_id = i.id \
             WHERE i.id = ?1 AND i.exported = 1"
        } else {
            "SELECT id, kind, title, locator, state, 0, '' \
             FROM items WHERE id = ?1 AND exported = 1"
        };
        self.hydrate_fts_hits_by_key(ctx, sql, fts_ids)
    }

    fn populate_hit_snippets(
        &self,
        hits: &mut [SpoolSearchHit],
        q_tokens: &[String],
    ) -> Result<()> {
        if hits.iter().all(|h| !h.snippet.is_empty()) {
            return Ok(());
        }
        let mut stmt = self
            .conn
            .prepare("SELECT statement FROM items WHERE id = ?1")?;
        for h in hits {
            if !h.snippet.is_empty() {
                continue;
            }
            if let Some(body) = stmt
                .query_row(params![&h.id], |r| r.get::<_, String>(0))
                .optional()?
                && !body.is_empty()
            {
                h.snippet = extract_statement_snippet(&body, q_tokens);
            }
        }
        Ok(())
    }

    /// Populate deferred statement snippets for a final sliced page of hits.
    pub fn fill_hit_snippets(&self, hits: &mut [SpoolSearchHit], query: &str) -> Result<()> {
        let norm_q = normalize_rank_text(query.trim());
        let q_tokens: Vec<String> = norm_q.split_whitespace().map(str::to_string).collect();
        self.populate_hit_snippets(hits, &q_tokens)
    }

    fn tally_bounded_fts_facets_v2(
        &self,
        fts_q: &str,
        kind_f: Option<&str>,
        chap_f: Option<&str>,
    ) -> Result<SpoolFacets> {
        let mut kind_map: BTreeMap<String, usize> = BTreeMap::new();
        let mut chap_map: BTreeMap<String, usize> = BTreeMap::new();
        let mut stmt = self.conn.prepare(
            "SELECT i.kind, COALESCE(r.chapter, '') \
             FROM items i LEFT JOIN item_rank r ON r.item_id = i.id \
             WHERE i.seq = ?1 AND i.exported = 1",
        )?;
        if kind_f.is_none() && chap_f.is_none() {
            let expr = compose_v2_fts_expr(fts_q, None, None);
            for &(seq, _) in &self.fts_top_rowids_v2(&expr, FTS_BOUNDED_FACET_SAMPLE)? {
                let Some((kind, chapter)) = stmt
                    .query_row(params![seq], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                    })
                    .optional()?
                else {
                    continue;
                };
                *kind_map.entry(kind).or_insert(0) += 1;
                if !chapter.is_empty() {
                    *chap_map.entry(chapter).or_insert(0) += 1;
                }
            }
        } else {
            let kind_expr = compose_v2_fts_expr(fts_q, None, chap_f);
            let kinds = if self.count_fts_matches(&kind_expr)? <= FTS_EXACT_FACET_CAP {
                self.query_exact_fts_kinds_v2(&kind_expr)?
            } else {
                for &(seq, _) in &self.fts_top_rowids_v2(&kind_expr, FTS_BOUNDED_FACET_SAMPLE)? {
                    if let Some((kind, chapter)) = stmt
                        .query_row(params![seq], |r| {
                            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                        })
                        .optional()?
                        && chap_f.is_none_or(|c| c == chapter.as_str())
                    {
                        *kind_map.entry(kind).or_insert(0) += 1;
                    }
                }
                let mut v: Vec<(String, usize)> = kind_map.into_iter().collect();
                v.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
                v
            };
            let chap_expr = compose_v2_fts_expr(fts_q, kind_f, None);
            let chapters = if self.count_fts_matches(&chap_expr)? <= FTS_EXACT_FACET_CAP {
                self.query_exact_fts_chapters_v2(&chap_expr)?
            } else {
                for &(seq, _) in &self.fts_top_rowids_v2(&chap_expr, FTS_BOUNDED_FACET_SAMPLE)? {
                    if let Some((kind, chapter)) = stmt
                        .query_row(params![seq], |r| {
                            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
                        })
                        .optional()?
                        && !chapter.is_empty()
                        && kind_f.is_none_or(|k| kind.eq_ignore_ascii_case(k))
                    {
                        *chap_map.entry(chapter).or_insert(0) += 1;
                    }
                }
                let mut v: Vec<(String, usize)> = chap_map.into_iter().collect();
                v.truncate(500);
                v
            };
            return Ok(SpoolFacets { kinds, chapters });
        }
        let mut kinds: Vec<(String, usize)> = kind_map.into_iter().collect();
        kinds.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let mut chapters: Vec<(String, usize)> = chap_map.into_iter().collect();
        chapters.truncate(500);
        Ok(SpoolFacets { kinds, chapters })
    }

    fn tally_bounded_fts_facets_v1(
        &self,
        fts_q: &str,
        kind_f: Option<&str>,
        chap_f: Option<&str>,
    ) -> Result<SpoolFacets> {
        if !self.shared.has_item_rank && chap_f.is_some() {
            return Ok(SpoolFacets::default());
        }
        let mut kind_map: BTreeMap<String, usize> = BTreeMap::new();
        let mut chap_map: BTreeMap<String, usize> = BTreeMap::new();
        let limit = FTS_BOUNDED_FACET_SAMPLE as i64;
        if let Some(ch) = chap_f.filter(|_| self.shared.has_item_rank) {
            let mut stmt = self.conn.prepare(
                "SELECT i.kind \
                 FROM fts JOIN items i ON i.id = fts.item_id \
                 LEFT JOIN item_rank r ON r.item_id = i.id \
                 WHERE fts MATCH ?1 AND i.exported = 1 AND r.chapter = ?2 \
                 ORDER BY bm25(fts, 0.0, 12.0, 2.5, 1.0) LIMIT ?3",
            )?;
            for row in stmt.query_map(params![fts_q, ch, limit], |r| r.get::<_, String>(0))? {
                *kind_map.entry(row?).or_insert(0) += 1;
            }
        } else {
            let mut stmt = self.conn.prepare(
                "SELECT i.kind \
                 FROM fts JOIN items i ON i.id = fts.item_id \
                 WHERE fts MATCH ?1 AND i.exported = 1 \
                 ORDER BY bm25(fts, 0.0, 12.0, 2.5, 1.0) LIMIT ?2",
            )?;
            for row in stmt.query_map(params![fts_q, limit], |r| r.get::<_, String>(0))? {
                *kind_map.entry(row?).or_insert(0) += 1;
            }
        }
        if self.shared.has_item_rank {
            if let Some(k) = kind_f {
                let mut stmt = self.conn.prepare(
                    "SELECT r.chapter \
                     FROM fts JOIN items i ON i.id = fts.item_id \
                     JOIN item_rank r ON r.item_id = i.id \
                     WHERE fts MATCH ?1 AND i.exported = 1 AND LOWER(i.kind) = LOWER(?2) AND r.chapter != '' \
                     ORDER BY bm25(fts, 0.0, 12.0, 2.5, 1.0) LIMIT ?3",
                )?;
                for row in stmt.query_map(params![fts_q, k, limit], |r| r.get::<_, String>(0))? {
                    *chap_map.entry(row?).or_insert(0) += 1;
                }
            } else {
                let mut stmt = self.conn.prepare(
                    "SELECT r.chapter \
                     FROM fts JOIN items i ON i.id = fts.item_id \
                     JOIN item_rank r ON r.item_id = i.id \
                     WHERE fts MATCH ?1 AND i.exported = 1 AND r.chapter != '' \
                     ORDER BY bm25(fts, 0.0, 12.0, 2.5, 1.0) LIMIT ?2",
                )?;
                for row in stmt.query_map(params![fts_q, limit], |r| r.get::<_, String>(0))? {
                    *chap_map.entry(row?).or_insert(0) += 1;
                }
            }
        }
        let mut kinds: Vec<(String, usize)> = kind_map.into_iter().collect();
        kinds.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let mut chapters: Vec<(String, usize)> = chap_map.into_iter().collect();
        chapters.truncate(500);
        Ok(SpoolFacets { kinds, chapters })
    }

    fn tally_bounded_fts_facets(
        &self,
        fts_q: &str,
        kind_f: Option<&str>,
        chap_f: Option<&str>,
    ) -> Result<SpoolFacets> {
        if self.shared.fts_contentless_v2 {
            self.tally_bounded_fts_facets_v2(fts_q, kind_f, chap_f)
        } else {
            self.tally_bounded_fts_facets_v1(fts_q, kind_f, chap_f)
        }
    }

    fn resolve_search_fts_query(&self, raw_q: &str) -> Result<Option<String>> {
        let Some(smart_q) = build_safe_fts_query_mode(raw_q, FtsQueryMode::SearchSmart) else {
            return Ok(None);
        };
        let p3 = build_safe_fts_query_mode(raw_q, FtsQueryMode::Prefix3);
        if p3.as_deref() == Some(smart_q.as_str()) {
            return Ok(Some(smart_q));
        }
        let test_expr = if self.shared.fts_contentless_v2 {
            compose_v2_fts_expr(&smart_q, None, None)
        } else {
            smart_q.clone()
        };
        if self.has_fts_match(&test_expr)? {
            return Ok(Some(smart_q));
        }
        Ok(p3.or(Some(smart_q)))
    }

    fn query_facets_filtered(
        &self,
        trimmed_q: Option<&str>,
        kind_f: Option<&str>,
        chap_f: Option<&str>,
    ) -> Result<SpoolFacets> {
        if !self.shared.has_item_rank
            && chap_f.is_some()
            && (!self.shared.fts_contentless_v2 || trimmed_q.is_none())
        {
            return Ok(SpoolFacets::default());
        }
        let q_fts = match trimmed_q {
            Some(q) => self.resolve_search_fts_query(q)?,
            None => None,
        };
        if trimmed_q.is_some() && q_fts.is_none() {
            return Ok(SpoolFacets::default());
        }
        if let Some(ref fq) = q_fts {
            let count_expr = if self.shared.fts_contentless_v2 {
                compose_v2_fts_expr(fq, None, None)
            } else {
                fq.clone()
            };
            if self.count_fts_matches(&count_expr)? > FTS_EXACT_FACET_CAP {
                return self.tally_bounded_fts_facets(fq, kind_f, chap_f);
            }
            if self.shared.fts_contentless_v2 {
                return self.query_exact_fts_facets_v2(fq, kind_f, chap_f);
            }
        }

        let mut kinds = Vec::new();
        {
            let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<(String, usize)> {
                let k: String = r.get(0)?;
                let c: i64 = r.get(1)?;
                Ok((k, usize::try_from(c.max(0)).unwrap_or(0)))
            };
            if let Some(ref fq) = q_fts {
                let sql = if self.shared.has_item_rank && chap_f.is_some() {
                    "SELECT i.kind, COUNT(*) \
                     FROM fts JOIN items i ON i.id = fts.item_id \
                     LEFT JOIN item_rank r ON r.item_id = i.id \
                     WHERE fts MATCH ?1 AND i.exported = 1 AND r.chapter = ?2 \
                     GROUP BY i.kind ORDER BY COUNT(*) DESC, i.kind ASC"
                } else {
                    "SELECT i.kind, COUNT(*) \
                     FROM fts JOIN items i ON i.id = fts.item_id \
                     WHERE fts MATCH ?1 AND i.exported = 1 AND (?2 IS NULL OR 0 = 1) \
                     GROUP BY i.kind ORDER BY COUNT(*) DESC, i.kind ASC"
                };
                let mut stmt = self.conn.prepare(sql)?;
                for row in stmt.query_map(params![fq, chap_f], map_row)? {
                    kinds.push(row?);
                }
            } else if let Some(ch) = chap_f.filter(|_| self.shared.has_item_rank) {
                let sql = if self.shared.item_rank_v2 {
                    "SELECT kind, COUNT(*) FROM item_rank \
                     WHERE exported = 1 AND chapter = ?1 \
                     GROUP BY kind ORDER BY COUNT(*) DESC, kind ASC"
                } else {
                    "SELECT i.kind, COUNT(*) \
                     FROM item_rank r CROSS JOIN items i ON i.id = r.item_id \
                     WHERE r.chapter = ?1 AND i.exported = 1 \
                     GROUP BY i.kind ORDER BY COUNT(*) DESC, i.kind ASC"
                };
                let mut stmt = self.conn.prepare(sql)?;
                for row in stmt.query_map(params![ch], map_row)? {
                    kinds.push(row?);
                }
            } else {
                let mut stmt = self.conn.prepare(
                    "SELECT kind, COUNT(*) FROM items WHERE exported = 1 \
                     GROUP BY kind ORDER BY COUNT(*) DESC, kind ASC",
                )?;
                for row in stmt.query_map([], map_row)? {
                    kinds.push(row?);
                }
            }
        }

        let mut chapters = Vec::new();
        if self.shared.has_item_rank {
            let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<(String, usize)> {
                let ch: String = r.get(0)?;
                let c: i64 = r.get(1)?;
                Ok((ch, usize::try_from(c.max(0)).unwrap_or(0)))
            };
            if let Some(ref fq) = q_fts {
                let mut stmt = self.conn.prepare(
                    "SELECT r.chapter, COUNT(*) \
                     FROM fts JOIN items i ON i.id = fts.item_id \
                     JOIN item_rank r ON r.item_id = i.id \
                     WHERE fts MATCH ?1 AND i.exported = 1 AND r.chapter != '' \
                       AND (?2 IS NULL OR lower(i.kind) = lower(?2)) \
                     GROUP BY r.chapter ORDER BY r.chapter ASC LIMIT 500",
                )?;
                for row in stmt.query_map(params![fq, kind_f], map_row)? {
                    chapters.push(row?);
                }
            } else if self.shared.item_rank_v2 {
                if let Some(kf) = kind_f {
                    let klow = kf.to_ascii_lowercase();
                    let mut stmt = self.conn.prepare(
                        "SELECT chapter, COUNT(*) FROM item_rank \
                         WHERE exported = 1 AND kind = ?1 AND chapter != '' \
                         GROUP BY chapter ORDER BY chapter ASC LIMIT 500",
                    )?;
                    for row in stmt.query_map(params![klow], map_row)? {
                        chapters.push(row?);
                    }
                } else {
                    let mut stmt = self.conn.prepare(
                        "SELECT chapter, COUNT(*) FROM item_rank \
                         WHERE exported = 1 AND chapter != '' \
                         GROUP BY chapter ORDER BY chapter ASC LIMIT 500",
                    )?;
                    for row in stmt.query_map([], map_row)? {
                        chapters.push(row?);
                    }
                }
            } else if kind_f.is_none() && !self.shared.has_vendored {
                let mut stmt = self.conn.prepare(
                    "SELECT chapter, COUNT(*) FROM item_rank \
                     WHERE chapter != '' GROUP BY chapter ORDER BY chapter ASC LIMIT 500",
                )?;
                for row in stmt.query_map([], map_row)? {
                    chapters.push(row?);
                }
            } else {
                let mut stmt = self.conn.prepare(
                    "SELECT r.chapter, COUNT(*) \
                     FROM item_rank r CROSS JOIN items i ON i.id = r.item_id \
                     WHERE i.exported = 1 AND r.chapter != '' \
                       AND (?1 IS NULL OR lower(i.kind) = lower(?1)) \
                     GROUP BY r.chapter ORDER BY r.chapter ASC LIMIT 500",
                )?;
                for row in stmt.query_map(params![kind_f], map_row)? {
                    chapters.push(row?);
                }
            }
        }
        Ok(SpoolFacets { kinds, chapters })
    }

    fn query_exact_fts_kinds_v2(&self, expr: &str) -> Result<Vec<(String, usize)>> {
        let mut kinds = Vec::new();
        let mut stmt = self.conn.prepare(
            "SELECT i.kind, COUNT(*) \
             FROM fts CROSS JOIN items i ON i.seq = fts.rowid \
             WHERE fts MATCH ?1 AND i.exported = 1 \
             GROUP BY i.kind ORDER BY COUNT(*) DESC, i.kind ASC",
        )?;
        for row in stmt.query_map(params![expr], |r| {
            let k: String = r.get(0)?;
            let c: i64 = r.get(1)?;
            Ok((k, usize::try_from(c.max(0)).unwrap_or(0)))
        })? {
            kinds.push(row?);
        }
        Ok(kinds)
    }

    fn query_exact_fts_chapters_v2(&self, expr: &str) -> Result<Vec<(String, usize)>> {
        let mut chapters = Vec::new();
        let mut stmt = self.conn.prepare(
            "SELECT r.chapter, COUNT(*) \
             FROM fts CROSS JOIN items i ON i.seq = fts.rowid \
             CROSS JOIN item_rank r ON r.item_id = i.id \
             WHERE fts MATCH ?1 AND i.exported = 1 AND r.chapter != '' \
             GROUP BY r.chapter ORDER BY r.chapter ASC LIMIT 500",
        )?;
        for row in stmt.query_map(params![expr], |r| {
            let k: String = r.get(0)?;
            let c: i64 = r.get(1)?;
            Ok((k, usize::try_from(c.max(0)).unwrap_or(0)))
        })? {
            chapters.push(row?);
        }
        Ok(chapters)
    }

    fn query_exact_fts_facets_v2(
        &self,
        fq: &str,
        kind_f: Option<&str>,
        chap_f: Option<&str>,
    ) -> Result<SpoolFacets> {
        let kinds = self.query_exact_fts_kinds_v2(&compose_v2_fts_expr(fq, None, chap_f))?;
        let chapters = self.query_exact_fts_chapters_v2(&compose_v2_fts_expr(fq, kind_f, None))?;
        Ok(SpoolFacets { kinds, chapters })
    }

    pub fn list_all_items_for_lint(&self) -> Result<Vec<SpoolLintRow>> {
        let mut stmt = self.conn.prepare(
            "SELECT i.id, i.title, i.statement, COALESCE(b.proof_or_prose, ''), COALESCE(b.notes, '') \
             FROM items i LEFT JOIN bodies b ON b.item_id = i.id ORDER BY i.id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok(SpoolLintRow {
                id: r.get(0)?,
                title: r.get(1)?,
                statement: r.get(2)?,
                proof: r.get(3)?,
                notes: r.get(4)?,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("list spool items for lint")
    }

    pub fn list_all_scopes_for_lint(&self) -> Result<Vec<(String, String)>> {
        let mut stmt = self
            .conn
            .prepare("SELECT scope_id, standing_assumptions FROM scopes ORDER BY scope_id")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("list spool scopes for lint")
    }

    pub fn list_all_symbol_stems(&self) -> Result<Vec<String>> {
        let mut stmt = self
            .conn
            .prepare("SELECT DISTINCT stem FROM scope_symbols ORDER BY stem")?;
        let rows = stmt.query_map([], |r| r.get::<_, String>(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("list spool symbol stems")
    }

    pub fn list_all_scope_symbols_for_lint(&self) -> Result<Vec<(String, String, String, String)>> {
        let exp_tex_col = if self.shared.has_scope_expanded_tex {
            "expanded_tex"
        } else {
            "''"
        };
        let sql = format!(
            "SELECT scope_id, stem, tex, {exp_tex_col} FROM scope_symbols ORDER BY scope_id, stem"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("list spool scope symbols for lint")
    }

    pub fn list_inspect_rows(
        &self,
        kind_filter: Option<&str>,
        chapter_filter: Option<&str>,
        has_diagram: bool,
    ) -> Result<Vec<InspectRow>> {
        let kind_f = kind_filter.map(str::trim).filter(|s| !s.is_empty());
        let chap_f = chapter_filter.map(str::trim).filter(|s| !s.is_empty());
        if !self.shared.has_item_rank && chap_f.is_some() {
            return Ok(Vec::new());
        }
        let diag_flag: i64 = i64::from(has_diagram);
        let sql = if self.shared.has_item_rank {
            "SELECT i.id, i.kind, i.title, i.locator, i.scope_id, i.aliases_text, \
                    i.statement, COALESCE(b.proof_or_prose, ''), COALESCE(b.notes, ''), \
                    COALESCE(r.in_degree, 0) \
             FROM items i \
             LEFT JOIN bodies b ON b.item_id = i.id \
             LEFT JOIN item_rank r ON r.item_id = i.id \
             WHERE i.exported = 1 \
               AND (?1 IS NULL OR lower(i.kind) = lower(?1)) \
               AND (?2 IS NULL OR r.chapter = ?2) \
               AND (?3 = 0 OR i.statement LIKE '%```xymatrix%' OR i.statement LIKE '%```tikzcd%' \
                    OR COALESCE(b.proof_or_prose, '') LIKE '%```xymatrix%' \
                    OR COALESCE(b.proof_or_prose, '') LIKE '%```tikzcd%') \
             ORDER BY i.id ASC"
        } else {
            "SELECT i.id, i.kind, i.title, i.locator, i.scope_id, i.aliases_text, \
                    i.statement, COALESCE(b.proof_or_prose, ''), COALESCE(b.notes, ''), 0 \
             FROM items i LEFT JOIN bodies b ON b.item_id = i.id \
             WHERE i.exported = 1 \
               AND (?1 IS NULL OR lower(i.kind) = lower(?1)) \
               AND (?2 IS NULL OR 0 = 1) \
               AND (?3 = 0 OR i.statement LIKE '%```xymatrix%' OR i.statement LIKE '%```tikzcd%' \
                    OR COALESCE(b.proof_or_prose, '') LIKE '%```xymatrix%' \
                    OR COALESCE(b.proof_or_prose, '') LIKE '%```tikzcd%') \
             ORDER BY i.id ASC"
        };
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map(params![kind_f, chap_f, diag_flag], |r| {
            let deg: i64 = r.get(9)?;
            Ok(InspectRow {
                id: r.get(0)?,
                kind: r.get(1)?,
                title: r.get(2)?,
                locator: r.get(3)?,
                scope_id: r.get(4)?,
                aliases: r.get(5)?,
                statement: r.get(6)?,
                proof: r.get(7)?,
                notes: r.get(8)?,
                in_degree: usize::try_from(deg.max(0)).unwrap_or(0),
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("list inspect rows")
    }

    pub fn compute_inspect_stats(&self) -> Result<InspectStats> {
        let total: i64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM items WHERE exported = 1", [], |r| {
                    r.get(0)
                })?;
        let dups: i64 = self.conn.query_row(
            "SELECT COALESCE(SUM(cnt - 1), 0) FROM (\
                SELECT COUNT(*) AS cnt FROM items \
                WHERE exported = 1 AND trim(title) != '' \
                GROUP BY lower(trim(title)) HAVING cnt > 1\
            )",
            [],
            |r| r.get(0),
        )?;
        let empty_stmt: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM items WHERE exported = 1 AND trim(statement) = ''",
            [],
            |r| r.get(0),
        )?;
        let empty_proof: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM items i LEFT JOIN bodies b ON b.item_id = i.id \
             WHERE i.exported = 1 AND trim(COALESCE(b.proof_or_prose, '')) = ''",
            [],
            |r| r.get(0),
        )?;
        let with_diag: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM items i LEFT JOIN bodies b ON b.item_id = i.id \
             WHERE i.exported = 1 \
               AND (i.statement LIKE '%```xymatrix%' OR i.statement LIKE '%```tikzcd%' \
                    OR COALESCE(b.proof_or_prose, '') LIKE '%```xymatrix%' \
                    OR COALESCE(b.proof_or_prose, '') LIKE '%```tikzcd%')",
            [],
            |r| r.get(0),
        )?;
        let missing_chap: i64 = if self.shared.has_item_rank {
            self.conn.query_row(
                "SELECT COUNT(*) FROM items i LEFT JOIN item_rank r ON r.item_id = i.id \
                 WHERE i.exported = 1 AND trim(COALESCE(r.chapter, '')) = ''",
                [],
                |r| r.get(0),
            )?
        } else {
            total
        };
        Ok(InspectStats {
            total_items: usize::try_from(total.max(0)).unwrap_or(0),
            duplicate_titles: usize::try_from(dups.max(0)).unwrap_or(0),
            empty_statements: usize::try_from(empty_stmt.max(0)).unwrap_or(0),
            empty_proofs: usize::try_from(empty_proof.max(0)).unwrap_or(0),
            items_with_diagrams: usize::try_from(with_diag.max(0)).unwrap_or(0),
            missing_chapter_locator: usize::try_from(missing_chap.max(0)).unwrap_or(0),
        })
    }

    pub fn search_fts(
        &self,
        mount: &str,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SpoolSearchHit>> {
        Ok(self
            .search_fts_filtered(mount, query, &SpoolSearchFilters::default(), 0, limit)?
            .hits)
    }

    fn map_ranked_browse_row(
        &self,
        mount: &str,
        cite_key: &str,
        r: &rusqlite::Row<'_>,
    ) -> rusqlite::Result<SpoolSearchHit> {
        let stmt_txt: String = r.get(5)?;
        let raw_state: String = r.get(4)?;
        let deg: i64 = r.get(6)?;
        Ok(SpoolSearchHit {
            mount: mount.to_string(),
            pack_name: self.shared.manifest.name.clone(),
            spool_kind: self.shared.manifest.kind.clone(),
            cite_key: cite_key.to_string(),
            id: r.get(0)?,
            kind: r.get(1)?,
            title: r.get(2)?,
            locator: r.get(3)?,
            state: SpoolItem::normalized_state(&raw_state),
            snippet: stmt_txt.chars().take(160).collect(),
            score: 0.0,
            in_degree: usize::try_from(deg.max(0)).unwrap_or(0),
            match_tier: 4,
            chapter: r.get(7)?,
        })
    }

    fn query_empty_v2(
        &self,
        mount: &str,
        kind_filter: Option<&str>,
        chapter_filter: Option<&str>,
        offset: usize,
        lim: usize,
    ) -> Result<(usize, Vec<SpoolSearchHit>)> {
        let cite_key = self.shared.manifest.effective_cite_key();
        let lim_i64 = i64::try_from(lim).unwrap_or(50);
        let off_i64 = i64::try_from(offset).unwrap_or(0);
        let kind_low = kind_filter.map(str::to_ascii_lowercase);
        match (chapter_filter, kind_low.as_deref()) {
            (None, None) => {
                let total = self.item_count()?;
                let mut stmt = self.conn.prepare(
                    "SELECT i.id, i.kind, i.title, i.locator, i.state, i.statement, \
                            r.in_degree, r.chapter \
                     FROM item_rank r CROSS JOIN items i ON i.seq = r.item_rowid \
                     WHERE r.exported = 1 \
                     ORDER BY r.kind_tier ASC, r.in_degree DESC, r.item_rowid ASC \
                     LIMIT ?1 OFFSET ?2",
                )?;
                let rows = stmt.query_map(params![lim_i64, off_i64], |r| {
                    self.map_ranked_browse_row(mount, &cite_key, r)
                })?;
                let hits = rows
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .context("list v2 unfiltered spool items")?;
                Ok((total, hits))
            }
            (None, Some(klow)) => {
                let total = self
                    .shared
                    .unfiltered_facets
                    .get()
                    .and_then(|f| {
                        f.kinds
                            .iter()
                            .find(|(k, _)| k.eq_ignore_ascii_case(klow))
                            .map(|(_, c)| *c)
                    })
                    .map_or_else(
                        || -> Result<usize> {
                            let n: i64 = self.conn.query_row(
                                "SELECT COUNT(*) FROM item_rank WHERE exported = 1 AND kind = ?1",
                                params![klow],
                                |r| r.get(0),
                            )?;
                            Ok(usize::try_from(n.max(0)).unwrap_or(0))
                        },
                        Ok,
                    )?;
                let mut stmt = self.conn.prepare(
                    "SELECT i.id, i.kind, i.title, i.locator, i.state, i.statement, \
                            r.in_degree, r.chapter \
                     FROM item_rank r CROSS JOIN items i ON i.seq = r.item_rowid \
                     WHERE r.exported = 1 AND r.kind = ?1 \
                     ORDER BY r.in_degree DESC, r.item_rowid ASC LIMIT ?2 OFFSET ?3",
                )?;
                let rows = stmt.query_map(params![klow, lim_i64, off_i64], |r| {
                    self.map_ranked_browse_row(mount, &cite_key, r)
                })?;
                let hits = rows
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .context("list v2 kind spool items")?;
                Ok((total, hits))
            }
            (Some(ch), None) => {
                let total_i64: i64 = self.conn.query_row(
                    "SELECT COUNT(*) FROM item_rank WHERE exported = 1 AND chapter = ?1",
                    params![ch],
                    |r| r.get(0),
                )?;
                let mut stmt = self.conn.prepare(
                    "SELECT i.id, i.kind, i.title, i.locator, i.state, i.statement, \
                            r.in_degree, r.chapter \
                     FROM item_rank r CROSS JOIN items i ON i.seq = r.item_rowid \
                     WHERE r.exported = 1 AND r.chapter = ?1 \
                     ORDER BY r.kind_tier ASC, r.in_degree DESC, r.item_rowid ASC \
                     LIMIT ?2 OFFSET ?3",
                )?;
                let rows = stmt.query_map(params![ch, lim_i64, off_i64], |r| {
                    self.map_ranked_browse_row(mount, &cite_key, r)
                })?;
                let hits = rows
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .context("list v2 chapter spool items")?;
                Ok((usize::try_from(total_i64.max(0)).unwrap_or(0), hits))
            }
            (Some(ch), Some(klow)) => {
                let total_i64: i64 = self.conn.query_row(
                    "SELECT COUNT(*) FROM item_rank \
                     WHERE exported = 1 AND chapter = ?1 AND kind = ?2",
                    params![ch, klow],
                    |r| r.get(0),
                )?;
                let mut stmt = self.conn.prepare(
                    "SELECT i.id, i.kind, i.title, i.locator, i.state, i.statement, \
                            r.in_degree, r.chapter \
                     FROM item_rank r CROSS JOIN items i ON i.seq = r.item_rowid \
                     WHERE r.exported = 1 AND r.chapter = ?1 AND r.kind = ?2 \
                     ORDER BY r.in_degree DESC, r.item_rowid ASC LIMIT ?3 OFFSET ?4",
                )?;
                let rows = stmt.query_map(params![ch, klow, lim_i64, off_i64], |r| {
                    self.map_ranked_browse_row(mount, &cite_key, r)
                })?;
                let hits = rows
                    .collect::<rusqlite::Result<Vec<_>>>()
                    .context("list v2 chapter+kind spool items")?;
                Ok((usize::try_from(total_i64.max(0)).unwrap_or(0), hits))
            }
        }
    }

    fn query_unfiltered_ranked(
        &self,
        mount: &str,
        offset: usize,
        lim: usize,
    ) -> Result<(usize, Vec<SpoolSearchHit>)> {
        if self.shared.item_rank_v2 {
            return self.query_empty_v2(mount, None, None, offset, lim);
        }
        const LARGE_SPOOL_ITEM_RANK_THRESHOLD: usize = 50_000;
        let total = self.item_count()?;
        let cite_key = self.shared.manifest.effective_cite_key();
        let lim_i64 = i64::try_from(lim).unwrap_or(50);
        let off_i64 = i64::try_from(offset).unwrap_or(0);
        let hits = if total > LARGE_SPOOL_ITEM_RANK_THRESHOLD {
            let cand_lim = i64::try_from(offset.saturating_add(lim).saturating_add(512).min(total))
                .unwrap_or(1024);
            let mut stmt = self.conn.prepare(
                "SELECT i.id, i.kind, i.title, i.locator, i.state, i.statement, \
                        r.in_degree, r.chapter \
                 FROM (SELECT item_id, in_degree, chapter FROM item_rank \
                       ORDER BY in_degree DESC, item_id ASC LIMIT ?1) r \
                 CROSS JOIN items i ON i.id = r.item_id \
                 WHERE i.exported = 1 \
                 ORDER BY (CASE WHEN lower(i.kind) IN ('situation','remark','example','exercise') THEN 1 ELSE 0 END), \
                          r.in_degree DESC, i.id ASC LIMIT ?2 OFFSET ?3",
            )?;
            let rows = stmt.query_map(params![cand_lim, lim_i64, off_i64], |r| {
                self.map_ranked_browse_row(mount, &cite_key, r)
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
                .context("list large ranked spool items")?
        } else {
            let mut stmt = self.conn.prepare(
                "SELECT i.id, i.kind, i.title, i.locator, i.state, i.statement, \
                        COALESCE(r.in_degree, 0), COALESCE(r.chapter, '') \
                 FROM items i LEFT JOIN item_rank r ON r.item_id = i.id \
                 WHERE i.exported = 1 \
                 ORDER BY (CASE WHEN lower(i.kind) IN ('situation','remark','example','exercise') THEN 1 ELSE 0 END), \
                          COALESCE(r.in_degree, 0) DESC, i.id ASC LIMIT ?1 OFFSET ?2",
            )?;
            let rows = stmt.query_map(params![lim_i64, off_i64], |r| {
                self.map_ranked_browse_row(mount, &cite_key, r)
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
                .context("list ranked spool items")?
        };
        Ok((total, hits))
    }

    fn search_empty_filtered(
        &self,
        mount: &str,
        kind_filter: Option<&str>,
        chapter_filter: Option<&str>,
        offset: usize,
        lim: usize,
    ) -> Result<SpoolSearchPage> {
        const UNFILTERED_CACHE_CAP: usize = 500;
        if !self.shared.has_item_rank && chapter_filter.is_some() {
            return Ok(SpoolSearchPage::default());
        }
        if self.shared.has_item_rank && kind_filter.is_none() && chapter_filter.is_none() {
            if offset.saturating_add(lim) <= UNFILTERED_CACHE_CAP {
                let (total, cached) = if let Some(pair) = self.shared.unfiltered_browse.get() {
                    pair
                } else {
                    let computed = self.query_unfiltered_ranked(mount, 0, UNFILTERED_CACHE_CAP)?;
                    let _ = self.shared.unfiltered_browse.set(computed);
                    match self.shared.unfiltered_browse.get() {
                        Some(pair) => pair,
                        None => return Ok(SpoolSearchPage::default()),
                    }
                };
                let hits: Vec<SpoolSearchHit> = cached
                    .iter()
                    .skip(offset)
                    .take(lim)
                    .cloned()
                    .map(|mut h| {
                        h.mount = mount.to_string();
                        h
                    })
                    .collect();
                let has_more = offset.saturating_add(hits.len()) < *total;
                let facets_by_mount = (offset == 0)
                    .then(|| self.list_facets().ok())
                    .flatten()
                    .map(|f| BTreeMap::from([(mount.to_string(), f)]));
                return Ok(SpoolSearchPage {
                    hits,
                    total: *total,
                    has_more,
                    capped_total: None,
                    facets_by_mount,
                });
            }
            let (total, hits) = self.query_unfiltered_ranked(mount, offset, lim)?;
            let has_more = offset.saturating_add(hits.len()) < total;
            return Ok(SpoolSearchPage {
                hits,
                total,
                has_more,
                capped_total: None,
                facets_by_mount: None,
            });
        }

        if self.shared.item_rank_v2 {
            let (total, hits) =
                self.query_empty_v2(mount, kind_filter, chapter_filter, offset, lim)?;
            let has_more = offset.saturating_add(hits.len()) < total;
            return Ok(SpoolSearchPage {
                hits,
                total,
                has_more,
                capped_total: None,
                facets_by_mount: None,
            });
        }

        let lim_i64 = i64::try_from(lim).unwrap_or(50);
        let off_i64 = i64::try_from(offset).unwrap_or(0);
        let cite_key = self.shared.manifest.effective_cite_key();
        let (total_i64, hits) = if self.shared.has_item_rank {
            if let Some(ch) = chapter_filter {
                let total_i64: i64 = self.conn.query_row(
                    "SELECT COUNT(*) FROM item_rank r CROSS JOIN items i ON i.id = r.item_id \
                     WHERE r.chapter = ?1 AND i.exported = 1 \
                       AND (?2 IS NULL OR lower(i.kind) = lower(?2))",
                    params![ch, kind_filter],
                    |r| r.get(0),
                )?;
                let mut stmt = self.conn.prepare(
                    "SELECT i.id, i.kind, i.title, i.locator, i.state, i.statement, \
                            r.in_degree, r.chapter \
                     FROM item_rank r CROSS JOIN items i ON i.id = r.item_id \
                     WHERE r.chapter = ?1 AND i.exported = 1 \
                       AND (?2 IS NULL OR lower(i.kind) = lower(?2)) \
                     ORDER BY (CASE WHEN ?2 IS NULL AND lower(i.kind) IN ('situation','remark','example','exercise') THEN 1 ELSE 0 END), \
                              r.in_degree DESC, i.id ASC LIMIT ?3 OFFSET ?4",
                )?;
                let rows = stmt.query_map(params![ch, kind_filter, lim_i64, off_i64], |r| {
                    self.map_ranked_browse_row(mount, &cite_key, r)
                })?;
                (
                    total_i64,
                    rows.collect::<rusqlite::Result<Vec<_>>>()
                        .context("list chapter ranked spool items")?,
                )
            } else {
                let total_i64: i64 = self.conn.query_row(
                    "SELECT COUNT(*) FROM items \
                     WHERE exported = 1 AND (?1 IS NULL OR lower(kind) = lower(?1))",
                    params![kind_filter],
                    |r| r.get(0),
                )?;
                let mut stmt = self.conn.prepare(
                    "SELECT i.id, i.kind, i.title, i.locator, i.state, i.statement, \
                            r.in_degree, r.chapter \
                     FROM item_rank r CROSS JOIN items i ON i.id = r.item_id \
                     WHERE i.exported = 1 \
                       AND (?1 IS NULL OR lower(i.kind) = lower(?1)) \
                     ORDER BY r.in_degree DESC, r.item_id ASC LIMIT ?2 OFFSET ?3",
                )?;
                let rows = stmt.query_map(params![kind_filter, lim_i64, off_i64], |r| {
                    self.map_ranked_browse_row(mount, &cite_key, r)
                })?;
                (
                    total_i64,
                    rows.collect::<rusqlite::Result<Vec<_>>>()
                        .context("list kind ranked spool items")?,
                )
            }
        } else {
            let total_i64: i64 = self.conn.query_row(
                "SELECT COUNT(*) FROM items WHERE exported = 1 \
                 AND (?1 IS NULL OR lower(kind) = lower(?1))",
                params![kind_filter],
                |r| r.get(0),
            )?;
            let mut stmt = self.conn.prepare(
                "SELECT id, kind, title, locator, state, statement \
                 FROM items WHERE exported = 1 \
                   AND (?1 IS NULL OR lower(kind) = lower(?1)) \
                 ORDER BY id LIMIT ?2 OFFSET ?3",
            )?;
            let rows = stmt.query_map(params![kind_filter, lim_i64, off_i64], |r| {
                let stmt_txt: String = r.get(5)?;
                let raw_state: String = r.get(4)?;
                Ok(SpoolSearchHit {
                    mount: mount.to_string(),
                    pack_name: self.shared.manifest.name.clone(),
                    spool_kind: self.shared.manifest.kind.clone(),
                    cite_key: cite_key.clone(),
                    id: r.get(0)?,
                    kind: r.get(1)?,
                    title: r.get(2)?,
                    locator: r.get(3)?,
                    state: SpoolItem::normalized_state(&raw_state),
                    snippet: stmt_txt.chars().take(160).collect(),
                    score: 0.0,
                    in_degree: 0,
                    match_tier: 4,
                    chapter: String::new(),
                })
            })?;
            (
                total_i64,
                rows.collect::<rusqlite::Result<Vec<_>>>()
                    .context("list spool items")?,
            )
        };
        let total = usize::try_from(total_i64.max(0)).unwrap_or(0);
        let has_more = offset.saturating_add(hits.len()) < total;
        let facets_by_mount = (offset == 0 && kind_filter.is_none() && chapter_filter.is_none())
            .then(|| self.list_facets().ok())
            .flatten()
            .map(|f| BTreeMap::from([(mount.to_string(), f)]));
        Ok(SpoolSearchPage {
            hits,
            total,
            has_more,
            capped_total: None,
            facets_by_mount,
        })
    }

    pub fn search_fts_filtered(
        &self,
        mount: &str,
        query: &str,
        filters: &SpoolSearchFilters,
        offset: usize,
        limit: usize,
    ) -> Result<SpoolSearchPage> {
        self.search_fts_filtered_opts(mount, query, filters, offset, limit, true)
    }

    pub(crate) fn search_fts_filtered_no_snippets(
        &self,
        mount: &str,
        query: &str,
        filters: &SpoolSearchFilters,
        offset: usize,
        limit: usize,
    ) -> Result<SpoolSearchPage> {
        self.search_fts_filtered_opts(mount, query, filters, offset, limit, false)
    }

    fn search_fts_filtered_opts(
        &self,
        mount: &str,
        query: &str,
        filters: &SpoolSearchFilters,
        offset: usize,
        limit: usize,
        populate_snippets: bool,
    ) -> Result<SpoolSearchPage> {
        let _guard = ScopedSpoolTimeout::arm(self.interrupt_handle(), SPOOL_QUERY_TIMEOUT);
        let lim = limit.clamp(1, 600);
        let kind_filter = filters
            .kind
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let chapter_filter = filters
            .chapter
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let q_trim = query.trim();
        if q_trim.is_empty() {
            return self.search_empty_filtered(mount, kind_filter, chapter_filter, offset, lim);
        }

        let cite_key = self.shared.manifest.effective_cite_key();
        let mut hits: Vec<SpoolSearchHit> = Vec::new();
        let mut exact_id: Option<String> = None;
        if let Some(exact) = self.get_item_loose(q_trim)?
            && exact.exported
            && kind_filter.is_none_or(|k| exact.kind.eq_ignore_ascii_case(k))
            && chapter_filter.is_none_or(|ch| {
                self.item_chapter(&exact.id)
                    .ok()
                    .as_deref()
                    .is_some_and(|c| c == ch)
            })
        {
            let deg = self.item_in_degree(&exact.id)?;
            let ch = self.item_chapter(&exact.id)?;
            exact_id = Some(exact.id.clone());
            hits.push(SpoolSearchHit {
                mount: mount.to_string(),
                pack_name: self.shared.manifest.name.clone(),
                spool_kind: self.shared.manifest.kind.clone(),
                cite_key: cite_key.clone(),
                id: exact.id,
                kind: exact.kind,
                title: exact.title,
                locator: exact.locator,
                state: exact.state,
                snippet: exact.statement.chars().take(160).collect(),
                score: -1000.0,
                in_degree: deg,
                match_tier: 0,
                chapter: ch,
            });
        }

        let norm_q = normalize_rank_text(q_trim);
        let q_tokens: Vec<String> = norm_q.split_whitespace().map(str::to_string).collect();
        let mut total = hits.len();
        if let Some(fts_q) = self.resolve_search_fts_query(query)? {
            let (fts_count, exact_in_fts, mut fts_hits) = if self.shared.fts_contentless_v2 {
                let expr = compose_v2_fts_expr(&fts_q, kind_filter, chapter_filter);
                let cnt = self.count_fts_matches(&expr)?;
                let ex_hit = if let Some(ref eid) = exact_id {
                    self.conn
                        .query_row(
                            "SELECT 1 FROM items i JOIN fts ON fts.rowid = i.seq \
                             WHERE i.id = ?1 AND fts MATCH ?2 LIMIT 1",
                            params![eid, &expr],
                            |r| r.get::<_, i64>(0),
                        )
                        .optional()?
                        .is_some()
                } else {
                    false
                };
                let top_rows = self.fts_top_rowids_v2(&expr, FTS_RERANK_POOL)?;
                let hctx = FtsHydrateCtx {
                    mount,
                    cite_key: &cite_key,
                    exact_id: exact_id.as_deref(),
                    norm_q: &norm_q,
                    q_tokens: &q_tokens,
                };
                let hydrated = self.hydrate_fts_hits_v2(&hctx, &top_rows)?;
                (cnt, ex_hit, hydrated)
            } else if !self.shared.has_item_rank && chapter_filter.is_some() {
                (0, false, Vec::new())
            } else {
                let unfiltered = kind_filter.is_none() && chapter_filter.is_none();
                let cnt = if unfiltered {
                    self.count_fts_matches(&fts_q)?
                } else {
                    let count_sql = if self.shared.has_item_rank {
                        "SELECT COUNT(*) FROM fts JOIN items i ON i.id = fts.item_id \
                         LEFT JOIN item_rank r ON r.item_id = i.id \
                         WHERE fts MATCH ?1 AND i.exported = 1 \
                           AND (?2 IS NULL OR lower(i.kind) = lower(?2)) \
                           AND (?3 IS NULL OR r.chapter = ?3)"
                    } else {
                        "SELECT COUNT(*) FROM fts JOIN items i ON i.id = fts.item_id \
                         WHERE fts MATCH ?1 AND i.exported = 1 \
                           AND (?2 IS NULL OR lower(i.kind) = lower(?2)) \
                           AND (?3 IS NULL OR 0 = 1)"
                    };
                    let n: i64 = self.conn.query_row(
                        count_sql,
                        params![&fts_q, kind_filter, chapter_filter],
                        |r| r.get(0),
                    )?;
                    usize::try_from(n.max(0)).unwrap_or(0)
                };
                let ex_hit = if let Some(ref eid) = exact_id {
                    self.conn
                        .query_row(
                            "SELECT 1 FROM fts WHERE fts MATCH ?1 AND item_id = ?2 LIMIT 1",
                            params![&fts_q, eid],
                            |r| r.get::<_, i64>(0),
                        )
                        .optional()?
                        .is_some()
                } else {
                    false
                };
                let hctx = FtsHydrateCtx {
                    mount,
                    cite_key: &cite_key,
                    exact_id: exact_id.as_deref(),
                    norm_q: &norm_q,
                    q_tokens: &q_tokens,
                };
                let hydrated = if unfiltered {
                    let top_ids = self.fts_top_ids(&fts_q, FTS_RERANK_POOL)?;
                    self.hydrate_fts_hits(&hctx, &top_ids)?
                } else {
                    self.query_v1_filtered_fts(&hctx, &fts_q, kind_filter, chapter_filter)?
                };
                (cnt, ex_hit, hydrated)
            };
            total = if exact_in_fts {
                fts_count
            } else {
                fts_count.saturating_add(usize::from(exact_id.is_some()))
            };
            fts_hits.sort_by(|a, b| {
                a.score
                    .total_cmp(&b.score)
                    .then_with(|| b.in_degree.cmp(&a.in_degree))
                    .then_with(|| a.id.cmp(&b.id))
            });
            hits.extend(fts_hits);
        }

        let facets_by_mount = (offset == 0 && kind_filter.is_none() && chapter_filter.is_none())
            .then(|| BTreeMap::from([(mount.to_string(), tally_facets_from_hits(&hits))]));
        let reachable = hits.len();
        let mut page_hits: Vec<SpoolSearchHit> = hits.into_iter().skip(offset).take(lim).collect();
        if populate_snippets {
            self.populate_hit_snippets(&mut page_hits, &q_tokens)?;
        }
        let has_more = offset.saturating_add(page_hits.len()) < reachable;
        let capped_total = (total > reachable).then_some(reachable);
        Ok(SpoolSearchPage {
            hits: page_hits,
            total,
            has_more,
            capped_total,
            facets_by_mount,
        })
    }

    fn query_v1_filtered_fts(
        &self,
        ctx: &FtsHydrateCtx<'_>,
        fts_q: &str,
        kind_filter: Option<&str>,
        chapter_filter: Option<&str>,
    ) -> Result<Vec<SpoolSearchHit>> {
        if !self.shared.has_item_rank && chapter_filter.is_some() {
            return Ok(Vec::new());
        }
        let pool_n = i64::try_from(FTS_RERANK_POOL).unwrap_or(600);
        let query_sql = if self.shared.has_item_rank {
            "SELECT i.id, i.kind, i.title, i.locator, i.state, \
                    bm25(fts, 0.0, 12.0, 2.5, 1.0), \
                    COALESCE(r.in_degree, 0), COALESCE(r.chapter, '') \
             FROM fts JOIN items i ON i.id = fts.item_id \
             LEFT JOIN item_rank r ON r.item_id = i.id \
             WHERE fts MATCH ?1 AND i.exported = 1 \
               AND (?2 IS NULL OR lower(i.kind) = lower(?2)) \
               AND (?3 IS NULL OR r.chapter = ?3) \
             ORDER BY bm25(fts, 0.0, 12.0, 2.5, 1.0), i.id LIMIT ?4"
        } else {
            "SELECT i.id, i.kind, i.title, i.locator, i.state, \
                    bm25(fts, 0.0, 12.0, 2.5, 1.0), 0, '' \
             FROM fts JOIN items i ON i.id = fts.item_id \
             WHERE fts MATCH ?1 AND i.exported = 1 \
               AND (?2 IS NULL OR lower(i.kind) = lower(?2)) \
               AND (?3 IS NULL OR 0 = 1) \
             ORDER BY bm25(fts, 0.0, 12.0, 2.5, 1.0), i.id LIMIT ?4"
        };
        let mut stmt = self.conn.prepare(query_sql)?;
        let rows = stmt.query_map(params![fts_q, kind_filter, chapter_filter, pool_n], |r| {
            let raw_state: String = r.get(4)?;
            let kind: String = r.get(1)?;
            let title: String = r.get(2)?;
            let bm25_raw: f64 = r.get(5)?;
            let deg_i64: i64 = r.get(6)?;
            let in_degree = usize::try_from(deg_i64.max(0)).unwrap_or(0);
            let (match_tier, score) =
                rerank_hit_score(bm25_raw, &title, &kind, in_degree, ctx.norm_q, ctx.q_tokens);
            Ok(SpoolSearchHit {
                mount: ctx.mount.to_string(),
                pack_name: self.shared.manifest.name.clone(),
                spool_kind: self.shared.manifest.kind.clone(),
                cite_key: ctx.cite_key.to_string(),
                id: r.get(0)?,
                kind,
                title,
                locator: r.get(3)?,
                state: SpoolItem::normalized_state(&raw_state),
                snippet: String::new(),
                score,
                in_degree,
                match_tier,
                chapter: r.get(7)?,
            })
        })?;
        let mut collected = Vec::new();
        for row in rows {
            let hit = row?;
            if ctx.exact_id != Some(hit.id.as_str()) {
                collected.push(hit);
            }
        }
        Ok(collected)
    }

    fn suggest_id_prefix(
        &self,
        mount: &str,
        cite_key: &str,
        prefix: &str,
        exact_id: Option<&str>,
        limit: usize,
    ) -> Result<Vec<SpoolSearchHit>> {
        let Some((lo, hi)) = next_nocase_prefix_bound(prefix) else {
            return Ok(Vec::new());
        };
        let lim_i64 = i64::try_from(limit.clamp(1, 30)).unwrap_or(20);
        let sql = if self.shared.has_item_rank {
            "SELECT i.id, i.kind, i.title, i.locator, i.state, \
                    COALESCE(r.in_degree, 0), COALESCE(r.chapter, '') \
             FROM items i LEFT JOIN item_rank r ON r.item_id = i.id \
             WHERE i.id COLLATE NOCASE >= ?1 AND i.id COLLATE NOCASE < ?2 \
               AND i.exported = 1 \
             ORDER BY i.id COLLATE NOCASE ASC LIMIT ?3"
        } else {
            "SELECT id, kind, title, locator, state, 0, '' \
             FROM items \
             WHERE id COLLATE NOCASE >= ?1 AND id COLLATE NOCASE < ?2 \
               AND exported = 1 \
             ORDER BY id COLLATE NOCASE ASC LIMIT ?3"
        };
        let mut stmt = self.conn.prepare(sql)?;
        let rows = stmt.query_map(params![lo, hi, lim_i64], |r| {
            let raw_state: String = r.get(4)?;
            let deg_i64: i64 = r.get(5)?;
            Ok(SpoolSearchHit {
                mount: mount.to_string(),
                pack_name: self.shared.manifest.name.clone(),
                spool_kind: self.shared.manifest.kind.clone(),
                cite_key: cite_key.to_string(),
                id: r.get(0)?,
                kind: r.get(1)?,
                title: r.get(2)?,
                locator: r.get(3)?,
                state: SpoolItem::normalized_state(&raw_state),
                snippet: String::new(),
                score: -500.0,
                in_degree: usize::try_from(deg_i64.max(0)).unwrap_or(0),
                match_tier: 1,
                chapter: r.get(6)?,
            })
        })?;
        let mut out = Vec::new();
        for row in rows {
            let hit = row?;
            if exact_id != Some(hit.id.as_str()) {
                out.push(hit);
            }
        }
        Ok(out)
    }

    /// Lightweight autocomplete search: skips `COUNT(*)` and `snippet()`, caps FTS pool to 60.
    pub fn suggest_fts(
        &self,
        mount: &str,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SpoolSearchHit>> {
        let _guard = ScopedSpoolTimeout::arm(self.interrupt_handle(), SPOOL_QUERY_TIMEOUT);
        let lim = limit.clamp(1, 60);
        let q_trim = query.trim();
        let cite_key = self.shared.manifest.effective_cite_key();
        if q_trim.is_empty() {
            let mut page = self.search_empty_filtered(mount, None, None, 0, lim)?;
            for h in &mut page.hits {
                h.snippet.clear();
            }
            return Ok(page.hits);
        }

        let mut hits = Vec::new();
        let mut exact_id: Option<String> = None;
        if let Some(exact) = self.get_item_loose(q_trim)?
            && exact.exported
        {
            let deg = self.item_in_degree(&exact.id)?;
            let ch = self.item_chapter(&exact.id)?;
            exact_id = Some(exact.id.clone());
            hits.push(SpoolSearchHit {
                mount: mount.to_string(),
                pack_name: self.shared.manifest.name.clone(),
                spool_kind: self.shared.manifest.kind.clone(),
                cite_key: cite_key.clone(),
                id: exact.id,
                kind: exact.kind,
                title: exact.title,
                locator: exact.locator,
                state: exact.state,
                snippet: String::new(),
                score: -1000.0,
                in_degree: deg,
                match_tier: 0,
                chapter: ch,
            });
        }
        let mut seen_ids: BTreeSet<String> = hits.iter().map(|h| h.id.clone()).collect();
        if q_trim.len() >= 2 && !q_trim.chars().any(char::is_whitespace) {
            let id_hits =
                self.suggest_id_prefix(mount, &cite_key, q_trim, exact_id.as_deref(), lim.min(20))?;
            for h in id_hits {
                if seen_ids.insert(h.id.clone()) {
                    hits.push(h);
                }
            }
        }
        let large_spool = self.item_count().unwrap_or(0) > LARGE_SPOOL_SUGGEST_THRESHOLD;
        let norm_q = normalize_rank_text(q_trim);
        let q_tokens: Vec<String> = norm_q.split_whitespace().map(str::to_string).collect();
        let skip_heavy_fts = large_spool
            && (q_trim.chars().count() <= 2
                || (q_tokens.len() == 1 && is_high_freq_stopword(&q_tokens[0])));
        if !skip_heavy_fts
            && let Some(base_fts) = build_safe_fts_query_mode(query, FtsQueryMode::Suggest)
        {
            let title_only = q_trim.len() <= 2;
            let hctx = FtsHydrateCtx {
                mount,
                cite_key: &cite_key,
                exact_id: exact_id.as_deref(),
                norm_q: &norm_q,
                q_tokens: &q_tokens,
            };
            let mut fts_hits = if self.shared.fts_contentless_v2 {
                let expr = if title_only {
                    format!("{{title aliases_text}} : ({base_fts})")
                } else {
                    compose_v2_fts_expr(&base_fts, None, None)
                };
                let top_rows = self.fts_top_rowids_v2(&expr, lim.max(60))?;
                self.hydrate_fts_hits_v2(&hctx, &top_rows)?
            } else {
                let fts_q = if title_only {
                    format!("{{title aliases_text}} : ({base_fts})")
                } else {
                    base_fts
                };
                let top_ids = self.fts_top_ids(&fts_q, lim.max(60))?;
                self.hydrate_fts_hits(&hctx, &top_ids)?
            };
            fts_hits.sort_by(|a, b| {
                a.score
                    .total_cmp(&b.score)
                    .then_with(|| b.in_degree.cmp(&a.in_degree))
                    .then_with(|| a.id.cmp(&b.id))
            });
            for h in fts_hits {
                if seen_ids.insert(h.id.clone()) {
                    hits.push(h);
                }
            }
        }
        hits.truncate(lim);
        Ok(hits)
    }

    pub fn suggest_symbols(
        &self,
        mount: &str,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SpoolSymbolHit>> {
        let _guard = ScopedSpoolTimeout::arm(self.interrupt_handle(), SPOOL_QUERY_TIMEOUT);
        let lim = i64::try_from(limit.clamp(1, 50)).unwrap_or(12);
        let q = query.trim().trim_start_matches('\\').to_ascii_lowercase();
        let pattern = format!("%{q}%");
        let prefix_pat = format!("{q}%");
        let exp_tex_col = if self.shared.has_scope_expanded_tex {
            "expanded_tex"
        } else {
            "''"
        };
        let exp_typ_col = if self.shared.has_scope_expanded_typst {
            "expanded_typst"
        } else {
            "''"
        };
        let mut where_parts = vec!["lower(stem) LIKE ?1", "lower(definition) LIKE ?1"];
        if self.shared.has_scope_expanded_tex {
            where_parts.push("lower(expanded_tex) LIKE ?1");
        }
        if self.shared.has_scope_expanded_typst {
            where_parts.push("lower(expanded_typst) LIKE ?1");
        }
        let sql = format!(
            "SELECT scope_id, stem, tex, typst, definition, {exp_tex_col}, {exp_typ_col} FROM scope_symbols \
             WHERE {} \
             ORDER BY (CASE WHEN lower(stem) = ?2 THEN 0 WHEN lower(stem) LIKE ?3 THEN 1 ELSE 2 END), stem \
             LIMIT ?4",
            where_parts.join(" OR ")
        );
        let mut stmt = self.conn.prepare(&sql)?;
        let rows = stmt.query_map(params![pattern, q, prefix_pat, lim], |r| {
            Ok(SpoolSymbolHit {
                mount: mount.to_string(),
                scope_id: r.get(0)?,
                stem: r.get(1)?,
                tex: r.get(2)?,
                typst: r.get(3)?,
                definition: r.get(4)?,
                expanded_tex: r.get(5)?,
                expanded_typst: r.get(6)?,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .context("suggest spool symbols")
    }

    /// Recompute logical `content_hash` over sorted semantic tables (excluding `built_at`,
    /// `tool_version`, `content_hash`, and derived FTS5 segments).
    pub fn compute_logical_content_hash(&self) -> Result<String> {
        compute_connection_content_hash(&self.conn)
    }

    /// Scan all semantic text tables in this `.spool` through `library::scan_core` (plus bidi and
    /// control-character checks) and return deterministic flag strings.
    pub fn scan_for_flags(&self) -> Result<Vec<String>> {
        let mut by_code: BTreeMap<&'static str, String> = BTreeMap::new();
        self.scan_manifest_and_scopes_into_flags(&mut by_code)?;
        self.scan_items_and_aux_into_flags(&mut by_code)?;
        Ok(by_code
            .into_iter()
            .map(|(code, detail)| format!("{code}: {detail}"))
            .collect())
    }

    fn scan_manifest_and_scopes_into_flags(
        &self,
        by_code: &mut BTreeMap<&'static str, String>,
    ) -> Result<()> {
        let mut stmt = self
            .conn
            .prepare("SELECT key, value FROM manifest ORDER BY key")?;
        for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (k, v) = row?;
            let is_numeric_stat = k.starts_with("stat_")
                && !v.is_empty()
                && v.len() <= 20
                && v.bytes().all(|b| b.is_ascii_digit());
            if matches!(
                k.as_str(),
                "built_at"
                    | "tool_version"
                    | "content_hash"
                    | "schema_major"
                    | "schema_minor"
                    | "min_reader_major"
                    | "min_reader_minor"
                    | "hash_spec"
            ) || is_numeric_stat
            {
                continue;
            }
            crate::library::scan_text_field_into_flags(&format!("manifest/{k}"), &v, by_code);
        }

        let mut stmt = self
            .conn
            .prepare("SELECT scope_id, standing_assumptions FROM scopes ORDER BY scope_id")?;
        for row in stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))? {
            let (sid, sa) = row?;
            crate::library::scan_text_field_into_flags(&format!("scope/{sid}"), &sa, by_code);
        }

        let mut stmt = self
            .conn
            .prepare("SELECT scope_id, key, value FROM scope_defaults ORDER BY scope_id, key")?;
        for row in stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })? {
            let (sid, k, v) = row?;
            crate::library::scan_text_field_into_flags(
                &format!("scope_default/{sid}/{k}.key"),
                &k,
                by_code,
            );
            crate::library::scan_text_field_into_flags(
                &format!("scope_default/{sid}/{k}"),
                &v,
                by_code,
            );
        }

        let exp_tex = if self.shared.has_scope_expanded_tex {
            "expanded_tex"
        } else {
            "''"
        };
        let exp_typ = if self.shared.has_scope_expanded_typst {
            "expanded_typst"
        } else {
            "''"
        };
        let sql = format!(
            "SELECT scope_id, stem, tex, typst, definition, {exp_tex}, {exp_typ} \
             FROM scope_symbols ORDER BY scope_id, stem"
        );
        let mut stmt = self.conn.prepare(&sql)?;
        for row in stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
            ))
        })? {
            let (sid, stem, tex, typst, def, etex, etyp) = row?;
            for (suffix, val) in [
                ("stem", stem.as_str()),
                ("tex", tex.as_str()),
                ("typst", typst.as_str()),
                ("definition", def.as_str()),
                ("expanded_tex", etex.as_str()),
                ("expanded_typst", etyp.as_str()),
            ] {
                if !val.is_empty() {
                    crate::library::scan_text_field_into_flags(
                        &format!("scope_symbol/{sid}/{stem}.{suffix}"),
                        val,
                        by_code,
                    );
                }
            }
        }
        Ok(())
    }

    fn scan_items_and_aux_into_flags(
        &self,
        by_code: &mut BTreeMap<&'static str, String>,
    ) -> Result<()> {
        let mut stmt = self.conn.prepare(
            "SELECT id, slug, kind, title, statement, origin_pack, origin_id, state, \
             taints_json, locator, aliases_text FROM items ORDER BY id",
        )?;
        for row in stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, String>(7)?,
                r.get::<_, String>(8)?,
                r.get::<_, String>(9)?,
                r.get::<_, String>(10)?,
            ))
        })? {
            let (id, slug, kind, title, body, op, oi, state, taints, loc, aliases) = row?;
            for (suffix, val) in [
                ("id", id.as_str()),
                ("slug", slug.as_str()),
                ("kind", kind.as_str()),
                ("title", title.as_str()),
                ("statement", body.as_str()),
                ("origin_pack", op.as_str()),
                ("origin_id", oi.as_str()),
                ("state", state.as_str()),
                ("taints", taints.as_str()),
                ("locator", loc.as_str()),
                ("aliases", aliases.as_str()),
            ] {
                if !val.is_empty() {
                    crate::library::scan_text_field_into_flags(
                        &format!("item/{id}.{suffix}"),
                        val,
                        by_code,
                    );
                }
            }
            if !taints.is_empty() {
                let (parsed_taints, _) = parse_item_taints(&taints);
                for t in parsed_taints {
                    if !t.category.is_empty() {
                        crate::library::scan_text_field_into_flags(
                            &format!("item/{id}.taints"),
                            &t.category,
                            by_code,
                        );
                    }
                    if !t.message.is_empty() {
                        crate::library::scan_text_field_into_flags(
                            &format!("item/{id}.taints"),
                            &t.message,
                            by_code,
                        );
                    }
                }
            }
        }

        let mut stmt = self
            .conn
            .prepare("SELECT item_id, proof_or_prose, notes FROM bodies ORDER BY item_id")?;
        for row in stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })? {
            let (id, prose, notes) = row?;
            crate::library::scan_text_field_into_flags(&format!("body/{id}"), &prose, by_code);
            crate::library::scan_text_field_into_flags(&format!("notes/{id}"), &notes, by_code);
        }

        let mut stmt = self.conn.prepare(
            "SELECT from_id, to_id, anchor_text FROM links \
             WHERE anchor_text != '' ORDER BY from_id, to_id, relation",
        )?;
        for row in stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })? {
            let (from_id, to_id, anchor) = row?;
            crate::library::scan_text_field_into_flags(
                &format!("link/{from_id}->{to_id}"),
                &anchor,
                by_code,
            );
        }

        let mut stmt = self
            .conn
            .prepare("SELECT old_id, reason, note FROM retired ORDER BY old_id")?;
        for row in stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })? {
            let (old_id, reason, note) = row?;
            if !reason.is_empty() {
                crate::library::scan_text_field_into_flags(
                    &format!("retired/{old_id}.reason"),
                    &reason,
                    by_code,
                );
            }
            if !note.is_empty() {
                crate::library::scan_text_field_into_flags(
                    &format!("retired/{old_id}.note"),
                    &note,
                    by_code,
                );
            }
        }
        Ok(())
    }
}

pub(crate) fn compute_connection_content_hash(conn: &Connection) -> Result<String> {
    let mut h = Sha256::new();
    h.update(b"autocrank-spool-content-v1\0");

    let feed = |hasher: &mut Sha256, tag: &[u8], fields: &[&str]| {
        hasher.update(tag);
        for f in fields {
            hasher.update((f.len() as u64).to_le_bytes());
            hasher.update(f.as_bytes());
        }
    };

    {
        let mut stmt = conn.prepare("SELECT key, value FROM manifest ORDER BY key")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for row in rows {
            let (k, v) = row?;
            if matches!(k.as_str(), "built_at" | "tool_version" | "content_hash")
                || k.starts_with("stat_")
            {
                continue;
            }
            feed(&mut h, b"M:", &[&k, &v]);
        }
    }
    {
        let mut stmt =
            conn.prepare("SELECT scope_id, standing_assumptions FROM scopes ORDER BY scope_id")?;
        let rows = stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
        for row in rows {
            let (a, b) = row?;
            feed(&mut h, b"S:", &[&a, &b]);
        }
    }
    {
        let mut stmt =
            conn.prepare("SELECT scope_id, key, value FROM scope_defaults ORDER BY scope_id, key")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        for row in rows {
            let (a, b, c) = row?;
            feed(&mut h, b"SD:", &[&a, &b, &c]);
        }
    }
    {
        let exp_tex_col = if table_has_column(conn, "scope_symbols", "expanded_tex") {
            "expanded_tex"
        } else {
            "''"
        };
        let exp_typ_col = if table_has_column(conn, "scope_symbols", "expanded_typst") {
            "expanded_typst"
        } else {
            "''"
        };
        let sql = format!(
            "SELECT scope_id, stem, tex, typst, definition, {exp_tex_col}, {exp_typ_col} FROM scope_symbols ORDER BY scope_id, stem"
        );
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
            ))
        })?;
        for row in rows {
            let (a, b, c, d, e, f, g) = row?;
            feed(&mut h, b"SS:", &[&a, &b, &c, &d, &e]);
            if !f.is_empty() {
                feed(&mut h, b"SS_EXP:", &[&a, &b, &f]);
            }
            if !g.is_empty() {
                feed(&mut h, b"SS_EXP_TYPST:", &[&a, &b, &g]);
            }
        }
    }
    {
        let mut stmt = conn.prepare(
            "SELECT id, slug, kind, title, statement, interface_hash, full_hash, \
             exported, origin_pack, origin_id, state, taints_json, scope_id, locator, aliases_text \
             FROM items ORDER BY id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
                r.get::<_, String>(5)?,
                r.get::<_, String>(6)?,
                r.get::<_, i64>(7)?,
                r.get::<_, String>(8)?,
                r.get::<_, String>(9)?,
                r.get::<_, String>(10)?,
                r.get::<_, String>(11)?,
                r.get::<_, String>(12)?,
                r.get::<_, String>(13)?,
                r.get::<_, String>(14)?,
            ))
        })?;
        for row in rows {
            let (a, b, c, d, e, f, g, exp, op, oi, st, tj, sc, loc, al) = row?;
            let exp_s = exp.to_string();
            feed(
                &mut h,
                b"I:",
                &[
                    &a, &b, &c, &d, &e, &f, &g, &exp_s, &op, &oi, &st, &tj, &sc, &loc, &al,
                ],
            );
        }
    }
    {
        let mut stmt =
            conn.prepare("SELECT item_id, proof_or_prose, notes FROM bodies ORDER BY item_id")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        for row in rows {
            let (a, b, c) = row?;
            feed(&mut h, b"B:", &[&a, &b, &c]);
        }
    }
    {
        let mut stmt = conn.prepare(
            "SELECT from_id, to_id, origin_pack, origin_id FROM deps ORDER BY from_id, to_id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        for row in rows {
            let (a, b, c, d) = row?;
            feed(&mut h, b"D:", &[&a, &b, &c, &d]);
        }
    }
    {
        let mut stmt = conn.prepare(
            "SELECT from_id, to_id, relation, anchor_text FROM links ORDER BY from_id, to_id, relation",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        for row in rows {
            let (a, b, c, d) = row?;
            feed(&mut h, b"L:", &[&a, &b, &c, &d]);
        }
    }
    {
        let mut stmt = conn.prepare(
            "SELECT authority, ref_key, item_id FROM external_refs ORDER BY authority, ref_key, item_id",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
            ))
        })?;
        for row in rows {
            let (a, b, c) = row?;
            feed(&mut h, b"E:", &[&a, &b, &c]);
        }
    }
    {
        let mut stmt =
            conn.prepare("SELECT old_id, reason, targets_json, note FROM retired ORDER BY old_id")?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
            ))
        })?;
        for row in rows {
            let (a, b, c, d) = row?;
            feed(&mut h, b"R:", &[&a, &b, &c, &d]);
        }
    }
    Ok(hex::encode(h.finalize()))
}
