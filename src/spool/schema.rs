use crate::model::SpoolTaintEntry;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// SQLite `PRAGMA application_id` identifying `.spool` files (`"ACSP"` in ASCII).
pub const SPOOL_APPLICATION_ID: i32 = 0x4143_5350;
pub const READER_SCHEMA_MAJOR: u32 = 1;
pub const READER_SCHEMA_MINOR: u32 = 1;
pub const SPOOL_HASH_SPEC: &str = "autocrank-merkle-v2";

/// Canonical SQLite DDL for `.spool` v1.0.
pub const SPOOL_SCHEMA_SQL: &str = r#"
CREATE TABLE manifest (
    key   TEXT PRIMARY KEY,
    value TEXT NOT NULL
) WITHOUT ROWID;

CREATE TABLE scopes (
    scope_id             TEXT PRIMARY KEY,
    standing_assumptions TEXT NOT NULL DEFAULT ''
) WITHOUT ROWID;

CREATE TABLE scope_defaults (
    scope_id TEXT NOT NULL,
    key      TEXT NOT NULL,
    value    TEXT NOT NULL,
    PRIMARY KEY (scope_id, key)
) WITHOUT ROWID;

CREATE TABLE scope_symbols (
    scope_id   TEXT NOT NULL,
    stem       TEXT NOT NULL,
    tex        TEXT NOT NULL DEFAULT '',
    typst      TEXT NOT NULL DEFAULT '',
    definition TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (scope_id, stem)
) WITHOUT ROWID;

CREATE TABLE items (
    id             TEXT PRIMARY KEY,
    slug           TEXT NOT NULL,
    kind           TEXT NOT NULL,
    title          TEXT NOT NULL,
    statement      TEXT NOT NULL,
    interface_hash TEXT NOT NULL,
    full_hash      TEXT NOT NULL DEFAULT '',
    exported       INTEGER NOT NULL DEFAULT 1,
    origin_pack    TEXT NOT NULL DEFAULT '',
    origin_id      TEXT NOT NULL DEFAULT '',
    state          TEXT NOT NULL,
    taints_json    TEXT NOT NULL DEFAULT '[]',
    scope_id       TEXT NOT NULL,
    locator        TEXT NOT NULL DEFAULT '',
    aliases_text   TEXT NOT NULL DEFAULT ''
) WITHOUT ROWID;

CREATE TABLE bodies (
    item_id        TEXT PRIMARY KEY,
    proof_or_prose TEXT NOT NULL DEFAULT '',
    notes          TEXT NOT NULL DEFAULT ''
) WITHOUT ROWID;

CREATE TABLE deps (
    from_id     TEXT NOT NULL,
    to_id       TEXT NOT NULL,
    origin_pack TEXT NOT NULL DEFAULT '',
    origin_id   TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (from_id, to_id)
) WITHOUT ROWID;
CREATE INDEX idx_deps_to ON deps(to_id);

CREATE TABLE links (
    from_id     TEXT NOT NULL,
    to_id       TEXT NOT NULL,
    relation    TEXT NOT NULL DEFAULT 'see_also',
    anchor_text TEXT NOT NULL DEFAULT '',
    PRIMARY KEY (from_id, to_id, relation)
) WITHOUT ROWID;
CREATE INDEX idx_links_to ON links(to_id);
CREATE INDEX idx_items_exp_kind ON items(exported, kind);
CREATE INDEX idx_items_id_nocase ON items(id COLLATE NOCASE);

CREATE TABLE external_refs (
    item_id   TEXT NOT NULL,
    authority TEXT NOT NULL,
    ref_key   TEXT NOT NULL,
    PRIMARY KEY (authority, ref_key, item_id)
) WITHOUT ROWID;
CREATE INDEX idx_ext_refs_item ON external_refs(item_id);
CREATE INDEX idx_ext_refs_key_nocase ON external_refs(ref_key COLLATE NOCASE);

CREATE TABLE retired (
    old_id       TEXT PRIMARY KEY,
    reason       TEXT NOT NULL,
    targets_json TEXT NOT NULL DEFAULT '[]',
    note         TEXT NOT NULL DEFAULT ''
) WITHOUT ROWID;

CREATE TABLE item_rank (
    item_id       TEXT PRIMARY KEY,
    in_degree     INTEGER NOT NULL DEFAULT 0,
    dep_in_degree INTEGER NOT NULL DEFAULT 0,
    chapter       TEXT NOT NULL DEFAULT ''
) WITHOUT ROWID;
CREATE INDEX idx_item_rank_chapter ON item_rank(chapter, in_degree DESC);

CREATE VIRTUAL TABLE fts USING fts5(
    item_id UNINDEXED,
    title,
    aliases_text,
    statement,
    tokenize='porter unicode61 remove_diacritics 2'
);
"#;

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpoolManifest {
    pub schema_major: u32,
    pub schema_minor: u32,
    pub min_reader_major: u32,
    pub min_reader_minor: u32,
    pub hash_spec: String,
    pub name: String,
    pub kind: String,
    pub version: String,
    pub content_hash: String,
    pub built_at: String,
    pub cite_key: Option<String>,
    pub bibtex: Option<String>,
    pub citation: Option<String>,
    pub url_template: Option<String>,
    pub locator_template: Option<String>,
    pub extra: BTreeMap<String, String>,
}

