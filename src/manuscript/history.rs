use super::model::ManuscriptEngine;
use crate::merkle::sha256_bytes;
use crate::workspace::atomic_write_bytes;
use anyhow::{Context, Result};
use chrono::Utc;
use serde::Serialize;
use std::collections::{BTreeMap, VecDeque};
use std::fs;
use std::path::Path;

const MAX_MANUSCRIPT_HISTORY: usize = 40;
const PROSE_COALESCE_WINDOW_MS: i64 = 5_000;

/// Exact on-disk state of a manuscript's editable files (`paper.toml`, `paper.tex`/`paper.typ`,
/// and optional `stash.toml`) captured for atomic multi-step Undo / Redo.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManuscriptFilesSnapshot {
    pub manifest_raw: String,
    pub source_raw: String,
    pub stash_raw: Option<String>,
}

impl ManuscriptFilesSnapshot {
    pub fn capture(dir: &Path, engine: ManuscriptEngine) -> Result<Self> {
        let manifest_path = dir.join("paper.toml");
        let manifest_raw = fs::read_to_string(&manifest_path)
            .with_context(|| format!("failed reading {}", manifest_path.display()))?;
        let src_path = dir.join(engine.source_filename());
        let source_raw = if src_path.is_file() {
            fs::read_to_string(&src_path)
                .with_context(|| format!("failed reading {}", src_path.display()))?
        } else {
            String::new()
        };
        let stash_path = dir.join("stash.toml");
        let stash_raw = if stash_path.is_file() {
            Some(
                fs::read_to_string(&stash_path)
                    .with_context(|| format!("failed reading {}", stash_path.display()))?,
            )
        } else {
            None
        };
        Ok(Self {
            manifest_raw,
            source_raw,
            stash_raw,
        })
    }

    pub fn hashes(&self) -> (String, String) {
        (
            sha256_bytes(self.manifest_raw.as_bytes()),
            sha256_bytes(self.source_raw.as_bytes()),
        )
    }

