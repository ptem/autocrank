use super::reader::compute_connection_content_hash;
use super::schema::*;
use super::store::hash_file_sha256;
use anyhow::{Context, Result, anyhow, bail};
use rusqlite::{Connection, params};
use std::collections::BTreeMap;
use std::path::Path;

/// Input specification for building a deterministic `.spool` SQLite file.
#[derive(Debug, Clone, Default)]
pub struct SpoolBuildSpec {
    pub name: String,
    pub kind: String,
    pub version: String,
    pub built_at: String,
    pub cite_key: Option<String>,
    pub bibtex: Option<String>,
    pub citation: Option<String>,
    pub url_template: Option<String>,
    pub locator_template: Option<String>,
    pub scopes: BTreeMap<String, SpoolScope>,
    pub items: BTreeMap<String, SpoolItem>,
    pub bodies: BTreeMap<String, SpoolBody>,
    pub deps: Vec<SpoolDep>,
    pub links: Vec<SpoolLink>,
    pub external_refs: Vec<SpoolExternalRef>,
    pub retired: BTreeMap<String, SpoolRetired>,
}

#[derive(Debug, Clone)]
pub struct BuiltSpoolSummary {
    pub file_sha256: String,
    pub content_hash: String,
    pub exported_items: usize,
    pub vendored_items: usize,
}

fn serialize_item_taints_json(item: &SpoolItem) -> Result<String> {
    let mut arr: Vec<serde_json::Value> = item
        .taints
        .iter()
        .map(|t| {
            serde_json::json!({
                "category": t.category,
                "message": t.message,
            })
        })
        .collect();
    if item.waived_gap {
        arr.push(serde_json::json!({ "waived_gap": true }));
    }
    Ok(serde_json::to_string(&arr)?)
}

fn insert_manifest_kv(conn: &Connection, spec: &SpoolBuildSpec) -> Result<()> {
    let mut kv = BTreeMap::new();
    kv.insert("schema_major", READER_SCHEMA_MAJOR.to_string());
    kv.insert("schema_minor", READER_SCHEMA_MINOR.to_string());
    kv.insert("min_reader_major", READER_SCHEMA_MAJOR.to_string());
    kv.insert("min_reader_minor", "0".to_string());
    kv.insert("hash_spec", SPOOL_HASH_SPEC.to_string());
    kv.insert("name", spec.name.clone());
    kv.insert("kind", spec.kind.clone());
    kv.insert("version", spec.version.clone());
    kv.insert("built_at", spec.built_at.clone());
    kv.insert("tool_version", env!("CARGO_PKG_VERSION").to_string());
    if let Some(ref ck) = spec.cite_key
        && !ck.trim().is_empty()
    {
        if !crate::identifiers::is_valid_spool_cite_key(ck) {
            bail!("invalid spool cite_key `{ck}`");
        }
        kv.insert("cite_key", ck.trim().to_string());
    }
    if let Some(ref b) = spec.bibtex
        && !b.trim().is_empty()
    {
        kv.insert("bibtex", b.trim().to_string());
    }
    if let Some(ref c) = spec.citation
        && !c.trim().is_empty()
    {
        kv.insert("citation", c.trim().to_string());
    }
    if let Some(ref u) = spec.url_template
        && !u.trim().is_empty()
    {
        kv.insert("url_template", u.trim().to_string());
    }
    if let Some(ref l) = spec.locator_template
        && !l.trim().is_empty()
    {
        kv.insert("locator_template", l.trim().to_string());
    }
    let mut stmt = conn.prepare("INSERT INTO manifest (key, value) VALUES (?1, ?2)")?;
    for (k, v) in kv {
        stmt.execute(params![k, v])?;
    }
    Ok(())
}

