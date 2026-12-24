use super::schema::*;
use crate::model::SpoolTaintEntry;
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OpenFlags, OptionalExtension, config::DbConfig, params};
use sha2::{Digest, Sha256};
use std::cell::OnceCell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;

/// Read-only, hardened SQLite reader for a single `.spool` file.
pub struct SpoolReader {
    conn: Connection,
    manifest: SpoolManifest,
    has_item_rank: bool,
    max_in_degree: usize,
    unfiltered_facets: OnceCell<SpoolFacets>,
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

/// Convert a free-form user query into a safe FTS5 `MATCH` expression so punctuation,
/// possessives (`Zariski's`), backslashes, or operators never trigger FTS5 syntax errors,
/// while preserving mathematical variables like `scheme over S` or `Spec S`.
pub fn build_safe_fts_query(raw: &str) -> Option<String> {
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
    let last_idx = raw_tokens.len() - 1;
    let terms: Vec<String> = raw_tokens
        .into_iter()
        .enumerate()
        .map(|(idx, tok)| {
            let escaped = tok.replace('"', "\"\"");
            if idx == last_idx && tok.len() >= 3 {
                format!("\"{escaped}\"*")
            } else {
                format!("\"{escaped}\"")
            }
        })
        .collect();
    Some(terms.join(" "))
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

impl SpoolReader {
    /// Open a `.spool` file read-only (`?mode=ro&immutable=1`, `query_only=ON`, `DEFENSIVE`)
    /// and verify `application_id`, reader schema compatibility, and `hash_spec`.
    pub fn open(path: &Path) -> Result<Self> {
        let uri = sqlite_immutable_ro_uri(path)?;
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_URI;
        let conn = Connection::open_with_flags(&uri, flags)
            .with_context(|| format!("open spool `{}`", path.display()))?;
        conn.pragma_update(None, "query_only", "ON")?;
        let _ = conn.pragma_update(None, "mmap_size", 268_435_456i64);
        let _ = conn.pragma_update(None, "cache_size", -16_384i64);
        conn.set_db_config(DbConfig::SQLITE_DBCONFIG_DEFENSIVE, true)?;

        let app_id: i32 = conn
            .pragma_query_value(None, "application_id", |r| r.get(0))
            .context("read spool application_id")?;
        if app_id != SPOOL_APPLICATION_ID {
            bail!(
                "`{}` is not a valid autocrank .spool file (application_id = 0x{app_id:08x}, expected 0x{SPOOL_APPLICATION_ID:08x})",
                path.display()
            );
        }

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
        let max_in_degree: usize = if has_item_rank {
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
        };
        Ok(Self {
            conn,
            manifest,
            has_item_rank,
            max_in_degree,
            unfiltered_facets: OnceCell::new(),
        })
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
        &self.manifest
    }

    pub fn max_in_degree(&self) -> usize {
        self.max_in_degree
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
        let n: i64 =
            self.conn
                .query_row("SELECT COUNT(*) FROM items WHERE exported = 1", [], |r| {
                    r.get(0)
                })?;
        Ok(usize::try_from(n).unwrap_or(0))
    }

    pub fn get_item(&self, id: &str) -> Result<Option<SpoolItem>> {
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
            let mut stmt = self.conn.prepare(
                "SELECT stem, tex, typst, definition FROM scope_symbols WHERE scope_id = ?1 ORDER BY stem",
            )?;
            let rows = stmt.query_map(params![scope_id], |r| {
                Ok(SpoolSymbol {
                    scope_id: scope_id.to_string(),
                    stem: r.get(0)?,
                    tex: r.get(1)?,
                    typst: r.get(2)?,
                    definition: r.get(3)?,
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
        if self.has_item_rank {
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
        if self.has_item_rank {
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
        let sql = match (exclude_deps, self.has_item_rank) {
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
        let sql = if self.has_item_rank {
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
        let trimmed_q = query.map(str::trim).filter(|s| !s.is_empty());
        let kind_f = kind_filter.map(str::trim).filter(|s| !s.is_empty());
        let chap_f = chapter_filter.map(str::trim).filter(|s| !s.is_empty());
        if trimmed_q.is_none() && kind_f.is_none() && chap_f.is_none() {
            if let Some(cached) = self.unfiltered_facets.get() {
                return Ok(cached.clone());
            }
            let computed = self.query_facets_filtered(None, None, None)?;
            let _ = self.unfiltered_facets.set(computed.clone());
            return Ok(computed);
        }
        self.query_facets_filtered(trimmed_q, kind_f, chap_f)
    }

    fn query_facets_filtered(
        &self,
        trimmed_q: Option<&str>,
        kind_f: Option<&str>,
        chap_f: Option<&str>,
    ) -> Result<SpoolFacets> {
        let q_fts = trimmed_q.and_then(build_safe_fts_query);
        if trimmed_q.is_some() && q_fts.is_none() {
            return Ok(SpoolFacets::default());
        }

        let mut kinds = Vec::new();
        {
            let sql = match (&q_fts, self.has_item_rank) {
                (Some(_), true) => {
                    "SELECT i.kind, COUNT(*) \
                     FROM fts JOIN items i ON i.id = fts.item_id \
                     LEFT JOIN item_rank r ON r.item_id = i.id \
                     WHERE fts MATCH ?1 AND i.exported = 1 \
                       AND (?2 IS NULL OR r.chapter = ?2) \
                     GROUP BY i.kind ORDER BY COUNT(*) DESC, i.kind ASC"
                }
                (Some(_), false) => {
                    "SELECT i.kind, COUNT(*) \
                     FROM fts JOIN items i ON i.id = fts.item_id \
                     WHERE fts MATCH ?1 AND i.exported = 1 AND (?2 IS NULL OR 1 = 1) \
                     GROUP BY i.kind ORDER BY COUNT(*) DESC, i.kind ASC"
                }
                (None, true) => {
                    "SELECT i.kind, COUNT(*) \
                     FROM items i LEFT JOIN item_rank r ON r.item_id = i.id \
                     WHERE i.exported = 1 AND (?1 IS NULL OR r.chapter = ?1) \
                     GROUP BY i.kind ORDER BY COUNT(*) DESC, i.kind ASC"
                }
                (None, false) => {
                    "SELECT kind, COUNT(*) FROM items WHERE exported = 1 AND (?1 IS NULL OR 1 = 1) \
                     GROUP BY kind ORDER BY COUNT(*) DESC, kind ASC"
                }
            };
            let mut stmt = self.conn.prepare(sql)?;
            let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<(String, usize)> {
                let k: String = r.get(0)?;
                let c: i64 = r.get(1)?;
                Ok((k, usize::try_from(c.max(0)).unwrap_or(0)))
            };
            if let Some(ref fq) = q_fts {
                for row in stmt.query_map(params![fq, chap_f], map_row)? {
                    kinds.push(row?);
                }
            } else {
                for row in stmt.query_map(params![chap_f], map_row)? {
                    kinds.push(row?);
                }
            }
        }

        let mut chapters = Vec::new();
        if self.has_item_rank {
            let sql = if q_fts.is_some() {
                "SELECT r.chapter, COUNT(*) \
                 FROM fts JOIN items i ON i.id = fts.item_id \
                 JOIN item_rank r ON r.item_id = i.id \
                 WHERE fts MATCH ?1 AND i.exported = 1 AND r.chapter != '' \
                   AND (?2 IS NULL OR lower(i.kind) = lower(?2)) \
                 GROUP BY r.chapter ORDER BY r.chapter ASC LIMIT 500"
            } else {
                "SELECT r.chapter, COUNT(*) \
                 FROM item_rank r JOIN items i ON i.id = r.item_id \
                 WHERE i.exported = 1 AND r.chapter != '' \
                   AND (?1 IS NULL OR lower(i.kind) = lower(?1)) \
                 GROUP BY r.chapter ORDER BY r.chapter ASC LIMIT 500"
            };
            let mut stmt = self.conn.prepare(sql)?;
            let map_row = |r: &rusqlite::Row<'_>| -> rusqlite::Result<(String, usize)> {
                let ch: String = r.get(0)?;
                let c: i64 = r.get(1)?;
                Ok((ch, usize::try_from(c.max(0)).unwrap_or(0)))
            };
            if let Some(ref fq) = q_fts {
                for row in stmt.query_map(params![fq, kind_f], map_row)? {
                    chapters.push(row?);
                }
            } else {
                for row in stmt.query_map(params![kind_f], map_row)? {
                    chapters.push(row?);
                }
            }
        }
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

    pub fn list_inspect_rows(
        &self,
        kind_filter: Option<&str>,
        chapter_filter: Option<&str>,
        has_diagram: bool,
    ) -> Result<Vec<InspectRow>> {
        let kind_f = kind_filter.map(str::trim).filter(|s| !s.is_empty());
        let chap_f = chapter_filter.map(str::trim).filter(|s| !s.is_empty());
        let diag_flag: i64 = i64::from(has_diagram);
        let sql = if self.has_item_rank {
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
               AND (?2 IS NULL OR 1 = 1) \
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
        let missing_chap: i64 = if self.has_item_rank {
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
        Ok(self.search_fts_paged(mount, query, 0, limit)?.hits)
    }

    pub fn search_fts_paged(
        &self,
        mount: &str,
        query: &str,
        offset: usize,
        limit: usize,
    ) -> Result<SpoolSearchPage> {
        self.search_fts_filtered(mount, query, &SpoolSearchFilters::default(), offset, limit)
    }

    fn search_empty_filtered(
        &self,
        mount: &str,
        kind_filter: Option<&str>,
        chapter_filter: Option<&str>,
        offset: usize,
        lim: usize,
    ) -> Result<SpoolSearchPage> {
        let lim_i64 = i64::try_from(lim).unwrap_or(50);
        let off_i64 = i64::try_from(offset).unwrap_or(0);
        let cite_key = self.manifest.effective_cite_key();
        let (total_i64, hits) = if self.has_item_rank {
            let total_i64: i64 = self.conn.query_row(
                "SELECT COUNT(*) FROM items i LEFT JOIN item_rank r ON r.item_id = i.id \
                 WHERE i.exported = 1 \
                   AND (?1 IS NULL OR lower(i.kind) = lower(?1)) \
                   AND (?2 IS NULL OR r.chapter = ?2)",
                params![kind_filter, chapter_filter],
                |r| r.get(0),
            )?;
            let mut stmt = self.conn.prepare(
                "SELECT i.id, i.kind, i.title, i.locator, i.state, i.statement, \
                        COALESCE(r.in_degree, 0), COALESCE(r.chapter, '') \
                 FROM items i LEFT JOIN item_rank r ON r.item_id = i.id \
                 WHERE i.exported = 1 \
                   AND (?1 IS NULL OR lower(i.kind) = lower(?1)) \
                   AND (?2 IS NULL OR r.chapter = ?2) \
                 ORDER BY (CASE WHEN ?1 IS NULL AND lower(i.kind) IN ('situation','remark','example','exercise') THEN 1 ELSE 0 END), \
                          COALESCE(r.in_degree, 0) DESC, i.id ASC LIMIT ?3 OFFSET ?4",
            )?;
            let rows = stmt.query_map(
                params![kind_filter, chapter_filter, lim_i64, off_i64],
                |r| {
                    let stmt_txt: String = r.get(5)?;
                    let raw_state: String = r.get(4)?;
                    let deg: i64 = r.get(6)?;
                    Ok(SpoolSearchHit {
                        mount: mount.to_string(),
                        pack_name: self.manifest.name.clone(),
                        spool_kind: self.manifest.kind.clone(),
                        cite_key: cite_key.clone(),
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
                },
            )?;
            (
                total_i64,
                rows.collect::<rusqlite::Result<Vec<_>>>()
                    .context("list ranked spool items")?,
            )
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
                    pack_name: self.manifest.name.clone(),
                    spool_kind: self.manifest.kind.clone(),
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
        Ok(SpoolSearchPage {
            hits,
            total,
            has_more,
            capped_total: None,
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

        let cite_key = self.manifest.effective_cite_key();
        let mut hits = Vec::new();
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
            let deg = self.item_in_degree(&exact.id).unwrap_or(0);
            let ch = self.item_chapter(&exact.id).unwrap_or_default();
            exact_id = Some(exact.id.clone());
            hits.push(SpoolSearchHit {
                mount: mount.to_string(),
                pack_name: self.manifest.name.clone(),
                spool_kind: self.manifest.kind.clone(),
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

        let mut total = hits.len();
        if let Some(fts_q) = build_safe_fts_query(q_trim) {
            let norm_q = normalize_rank_text(q_trim);
            let q_tokens: Vec<String> = norm_q.split_whitespace().map(str::to_string).collect();
            let count_sql = if self.has_item_rank {
                "SELECT COUNT(*) FROM fts JOIN items i ON i.id = fts.item_id \
                 LEFT JOIN item_rank r ON r.item_id = i.id \
                 WHERE fts MATCH ?1 AND i.exported = 1 \
                   AND (?2 IS NULL OR lower(i.kind) = lower(?2)) \
                   AND (?3 IS NULL OR r.chapter = ?3)"
            } else {
                "SELECT COUNT(*) FROM fts JOIN items i ON i.id = fts.item_id \
                 WHERE fts MATCH ?1 AND i.exported = 1 \
                   AND (?2 IS NULL OR lower(i.kind) = lower(?2)) \
                   AND (?3 IS NULL OR 1 = 1)"
            };
            let fts_count_i64: i64 = self
                .conn
                .query_row(
                    count_sql,
                    params![&fts_q, kind_filter, chapter_filter],
                    |r| r.get(0),
                )
                .unwrap_or(0);
            let fts_count = usize::try_from(fts_count_i64.max(0)).unwrap_or(0);
            let exact_in_fts = if let Some(ref eid) = exact_id {
                self.conn
                    .query_row(
                        "SELECT 1 FROM fts JOIN items i ON i.id = fts.item_id \
                         WHERE fts MATCH ?1 AND i.exported = 1 AND i.id = ?2 LIMIT 1",
                        params![&fts_q, eid],
                        |r| r.get::<_, i64>(0),
                    )
                    .optional()
                    .unwrap_or(None)
                    .is_some()
            } else {
                false
            };
            total = if exact_in_fts {
                fts_count
            } else {
                fts_count.saturating_add(usize::from(exact_id.is_some()))
            };

            // Fixed candidate pool per query keeps rankings deterministic across pagination.
            let pool_n = i64::try_from(FTS_RERANK_POOL).unwrap_or(600);
            let query_sql = if self.has_item_rank {
                "SELECT i.id, i.kind, i.title, i.locator, i.state, \
                        snippet(fts, 3, '', '', '...', 24), \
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
                        snippet(fts, 3, '', '', '...', 24), \
                        bm25(fts, 0.0, 12.0, 2.5, 1.0), 0, '' \
                 FROM fts JOIN items i ON i.id = fts.item_id \
                 WHERE fts MATCH ?1 AND i.exported = 1 \
                   AND (?2 IS NULL OR lower(i.kind) = lower(?2)) \
                   AND (?3 IS NULL OR 1 = 1) \
                 ORDER BY bm25(fts, 0.0, 12.0, 2.5, 1.0), i.id LIMIT ?4"
            };
            let mut stmt = self.conn.prepare(query_sql)?;
            let rows =
                stmt.query_map(params![fts_q, kind_filter, chapter_filter, pool_n], |r| {
                    let raw_state: String = r.get(4)?;
                    let kind: String = r.get(1)?;
                    let title: String = r.get(2)?;
                    let bm25_raw: f64 = r.get(6)?;
                    let deg_i64: i64 = r.get(7)?;
                    let in_degree = usize::try_from(deg_i64.max(0)).unwrap_or(0);
                    let (match_tier, score) =
                        rerank_hit_score(bm25_raw, &title, &kind, in_degree, &norm_q, &q_tokens);
                    Ok(SpoolSearchHit {
                        mount: mount.to_string(),
                        pack_name: self.manifest.name.clone(),
                        spool_kind: self.manifest.kind.clone(),
                        cite_key: cite_key.clone(),
                        id: r.get(0)?,
                        kind,
                        title,
                        locator: r.get(3)?,
                        state: SpoolItem::normalized_state(&raw_state),
                        snippet: r.get(5)?,
                        score,
                        in_degree,
                        match_tier,
                        chapter: r.get(8)?,
                    })
                })?;
            let mut fts_hits = Vec::new();
            for row in rows {
                let h = row?;
                if exact_id.as_deref() != Some(h.id.as_str()) {
                    fts_hits.push(h);
                }
            }
            fts_hits.sort_by(|a, b| {
                a.score
                    .total_cmp(&b.score)
                    .then_with(|| b.in_degree.cmp(&a.in_degree))
                    .then_with(|| a.id.cmp(&b.id))
            });
            hits.extend(fts_hits);
        }

        let reachable = hits.len();
        let page_hits: Vec<SpoolSearchHit> = hits.into_iter().skip(offset).take(lim).collect();
        let has_more = offset.saturating_add(page_hits.len()) < reachable;
        let capped_total = (total > reachable).then_some(reachable);
        Ok(SpoolSearchPage {
            hits: page_hits,
            total,
            has_more,
            capped_total,
        })
    }

    /// Lightweight autocomplete search: skips `COUNT(*)` and `snippet()`, caps FTS pool to 60.
    pub fn suggest_fts(
        &self,
        mount: &str,
        query: &str,
        limit: usize,
    ) -> Result<Vec<SpoolSearchHit>> {
        let lim = limit.clamp(1, 60);
        let q_trim = query.trim();
        let cite_key = self.manifest.effective_cite_key();
        if q_trim.is_empty() {
            let lim_i64 = i64::try_from(lim).unwrap_or(20);
            let sql = if self.has_item_rank {
                "SELECT i.id, i.kind, i.title, i.locator, i.state, \
                        COALESCE(r.in_degree, 0), COALESCE(r.chapter, '') \
                 FROM items i LEFT JOIN item_rank r ON r.item_id = i.id \
                 WHERE i.exported = 1 \
                 ORDER BY (CASE WHEN lower(i.kind) IN ('situation','remark','example','exercise') THEN 1 ELSE 0 END), \
                          COALESCE(r.in_degree, 0) DESC, i.id ASC LIMIT ?1"
            } else {
                "SELECT id, kind, title, locator, state, 0, '' \
                 FROM items WHERE exported = 1 ORDER BY id ASC LIMIT ?1"
            };
            let mut stmt = self.conn.prepare(sql)?;
            let rows = stmt.query_map(params![lim_i64], |r| {
                let raw_state: String = r.get(4)?;
                let deg: i64 = r.get(5)?;
                Ok(SpoolSearchHit {
                    mount: mount.to_string(),
                    pack_name: self.manifest.name.clone(),
                    spool_kind: self.manifest.kind.clone(),
                    cite_key: cite_key.clone(),
                    id: r.get(0)?,
                    kind: r.get(1)?,
                    title: r.get(2)?,
                    locator: r.get(3)?,
                    state: SpoolItem::normalized_state(&raw_state),
                    snippet: String::new(),
                    score: 0.0,
                    in_degree: usize::try_from(deg.max(0)).unwrap_or(0),
                    match_tier: 4,
                    chapter: r.get(6)?,
                })
            })?;
            return rows
                .collect::<rusqlite::Result<Vec<_>>>()
                .context("suggest top spool items");
        }

        let mut hits = Vec::new();
        let mut exact_id: Option<String> = None;
        if let Some(exact) = self.get_item_loose(q_trim)?
            && exact.exported
        {
            let deg = self.item_in_degree(&exact.id).unwrap_or(0);
            let ch = self.item_chapter(&exact.id).unwrap_or_default();
            exact_id = Some(exact.id.clone());
            hits.push(SpoolSearchHit {
                mount: mount.to_string(),
                pack_name: self.manifest.name.clone(),
                spool_kind: self.manifest.kind.clone(),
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
        if let Some(fts_q) = build_safe_fts_query(q_trim) {
            let norm_q = normalize_rank_text(q_trim);
            let q_tokens: Vec<String> = norm_q.split_whitespace().map(str::to_string).collect();
            let pool_n = i64::try_from(lim.max(60)).unwrap_or(60);
            let sql = if self.has_item_rank {
                "SELECT i.id, i.kind, i.title, i.locator, i.state, \
                        bm25(fts, 0.0, 12.0, 2.5, 1.0), \
                        COALESCE(r.in_degree, 0), COALESCE(r.chapter, '') \
                 FROM fts JOIN items i ON i.id = fts.item_id \
                 LEFT JOIN item_rank r ON r.item_id = i.id \
                 WHERE fts MATCH ?1 AND i.exported = 1 \
                 ORDER BY bm25(fts, 0.0, 12.0, 2.5, 1.0), i.id LIMIT ?2"
            } else {
                "SELECT i.id, i.kind, i.title, i.locator, i.state, \
                        bm25(fts, 0.0, 12.0, 2.5, 1.0), 0, '' \
                 FROM fts JOIN items i ON i.id = fts.item_id \
                 WHERE fts MATCH ?1 AND i.exported = 1 \
                 ORDER BY bm25(fts, 0.0, 12.0, 2.5, 1.0), i.id LIMIT ?2"
            };
            let mut stmt = self.conn.prepare(sql)?;
            let rows = stmt.query_map(params![fts_q, pool_n], |r| {
                let raw_state: String = r.get(4)?;
                let kind: String = r.get(1)?;
                let title: String = r.get(2)?;
                let bm25_raw: f64 = r.get(5)?;
                let deg_i64: i64 = r.get(6)?;
                let in_degree = usize::try_from(deg_i64.max(0)).unwrap_or(0);
                let (match_tier, score) =
                    rerank_hit_score(bm25_raw, &title, &kind, in_degree, &norm_q, &q_tokens);
                Ok(SpoolSearchHit {
                    mount: mount.to_string(),
                    pack_name: self.manifest.name.clone(),
                    spool_kind: self.manifest.kind.clone(),
                    cite_key: cite_key.clone(),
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
            let mut fts_hits = Vec::new();
            for row in rows {
                let h = row?;
                if exact_id.as_deref() != Some(h.id.as_str()) {
                    fts_hits.push(h);
                }
            }
            fts_hits.sort_by(|a, b| {
                a.score
                    .total_cmp(&b.score)
                    .then_with(|| b.in_degree.cmp(&a.in_degree))
                    .then_with(|| a.id.cmp(&b.id))
            });
            hits.extend(fts_hits);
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
        let lim = i64::try_from(limit.clamp(1, 50)).unwrap_or(12);
        let q = query.trim().trim_start_matches('\\').to_ascii_lowercase();
        let pattern = format!("%{q}%");
        let prefix_pat = format!("{q}%");
        let mut stmt = self.conn.prepare(
            "SELECT scope_id, stem, tex, typst, definition FROM scope_symbols \
             WHERE lower(stem) LIKE ?1 OR lower(definition) LIKE ?1 \
             ORDER BY (CASE WHEN lower(stem) = ?2 THEN 0 WHEN lower(stem) LIKE ?3 THEN 1 ELSE 2 END), stem \
             LIMIT ?4",
        )?;
        let rows = stmt.query_map(params![pattern, q, prefix_pat, lim], |r| {
            Ok(SpoolSymbolHit {
                mount: mount.to_string(),
                scope_id: r.get(0)?,
                stem: r.get(1)?,
                tex: r.get(2)?,
                typst: r.get(3)?,
                definition: r.get(4)?,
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
        {
            let mut stmt = self
                .conn
                .prepare("SELECT scope_id, standing_assumptions FROM scopes ORDER BY scope_id")?;
            let rows =
                stmt.query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)))?;
            for row in rows {
                let (sid, sa) = row?;
                crate::library::scan_text_field_into_flags(
                    &format!("scope/{sid}"),
                    &sa,
                    &mut by_code,
                );
            }
        }
        {
            let mut stmt = self
                .conn
                .prepare("SELECT id, title, statement FROM items ORDER BY id")?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?;
            for row in rows {
                let (id, title, body) = row?;
                crate::library::scan_text_field_into_flags(
                    &format!("item/{id}.title"),
                    &title,
                    &mut by_code,
                );
                crate::library::scan_text_field_into_flags(
                    &format!("item/{id}.statement"),
                    &body,
                    &mut by_code,
                );
            }
        }
        {
            let mut stmt = self
                .conn
                .prepare("SELECT item_id, proof_or_prose, notes FROM bodies ORDER BY item_id")?;
            let rows = stmt.query_map([], |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, String>(1)?,
                    r.get::<_, String>(2)?,
                ))
            })?;
            for row in rows {
                let (id, prose, notes) = row?;
                crate::library::scan_text_field_into_flags(
                    &format!("body/{id}"),
                    &prose,
                    &mut by_code,
                );
                crate::library::scan_text_field_into_flags(
                    &format!("notes/{id}"),
                    &notes,
                    &mut by_code,
                );
            }
        }
        Ok(by_code
            .into_iter()
            .map(|(code, detail)| format!("{code}: {detail}"))
            .collect())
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
            if matches!(k.as_str(), "built_at" | "tool_version" | "content_hash") {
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
        let mut stmt = conn.prepare(
            "SELECT scope_id, stem, tex, typst, definition FROM scope_symbols ORDER BY scope_id, stem",
        )?;
        let rows = stmt.query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, String>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, String>(4)?,
            ))
        })?;
        for row in rows {
            let (a, b, c, d, e) = row?;
            feed(&mut h, b"SS:", &[&a, &b, &c, &d, &e]);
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