fn extract_first_bibtex_key(raw: &str) -> Option<String> {
    let mut rest = raw;
    while let Some(at) = rest.find('@') {
        rest = &rest[at + 1..];
        let Some(open) = rest.find('{') else {
            break;
        };
        let entry_type = rest[..open].trim();
        let after = &rest[open + 1..];
        if entry_type.eq_ignore_ascii_case("string")
            || entry_type.eq_ignore_ascii_case("preamble")
            || entry_type.eq_ignore_ascii_case("comment")
        {
            rest = after;
            continue;
        }
        let key = after
            .split([',', '\n', '\r', '}'])
            .next()
            .unwrap_or("")
            .trim();
        if !key.is_empty() && crate::identifiers::is_valid_spool_cite_key(key) {
            return Some(key.to_string());
        }
        rest = after;
    }
    None
}

fn encode_url_plus(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        if b == b' ' {
            out.push('+');
        } else if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

impl SpoolManifest {
    pub fn effective_cite_key(&self) -> String {
        if let Some(ref bib) = self.bibtex
            && let Some(bk) = extract_first_bibtex_key(bib)
        {
            return bk;
        }
        if let Some(ref ck) = self.cite_key
            && crate::identifiers::is_valid_spool_cite_key(ck)
        {
            return ck.clone();
        }
        format!("spool-{}", self.name)
    }

    pub fn format_locator(&self, item: &SpoolItem) -> String {
        if !item.locator.trim().is_empty() {
            return item.locator.trim().to_string();
        }
        if let Some(ref tmpl) = self.locator_template
            && !tmpl.trim().is_empty()
        {
            return tmpl
                .replace("{id}", &item.id)
                .replace("{slug}", &item.slug)
                .replace("{title}", &item.title);
        }
        item.id.clone()
    }

    pub fn format_item_url(&self, item: &SpoolItem) -> Option<String> {
        let tmpl = self.url_template.as_deref()?.trim();
        if tmpl.is_empty() {
            return None;
        }
        let u = tmpl
            .replace("{id}", &item.id)
            .replace("{slug}", &item.slug)
            .replace("{slug_url}", &encode_url_plus(&item.slug))
            .replace("{title_url}", &encode_url_plus(&item.title));
        if u.starts_with("https://") || u.starts_with("http://") {
            Some(u)
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpoolSymbol {
    pub scope_id: String,
    pub stem: String,
    pub tex: String,
    pub typst: String,
    pub definition: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpoolScope {
    pub scope_id: String,
    pub standing_assumptions: String,
    pub defaults: BTreeMap<String, String>,
    pub symbols: BTreeMap<String, SpoolSymbol>,
}

impl SpoolScope {
    pub fn to_ambient_scope(&self) -> crate::conventions::EffectiveAmbientScope {
        let sa = self.standing_assumptions.trim();
        crate::conventions::EffectiveAmbientScope {
            standing_assumptions: (!sa.is_empty()).then(|| sa.to_string()),
            defaults: self.defaults.clone(),
            shadowed_defaults: BTreeMap::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpoolItem {
    pub id: String,
    pub slug: String,
    pub kind: String,
    pub title: String,
    pub statement: String,
    pub interface_hash: String,
    pub full_hash: String,
    pub exported: bool,
    pub origin_pack: String,
    pub origin_id: String,
    pub state: String,
    pub taints: Vec<SpoolTaintEntry>,
    pub waived_gap: bool,
    pub scope_id: String,
    pub locator: String,
    pub aliases_text: String,
}

impl SpoolItem {
    /// Fail-closed state normalization: unknown state strings degrade to `"unverified"`.
    pub fn normalized_state(raw: &str) -> String {
        match raw.trim().to_ascii_lowercase().as_str() {
            "formal" => "formal".to_string(),
            "verified" => "verified".to_string(),
            "pass" => "pass".to_string(),
            "ok" => "ok".to_string(),
            "corpus" => "corpus".to_string(),
            _ => "unverified".to_string(),
        }
    }

    pub fn is_known_dep_kind(kind: &str) -> bool {
        matches!(
            kind.trim().to_ascii_lowercase().as_str(),
            "claim" | "definition" | "example"
        )
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpoolBody {
    pub item_id: String,
    pub proof_or_prose: String,
    pub notes: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpoolDep {
    pub from_id: String,
    pub to_id: String,
    pub origin_pack: String,
    pub origin_id: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpoolLink {
    pub from_id: String,
    pub to_id: String,
    pub relation: String,
    pub anchor_text: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpoolExternalRef {
    pub item_id: String,
    pub authority: String,
    pub ref_key: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpoolRetired {
    pub old_id: String,
    pub reason: String,
    pub targets: Vec<String>,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpoolSearchHit {
    pub mount: String,
    pub pack_name: String,
    pub spool_kind: String,
    pub cite_key: String,
    pub id: String,
    pub kind: String,
    pub title: String,
    pub locator: String,
    pub state: String,
    pub snippet: String,
    pub score: f64,
    #[serde(default)]
    pub in_degree: usize,
    #[serde(default)]
    pub match_tier: u8,
    #[serde(default)]
    pub chapter: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SpoolSearchFilters {
    pub kind: Option<String>,
    pub chapter: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SpoolEdgeStub {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub locator: String,
    pub relation: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SpoolFacets {
    pub kinds: Vec<(String, usize)>,
    pub chapters: Vec<(String, usize)>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SpoolSearchPage {
    pub hits: Vec<SpoolSearchHit>,
    pub total: usize,
    pub has_more: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub capped_total: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SpoolSymbolHit {
    pub mount: String,
    pub scope_id: String,
    pub stem: String,
    pub tex: String,
    pub typst: String,
    pub definition: String,
}
