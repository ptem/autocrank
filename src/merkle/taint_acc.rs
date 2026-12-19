use crate::model::{TaintCategory, TaintEntry};
use std::collections::HashMap;

#[inline]
fn taint_key_hash(cat: TaintCategory, msg: &str) -> u64 {
    let mut h: u64 = 0xcbf29ce484222325 ^ (cat as u64);
    for &b in msg.as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    h
}

#[derive(Default)]
pub(super) struct CardTaintAcc {
    pub(super) entries: Vec<TaintEntry>,
    index: HashMap<u64, usize>,
    has_collision: bool,
    pub(super) diagnostics: Vec<String>,
}

impl CardTaintAcc {
    fn find_existing(&self, cat: TaintCategory, msg: &str, h: u64) -> Option<usize> {
        if let Some(&idx) = self.index.get(&h)
            && self.entries[idx].category == cat
            && self.entries[idx].message == msg
        {
            return Some(idx);
        }
        if self.has_collision {
            return self
                .entries
                .iter()
                .position(|e| e.category == cat && e.message == msg);
        }
        None
    }

    pub(super) fn push_taint(&mut self, entry: TaintEntry) {
        let h = taint_key_hash(entry.category, &entry.message);
        if let Some(idx) = self.find_existing(entry.category, &entry.message, h) {
            let existing = &mut self.entries[idx];
            if entry.direct && !existing.direct {
                existing.direct = true;
                existing.origin = None;
            }
            if existing.excerpt_ref.is_none() && entry.excerpt_ref.is_some() {
                existing.excerpt_ref = entry.excerpt_ref;
            }
            return;
        }
        let idx = self.entries.len();
        if self.index.insert(h, idx).is_some() {
            self.has_collision = true;
        }
        self.entries.push(entry);
    }

    /// Fast path for inherited (`direct == false`) taints: avoids cloning `message`, `origin`, and
    /// `excerpt_ref` whenever `(category, message)` is already present.
    pub(super) fn merge_inherited_if_present(
        &mut self,
        category: TaintCategory,
        msg: &str,
        excerpt_ref: &Option<(String, String)>,
    ) -> bool {
        let h = taint_key_hash(category, msg);
        if let Some(idx) = self.find_existing(category, msg, h) {
            let existing = &mut self.entries[idx];
            if existing.excerpt_ref.is_none() && excerpt_ref.is_some() {
                existing.excerpt_ref = excerpt_ref.clone();
            }
            true
        } else {
            false
        }
    }
}