fn insert_scopes_and_items(conn: &Connection, spec: &SpoolBuildSpec) -> Result<(usize, usize)> {
    {
        let mut s_stmt =
            conn.prepare("INSERT INTO scopes (scope_id, standing_assumptions) VALUES (?1, ?2)")?;
        let mut d_stmt =
            conn.prepare("INSERT INTO scope_defaults (scope_id, key, value) VALUES (?1, ?2, ?3)")?;
        let mut sym_stmt = conn.prepare(
            "INSERT INTO scope_symbols (scope_id, stem, tex, typst, definition) VALUES (?1, ?2, ?3, ?4, ?5)",
        )?;
        for (sid, sc) in &spec.scopes {
            s_stmt.execute(params![sid, sc.standing_assumptions])?;
            for (k, v) in &sc.defaults {
                d_stmt.execute(params![sid, k, v])?;
            }
            for (stem, sym) in &sc.symbols {
                sym_stmt.execute(params![sid, stem, sym.tex, sym.typst, sym.definition])?;
            }
        }
    }

    let mut exported_items = 0usize;
    let mut vendored_items = 0usize;
    {
        let mut i_stmt = conn.prepare(
            "INSERT INTO items (id, slug, kind, title, statement, interface_hash, full_hash, \
             exported, origin_pack, origin_id, state, taints_json, scope_id, locator, aliases_text) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
        )?;
        let mut fts_stmt = conn.prepare(
            "INSERT INTO fts (item_id, title, aliases_text, statement) VALUES (?1, ?2, ?3, ?4)",
        )?;
        for item in spec.items.values() {
            if !crate::identifiers::is_valid_spool_item_id(&item.id) {
                bail!("invalid spool item id `{}`", item.id);
            }
            let tj = serialize_item_taints_json(item)?;
            i_stmt.execute(params![
                item.id,
                item.slug,
                item.kind,
                item.title,
                item.statement,
                item.interface_hash,
                item.full_hash,
                i64::from(item.exported),
                item.origin_pack,
                item.origin_id,
                SpoolItem::normalized_state(&item.state),
                tj,
                item.scope_id,
                item.locator,
                item.aliases_text,
            ])?;
            if item.exported {
                exported_items += 1;
                fts_stmt.execute(params![
                    item.id,
                    item.title,
                    item.aliases_text,
                    item.statement
                ])?;
            } else {
                vendored_items += 1;
            }
        }
    }
    {
        let mut b_stmt = conn
            .prepare("INSERT INTO bodies (item_id, proof_or_prose, notes) VALUES (?1, ?2, ?3)")?;
        for b in spec.bodies.values() {
            b_stmt.execute(params![b.item_id, b.proof_or_prose, b.notes])?;
        }
    }
    Ok((exported_items, vendored_items))
}

fn insert_edges_and_retired(conn: &Connection, spec: &SpoolBuildSpec) -> Result<()> {
    let mut deps = spec.deps.clone();
    deps.sort_by(|a, b| {
        a.from_id
            .cmp(&b.from_id)
            .then_with(|| a.to_id.cmp(&b.to_id))
    });
    deps.dedup_by(|a, b| a.from_id == b.from_id && a.to_id == b.to_id);
    {
        let mut stmt = conn.prepare(
            "INSERT INTO deps (from_id, to_id, origin_pack, origin_id) VALUES (?1, ?2, ?3, ?4)",
        )?;
        for d in &deps {
            stmt.execute(params![d.from_id, d.to_id, d.origin_pack, d.origin_id])?;
        }
    }

    let mut links = spec.links.clone();
    links.sort_by(|a, b| {
        a.from_id
            .cmp(&b.from_id)
            .then_with(|| a.to_id.cmp(&b.to_id))
            .then_with(|| a.relation.cmp(&b.relation))
    });
    links.dedup_by(|a, b| a.from_id == b.from_id && a.to_id == b.to_id && a.relation == b.relation);
    {
        let mut stmt = conn.prepare(
            "INSERT INTO links (from_id, to_id, relation, anchor_text) VALUES (?1, ?2, ?3, ?4)",
        )?;
        for l in &links {
            stmt.execute(params![l.from_id, l.to_id, l.relation, l.anchor_text])?;
        }
    }

    let mut exts = spec.external_refs.clone();
    exts.sort_by(|a, b| {
        a.authority
            .cmp(&b.authority)
            .then_with(|| a.ref_key.cmp(&b.ref_key))
            .then_with(|| a.item_id.cmp(&b.item_id))
    });
    exts.dedup_by(|a, b| {
        a.authority == b.authority && a.ref_key == b.ref_key && a.item_id == b.item_id
    });
    {
        let mut stmt = conn.prepare(
            "INSERT INTO external_refs (item_id, authority, ref_key) VALUES (?1, ?2, ?3)",
        )?;
        for e in &exts {
            stmt.execute(params![e.item_id, e.authority, e.ref_key])?;
        }
    }

    {
        let mut stmt = conn.prepare(
            "INSERT INTO retired (old_id, reason, targets_json, note) VALUES (?1, ?2, ?3, ?4)",
        )?;
        for r in spec.retired.values() {
            let tj = serde_json::to_string(&r.targets)?;
            stmt.execute(params![r.old_id, r.reason, tj, r.note])?;
        }
    }

    // Derived unhashed ranking metadata (in-degree across deps + links, and chapter facet).
    let mut dep_in: BTreeMap<&str, usize> = BTreeMap::new();
    let mut all_in: BTreeMap<&str, std::collections::BTreeSet<&str>> = BTreeMap::new();
    for d in &deps {
        *dep_in.entry(d.to_id.as_str()).or_insert(0) += 1;
        all_in
            .entry(d.to_id.as_str())
            .or_default()
            .insert(d.from_id.as_str());
    }
    for l in &links {
        all_in
            .entry(l.to_id.as_str())
            .or_default()
            .insert(l.from_id.as_str());
    }
    {
        let mut stmt = conn.prepare(
            "INSERT INTO item_rank (item_id, in_degree, dep_in_degree, chapter) VALUES (?1, ?2, ?3, ?4)",
        )?;
        for item in spec.items.values() {
            let in_deg = all_in.get(item.id.as_str()).map_or(0, |s| s.len());
            let d_deg = dep_in.get(item.id.as_str()).copied().unwrap_or(0);
            let chapter = extract_locator_chapter(&item.locator);
            stmt.execute(params![
                item.id,
                i64::try_from(in_deg).unwrap_or(0),
                i64::try_from(d_deg).unwrap_or(0),
                chapter
            ])?;
        }
    }
    Ok(())
}