    pub fn restore(&self, dir: &Path, engine: ManuscriptEngine) -> Result<()> {
        atomic_write_bytes(&dir.join("paper.toml"), self.manifest_raw.as_bytes())?;
        atomic_write_bytes(
            &dir.join(engine.source_filename()),
            self.source_raw.as_bytes(),
        )?;
        let stash_path = dir.join("stash.toml");
        match &self.stash_raw {
            Some(raw) => atomic_write_bytes(&stash_path, raw.as_bytes())?,
            None => {
                if stash_path.is_file() {
                    fs::remove_file(&stash_path)?;
                }
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
struct HistoryEntry {
    label: String,
    coalesce_key: Option<String>,
    recorded_at_ms: i64,
    before: ManuscriptFilesSnapshot,
    after: ManuscriptFilesSnapshot,
}

#[derive(Debug, Default)]
struct SlugHistory {
    undo: VecDeque<HistoryEntry>,
    redo: VecDeque<HistoryEntry>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
pub struct ManuscriptHistorySummary {
    pub can_undo: bool,
    pub can_redo: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub undo_label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub redo_label: Option<String>,
}

#[derive(Debug)]
pub enum HistoryApplyError {
    NothingToApply(&'static str),
    ExternalConflict(String),
    Io(anyhow::Error),
}

#[derive(Debug, Clone)]
pub struct HistoryApplyOutcome {
    pub label: String,
    pub summary: ManuscriptHistorySummary,
}

#[derive(Debug, Default)]
pub struct ManuscriptHistoryStore {
    by_slug: BTreeMap<String, SlugHistory>,
}

impl ManuscriptHistoryStore {
    pub fn summary(&self, slug: &str) -> ManuscriptHistorySummary {
        let Some(h) = self.by_slug.get(slug) else {
            return ManuscriptHistorySummary::default();
        };
        ManuscriptHistorySummary {
            can_undo: !h.undo.is_empty(),
            can_redo: !h.redo.is_empty(),
            undo_label: h.undo.back().map(|e| e.label.clone()),
            redo_label: h.redo.back().map(|e| e.label.clone()),
        }
    }

    pub fn record_mutation(
        &mut self,
        slug: &str,
        label: impl Into<String>,
        coalesce_key: Option<&str>,
        before: ManuscriptFilesSnapshot,
        after: ManuscriptFilesSnapshot,
    ) {
        if before == after {
            return;
        }
        let now_ms = Utc::now().timestamp_millis();
        let hist = self.by_slug.entry(slug.to_string()).or_default();
        hist.redo.clear();

        if let Some(ckey) = coalesce_key
            && let Some(tip) = hist.undo.back_mut()
            && tip.coalesce_key.as_deref() == Some(ckey)
            && now_ms.saturating_sub(tip.recorded_at_ms) <= PROSE_COALESCE_WINDOW_MS
            && tip.after == before
        {
            tip.after = after;
            tip.recorded_at_ms = now_ms;
            return;
        }

        hist.undo.push_back(HistoryEntry {
            label: label.into(),
            coalesce_key: coalesce_key.map(str::to_string),
            recorded_at_ms: now_ms,
            before,
            after,
        });
        while hist.undo.len() > MAX_MANUSCRIPT_HISTORY {
            hist.undo.pop_front();
        }
    }

    pub fn undo(
        &mut self,
        slug: &str,
        dir: &Path,
        engine: ManuscriptEngine,
    ) -> std::result::Result<HistoryApplyOutcome, HistoryApplyError> {
        self.apply_step(slug, dir, engine, false)
    }

    pub fn redo(
        &mut self,
        slug: &str,
        dir: &Path,
        engine: ManuscriptEngine,
    ) -> std::result::Result<HistoryApplyOutcome, HistoryApplyError> {
        self.apply_step(slug, dir, engine, true)
    }

    fn apply_step(
        &mut self,
        slug: &str,
        dir: &Path,
        engine: ManuscriptEngine,
        is_redo: bool,
    ) -> std::result::Result<HistoryApplyOutcome, HistoryApplyError> {
        let cur = ManuscriptFilesSnapshot::capture(dir, engine).map_err(HistoryApplyError::Io)?;
        let (empty_msg, conflict_msg) = if is_redo {
            (
                "Nothing to redo.",
                "Manuscript changed externally on disk; redo history reset.",
            )
        } else {
            (
                "Nothing to undo.",
                "Manuscript changed externally on disk; undo history reset.",
            )
        };
        let Some(hist) = self.by_slug.get_mut(slug) else {
            return Err(HistoryApplyError::NothingToApply(empty_msg));
        };
        let tip = if is_redo {
            hist.redo.back()
        } else {
            hist.undo.back()
        };
        let Some(tip) = tip else {
            return Err(HistoryApplyError::NothingToApply(empty_msg));
        };
        let expected_hashes = if is_redo {
            tip.before.hashes()
        } else {
            tip.after.hashes()
        };
        if expected_hashes != cur.hashes() {
            hist.undo.clear();
            hist.redo.clear();
            return Err(HistoryApplyError::ExternalConflict(conflict_msg.into()));
        }
        // Restore on disk before popping so a transient I/O error never loses the history step.
        let target_snap = if is_redo { &tip.after } else { &tip.before };
        target_snap
            .restore(dir, engine)
            .map_err(HistoryApplyError::Io)?;
        let (src_stack, dst_stack) = if is_redo {
            (&mut hist.redo, &mut hist.undo)
        } else {
            (&mut hist.undo, &mut hist.redo)
        };
        let Some(entry) = src_stack.pop_back() else {
            return Err(HistoryApplyError::NothingToApply(empty_msg));
        };
        let label = entry.label.clone();
        dst_stack.push_back(entry);
        while dst_stack.len() > MAX_MANUSCRIPT_HISTORY {
            dst_stack.pop_front();
        }
        Ok(HistoryApplyOutcome {
            label,
            summary: self.summary(slug),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn undo_redo_restores_files_cleans_stash_coalesces_prose_and_guards_external_edits() {
        let tmp = tempdir().unwrap();
        let dir = tmp.path();
        fs::write(dir.join("paper.toml"), "title = \"v0\"\n").unwrap();
        fs::write(dir.join("paper.tex"), "v0\n").unwrap();

        let mut store = ManuscriptHistoryStore::default();
        let s0 = ManuscriptFilesSnapshot::capture(dir, ManuscriptEngine::Tex).unwrap();

        // No-op mutation must not push an undo entry.
        store.record_mutation("p1", "Noop", None, s0.clone(), s0.clone());
        assert!(!store.summary("p1").can_undo);

        // Two rapid prose saves on same prose_id coalesce into one undo step.
        fs::write(dir.join("paper.tex"), "v1\n").unwrap();
        let s1 = ManuscriptFilesSnapshot::capture(dir, ManuscriptEngine::Tex).unwrap();
        store.record_mutation("p1", "Edit prose", Some("prose:p-1"), s0, s1.clone());

        fs::write(dir.join("paper.tex"), "v2\n").unwrap();
        let s2 = ManuscriptFilesSnapshot::capture(dir, ManuscriptEngine::Tex).unwrap();
        store.record_mutation("p1", "Edit prose", Some("prose:p-1"), s1, s2.clone());

        // Second structural action adds stash.toml.
        fs::write(dir.join("paper.toml"), "title = \"v3\"\n").unwrap();
        fs::write(dir.join("stash.toml"), "entries = []\n").unwrap();
        let s3 = ManuscriptFilesSnapshot::capture(dir, ManuscriptEngine::Tex).unwrap();
        store.record_mutation("p1", "Stash prose", None, s2, s3);

        // Undo #1 removes stash.toml completely (no 0-byte leak) and restores paper.toml.
        let u1 = store.undo("p1", dir, ManuscriptEngine::Tex).unwrap();
        assert_eq!(u1.label, "Stash prose");
        assert!(!dir.join("stash.toml").exists());
        assert_eq!(
            fs::read_to_string(dir.join("paper.toml")).unwrap(),
            "title = \"v0\"\n"
        );

        // Undo #2 jumps straight back to v0 because v1+v2 coalesced!
        let u2 = store.undo("p1", dir, ManuscriptEngine::Tex).unwrap();
        assert_eq!(u2.label, "Edit prose");
        assert_eq!(fs::read_to_string(dir.join("paper.tex")).unwrap(), "v0\n");
        assert!(!u2.summary.can_undo);
        assert!(u2.summary.can_redo);

        // Redo restores v2 cleanly.
        let r1 = store.redo("p1", dir, ManuscriptEngine::Tex).unwrap();
        assert_eq!(fs::read_to_string(dir.join("paper.tex")).unwrap(), "v2\n");
        assert!(r1.summary.can_undo);

        // External disk edit trips ExternalConflict and clears stale history.
        fs::write(dir.join("paper.tex"), "external-agent-edit\n").unwrap();
        let err = store.undo("p1", dir, ManuscriptEngine::Tex).unwrap_err();
        assert!(matches!(err, HistoryApplyError::ExternalConflict(_)));
        assert!(!store.summary("p1").can_undo);
        assert!(!store.summary("p1").can_redo);
    }
}
