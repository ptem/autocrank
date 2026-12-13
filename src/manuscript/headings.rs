use super::model::{PaperItem, PaperManifest, PaperSection};

pub fn heading_kind_label(level: u8) -> &'static str {
    match level {
        1 => "section",
        2 => "subsection",
        _ => "subsubsection",
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadingMeta {
    pub index: usize,
    pub level: u8,
    pub number: String,
    pub major_number: usize,
    pub sub_number: usize,
    pub subtree_end: usize,
    pub child_count: usize,
    pub can_promote: bool,
    pub can_demote: bool,
    pub demote_block_reason: Option<&'static str>,
    pub can_move_up: bool,
    pub can_move_down: bool,
    pub subtree_prose_count: usize,
    pub subtree_card_count: usize,
}

impl PaperManifest {
    /// Flatten legacy `[[sections.subsections]]` entries into flat `level = 2` headings and enforce
    /// valid LaTeX 1..=3 heading hierarchy (first heading is level 1; no heading skips a level).
    pub fn normalize_headings(&mut self) {
        let mut flat: Vec<PaperSection> = Vec::with_capacity(self.sections.len());
        for mut sec in std::mem::take(&mut self.sections) {
            sec.level = sec.level.clamp(1, 3);
            let legacy_subs = std::mem::take(&mut sec.subsections);
            flat.push(sec);
            for sub in legacy_subs {
                flat.push(PaperSection {
                    id: sub.id,
                    title: sub.title,
                    level: 2,
                    items: sub.items,
                    subsections: Vec::new(),
                });
            }
        }
        let mut prev_level = 0u8;
        for sec in &mut flat {
            if prev_level == 0 {
                sec.level = 1;
            } else if sec.level > prev_level + 1 {
                sec.level = prev_level + 1;
            }
            prev_level = sec.level;
        }
        self.sections = flat;
    }

    pub fn top_level_section_count(&self) -> usize {
        self.sections.iter().filter(|s| s.level <= 1).count()
    }

    pub fn subtree_end(&self, idx: usize) -> usize {
        let Some(sec) = self.sections.get(idx) else {
            return self.sections.len();
        };
        let lvl = sec.level.clamp(1, 3);
        let mut end = idx + 1;
        while end < self.sections.len() && self.sections[end].level.clamp(1, 3) > lvl {
            end += 1;
        }
        end
    }

    pub fn prev_sibling_index(&self, idx: usize) -> Option<usize> {
        let lvl = self.sections.get(idx)?.level.clamp(1, 3);
        let mut p = idx;
        while p > 0 {
            p -= 1;
            let pl = self.sections[p].level.clamp(1, 3);
            if pl < lvl {
                return None;
            }
            if pl == lvl {
                return Some(p);
            }
        }
        None
    }

    pub fn next_sibling_index(&self, idx: usize) -> Option<usize> {
        let lvl = self.sections.get(idx)?.level.clamp(1, 3);
        let end = self.subtree_end(idx);
        (end < self.sections.len() && self.sections[end].level.clamp(1, 3) == lvl).then_some(end)
    }

    pub fn heading_metas(&self) -> Vec<HeadingMeta> {
        let mut out = Vec::with_capacity(self.sections.len());
        let (mut c1, mut c2, mut c3) = (0usize, 0usize, 0usize);
        for (i, sec) in self.sections.iter().enumerate() {
            let lvl = sec.level.clamp(1, 3);
            let number = match lvl {
                1 => {
                    c1 += 1;
                    c2 = 0;
                    c3 = 0;
                    format!("{c1}")
                }
                2 => {
                    if c1 == 0 {
                        c1 = 1;
                    }
                    c2 += 1;
                    c3 = 0;
                    format!("{c1}.{c2}")
                }
                _ => {
                    if c1 == 0 {
                        c1 = 1;
                    }
                    if c2 == 0 {
                        c2 = 1;
                    }
                    c3 += 1;
                    format!("{c1}.{c2}.{c3}")
                }
            };
            let end = self.subtree_end(i);
            let (can_demote, demote_block_reason) = if lvl >= 3 {
                (false, Some("Maximum heading depth (3 levels) reached"))
            } else if i == 0 {
                (false, Some("First heading must remain a top-level section"))
            } else if self.sections[i - 1].level.clamp(1, 3) < lvl {
                (
                    false,
                    Some("Needs a preceding heading at the same depth to nest under"),
                )
            } else if (i..end).any(|k| self.sections[k].level.clamp(1, 3) >= 3) {
                (
                    false,
                    Some("Contains a subsubsection (max heading depth is 3)"),
                )
            } else {
                (true, None)
            };
            let mut subtree_prose_count = 0usize;
            let mut subtree_card_count = 0usize;
            for s in &self.sections[i..end] {
                for it in &s.items {
                    match it {
                        PaperItem::Prose { .. } => subtree_prose_count += 1,
                        PaperItem::Card { .. } => subtree_card_count += 1,
                    }
                }
            }
            out.push(HeadingMeta {
                index: i,
                level: lvl,
                number,
                major_number: c1,
                sub_number: c2,
                subtree_end: end,
                child_count: end.saturating_sub(i + 1),
                can_promote: lvl > 1,
                can_demote,
                demote_block_reason,
                can_move_up: self.prev_sibling_index(i).is_some(),
                can_move_down: self.next_sibling_index(i).is_some(),
                subtree_prose_count,
                subtree_card_count,
            });
        }
        out
    }

    pub fn promote_heading(&mut self, idx: usize) -> bool {
        self.normalize_headings();
        if idx >= self.sections.len() || self.sections[idx].level <= 1 {
            return false;
        }
        let end = self.subtree_end(idx);
        for s in &mut self.sections[idx..end] {
            s.level = s.level.saturating_sub(1).max(1);
        }
        self.normalize_headings();
        true
    }

    pub fn demote_heading(&mut self, idx: usize) -> bool {
        self.normalize_headings();
        let metas = self.heading_metas();
        let Some(meta) = metas.get(idx) else {
            return false;
        };
        if !meta.can_demote {
            return false;
        }
        let end = meta.subtree_end;
        for s in &mut self.sections[idx..end] {
            s.level = (s.level + 1).min(3);
        }
        self.normalize_headings();
        true
    }

    pub fn move_heading_sibling(&mut self, idx: usize, delta: isize) -> bool {
        self.normalize_headings();
        if delta < 0 {
            let Some(prev) = self.prev_sibling_index(idx) else {
                return false;
            };
            let end = self.subtree_end(idx);
            let block: Vec<PaperSection> = self.sections.drain(idx..end).collect();
            self.sections.splice(prev..prev, block);
            self.normalize_headings();
            return true;
        }
        if delta > 0 {
            let Some(next) = self.next_sibling_index(idx) else {
                return false;
            };
            let end = self.subtree_end(idx);
            let next_end = self.subtree_end(next);
            let block: Vec<PaperSection> = self.sections.drain(idx..end).collect();
            let dst = next_end.saturating_sub(block.len());
            self.sections.splice(dst..dst, block);
            self.normalize_headings();
            return true;
        }
        false
    }

    pub fn drag_move_heading_subtree(&mut self, src: usize, target_index: usize) -> bool {
        self.normalize_headings();
        if src >= self.sections.len() {
            return false;
        }
        let src_end = self.subtree_end(src);
        if target_index >= src && target_index <= src_end {
            return false;
        }
        let block: Vec<PaperSection> = self.sections.drain(src..src_end).collect();
        let len = block.len();
        let dst = if target_index > src {
            target_index.saturating_sub(len)
        } else {
            target_index
        }
        .min(self.sections.len());
        self.sections.splice(dst..dst, block);
        self.normalize_headings();
        true
    }
}