pub(crate) fn extract_locator_chapter(locator: &str) -> String {
    let trimmed = locator.trim();
    if let Some((_, rest)) = trimmed.split_once('·') {
        let ch = rest.split('›').next().unwrap_or(rest).trim();
        return ch.to_string();
    }
    String::new()
}

/// Write a deterministic `.spool` SQLite file atomically to `dest_path`.
pub fn build_spool_file(dest_path: &Path, spec: &SpoolBuildSpec) -> Result<BuiltSpoolSummary> {
    if !crate::identifiers::is_valid_spool_mount(&spec.name) {
        bail!("invalid spool pack name `{}`", spec.name);
    }
    if spec.kind.trim().is_empty() {
        bail!("spool kind cannot be empty");
    }
    let parent = dest_path
        .parent()
        .ok_or_else(|| anyhow!("output spool path has no parent directory"))?;
    std::fs::create_dir_all(parent)?;
    let tmp = tempfile::NamedTempFile::new_in(parent)?;
    let tmp_path = tmp.path().to_path_buf();

    let (exported_items, vendored_items, content_hash) = {
        let conn = Connection::open(&tmp_path)
            .with_context(|| format!("create temporary spool `{}`", tmp_path.display()))?;
        conn.pragma_update(None, "page_size", 4096i64)?;
        conn.pragma_update(None, "journal_mode", "DELETE")?;
        conn.pragma_update(None, "synchronous", "OFF")?;
        conn.pragma_update(None, "temp_store", "MEMORY")?;
        conn.execute_batch(SPOOL_SCHEMA_SQL)?;
        conn.pragma_update(None, "application_id", SPOOL_APPLICATION_ID)?;

        conn.execute_batch("BEGIN IMMEDIATE;")?;
        insert_manifest_kv(&conn, spec)?;
        let (exp_n, vend_n) = insert_scopes_and_items(&conn, spec)?;
        insert_edges_and_retired(&conn, spec)?;

        let content_hash = compute_connection_content_hash(&conn)?;
        conn.execute(
            "INSERT INTO manifest (key, value) VALUES ('content_hash', ?1)",
            params![content_hash],
        )?;
        conn.execute("INSERT INTO fts(fts) VALUES('optimize')", [])?;
        conn.execute_batch("COMMIT;")?;
        conn.execute_batch("VACUUM;")?;
        (exp_n, vend_n, content_hash)
    };

    tmp.persist(dest_path)
        .map_err(|e| anyhow!("persist spool `{}`: {}", dest_path.display(), e.error))?;
    let file_sha256 = hash_file_sha256(dest_path)?;
    Ok(BuiltSpoolSummary {
        file_sha256,
        content_hash,
        exported_items,
        vendored_items,
    })
}
