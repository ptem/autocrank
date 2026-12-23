use super::schema::*;
use crate::model::SpoolTaintEntry;
use anyhow::{Context, Result, bail};
use rusqlite::{Connection, OpenFlags, OptionalExtension, config::DbConfig, params};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;

/// Read-only, hardened SQLite reader for a single `.spool` file.
pub struct SpoolReader {
    conn: Connection,
    manifest: SpoolManifest,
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

/// Convert a free-form user query into a safe FTS5 `MATCH` expression so punctuation,
/// backslashes, or operators never trigger FTS5 syntax errors.
pub fn build_safe_fts_query(raw: &str) -> Option<String> {
    let mut terms = Vec::new();
    for tok in raw.split_whitespace() {
        let cleaned: String = tok
            .chars()
            .filter(|c| c.is_alphanumeric() || matches!(c, '_' | '-' | ':'))
            .collect();
        if !cleaned.is_empty() {
            let escaped = cleaned.replace('"', "\"\"");
            terms.push(format!("\"{escaped}\"*"));
        }
        if terms.len() >= 8 {
            break;
        }
    }
    if terms.is_empty() {
        None
    } else {
        Some(terms.join(" "))
    }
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
        Ok(Self { conn, manifest })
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
        let lim = limit.clamp(1, 200);
        let lim_i64 = i64::try_from(lim).unwrap_or(50);
        let off_i64 = i64::try_from(offset).unwrap_or(0);
        let cite_key = self.manifest.effective_cite_key();
        let q_trim = query.trim();
        if q_trim.is_empty() {
            let total_i64: i64 = self
                .conn
                .query_row("SELECT COUNT(*) FROM items WHERE exported = 1", [], |r| {
                    r.get(0)
                })
                .context("count exported spool items")?;
            let total = usize::try_from(total_i64.max(0)).unwrap_or(0);
            let mut stmt = self.conn.prepare(
                "SELECT id, kind, title, locator, state, statement \
                 FROM items WHERE exported = 1 ORDER BY id LIMIT ?1 OFFSET ?2",
            )?;
            let rows = stmt.query_map(params![lim_i64, off_i64], |r| {
                let stmt_txt: String = r.get(5)?;
                let snippet: String = stmt_txt.chars().take(160).collect();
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
                    snippet,
                    score: 0.0,
                })
            })?;
            let hits = rows
                .collect::<rusqlite::Result<Vec<_>>>()
                .context("list spool items")?;
            let has_more = offset.saturating_add(hits.len()) < total;
            return Ok(SpoolSearchPage {
                hits,
                total,
                has_more,
            });
        }

        // Exact ID match gets top priority even when FTS tokenization strips punctuation.
        let mut hits = Vec::new();
        let mut exact_id: Option<String> = None;
        if let Some(exact) = self.get_item(q_trim)?
            && exact.exported
        {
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
            });
        }

        let mut total = hits.len();
        if let Some(fts_q) = build_safe_fts_query(q_trim) {
            let fts_count_i64: i64 = self
                .conn
                .query_row(
                    "SELECT COUNT(*) FROM fts JOIN items i ON i.id = fts.item_id \
                     WHERE fts MATCH ?1 AND i.exported = 1",
                    params![&fts_q],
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
            let fetch_n =
                i64::try_from(offset.saturating_add(lim).saturating_add(1).min(500)).unwrap_or(100);
            let mut stmt = self.conn.prepare(
                "SELECT i.id, i.kind, i.title, i.locator, i.state, \
                        snippet(fts, 3, '', '', '...', 24), bm25(fts, 10.0, 5.0, 1.0) \
                 FROM fts JOIN items i ON i.id = fts.item_id \
                 WHERE fts MATCH ?1 AND i.exported = 1 \
                 ORDER BY bm25(fts, 10.0, 5.0, 1.0), i.id LIMIT ?2",
            )?;
            let rows = stmt.query_map(params![fts_q, fetch_n], |r| {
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
                    snippet: r.get(5)?,
                    score: r.get(6)?,
                })
            })?;
            for row in rows {
                let h = row?;
                if !hits.iter().any(|x| x.id == h.id) {
                    hits.push(h);
                }
            }
        }
        let page_hits: Vec<SpoolSearchHit> = hits.into_iter().skip(offset).take(lim).collect();
        let has_more = offset.saturating_add(page_hits.len()) < total;
        Ok(SpoolSearchPage {
            hits: page_hits,
            total,
            has_more,
        })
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
