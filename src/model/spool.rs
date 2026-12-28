use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

/// Trust level for a mounted `.spool` pack in `spools.toml`.
/// Downloaded `cards` spools default to `Adopted` (which propagates a caveat onto citing cards).
/// Promoting to `Trusted` is human-only (interactive TTY or web UI displaying `file_sha256`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SpoolTrust {
    #[default]
    Adopted,
    Trusted,
}

impl SpoolTrust {
    pub fn label(self) -> &'static str {
        match self {
            Self::Adopted => "adopted",
            Self::Trusted => "trusted",
        }
    }
}

/// One mounted `.spool` declaration under `[spools.<mount>]` in workspace-root `spools.toml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SpoolMount {
    /// Canonical lowercase pack name from `manifest.name` (hashed into `SPOOL_DEP`/`SPOOL_SRC`).
    pub pack_name: String,
    /// Open spool kind string (`"cards"` | `"corpus"` | future kinds).
    pub kind: String,
    #[serde(default)]
    pub version: String,
    /// Raw `.spool` file SHA-256 (verified on download and used as machine blob-store key).
    pub file_sha256: String,
    /// Logical semantic content hash (independent of build timestamp and SQLite version).
    pub content_hash: String,
    #[serde(default)]
    pub trust: SpoolTrust,
    /// Unhashed transport URL hints (replacing a dead URL causes zero hash churn).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sources: Vec<String>,
    /// Optional human provenance note (unhashed).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin_note: Option<String>,
    /// Immutable text-scan flags recorded by `spool add`/`spool fetch` (`library::scan_core`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub scan_flags: Vec<String>,
    /// Forward-compatible unknown TOML fields preserved across saves and merges.
    #[serde(flatten, default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, toml::Value>,
}

/// Workspace-root `spools.toml` file.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct SpoolsConfig {
    #[serde(default)]
    pub spools: BTreeMap<String, SpoolMount>,
    /// Forward-compatible unknown top-level TOML fields preserved across saves.
    #[serde(flatten, default, skip_serializing_if = "BTreeMap::is_empty")]
    pub extra: BTreeMap<String, toml::Value>,
}

/// Serialized upstream taint flag carried on a spool item pin.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
pub struct SpoolTaintEntry {
    pub category: String,
    pub message: String,
}

/// CLI-owned pin record for one cited `@<mount>/<id>` item in `.evidence/_spools/<mount>.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpoolPinEntry {
    pub kind: String,
    pub interface_hash: String,
    pub state: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub taints: Vec<SpoolTaintEntry>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub locator: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub title: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub waived_gap: bool,
}

impl SpoolPinEntry {
    pub fn is_definition(&self) -> bool {
        self.kind.eq_ignore_ascii_case("definition")
    }
}

/// Local suspect flag recorded on a cited spool item in `.evidence/_spools/<mount>.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpoolSuspectRecord {
    pub reason: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub flagged_at: String,
}

/// CLI-owned pin file at `.evidence/_spools/<mount>.json`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpoolPinsFile {
    pub pack_name: String,
    pub spool_file_sha256: String,
    #[serde(default)]
    pub pins: BTreeMap<String, SpoolPinEntry>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub suspect: BTreeMap<String, SpoolSuspectRecord>,
}

/// Pure flat-file spool state loaded onto `Workspace` (never opens SQLite on `Workspace::load`).
#[derive(Debug, Clone, Default)]
pub struct SpoolWorkspaceState {
    pub config: SpoolsConfig,
    pub pins: BTreeMap<String, SpoolPinsFile>,
    /// Mount names whose `.evidence/_spools/<mount>.json` failed to parse (fail closed).
    pub corrupt_pins: BTreeSet<String>,
    /// Quarantined invalid mount entries stripped from `config.spools` (`mount -> reason`).
    pub invalid_mounts: BTreeMap<String, String>,
    /// Error message if `spools.toml` itself was malformed or had quarantined mounts (fail closed).
    pub config_error: Option<String>,
}

impl SpoolWorkspaceState {
    pub fn get_mount(&self, mount: &str) -> Option<&SpoolMount> {
        self.config.spools.get(mount)
    }

    pub fn get_pin(&self, mount: &str, item_id: &str) -> Option<&SpoolPinEntry> {
        self.pins.get(mount).and_then(|pf| pf.pins.get(item_id))
    }

    pub fn get_suspect(&self, mount: &str, item_id: &str) -> Option<&SpoolSuspectRecord> {
        self.pins.get(mount).and_then(|pf| pf.suspect.get(item_id))
    }
}
