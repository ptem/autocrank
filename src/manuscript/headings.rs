use super::model::{PaperManifest, PaperSection};

pub fn heading_kind_label(level: u8) -> &'static str {
    match level {
        1 => "section",
        2 => "subsection",
        _ => "subsubsection",
    }
}

fn appendix_major_label(n: usize) -> String {
    if n == 0 {
        return "A".to_string();
    }
    let mut rem = n;
    let mut chars = Vec::new();
    while rem > 0 {
        rem -= 1;
        chars.push((b'A' + (rem % 26) as u8) as char);
        rem /= 26;
    }
    chars.into_iter().rev().collect()
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HeadingMeta {
    pub level: u8,
    pub number: String,
    pub major_label: String,
    pub sub_number: usize,
    pub subtree_end: usize,
    pub can_promote: bool,
    pub can_demote: bool,
}

impl PaperManifest {
    /// Flatten legacy `[[sections.subsections]]` entries into flat `level = 2` headings, enforce
    /// appendix-tail ordering (LaTeX `\appendix` is one-way), and enforce valid 1..=3 hierarchy.
    pub fn normalize_headings(&mut self) {
        let mut flat: Vec<PaperSection> = Vec::with_capacity(self.sections.len());
        for mut sec in std::mem::take(&mut self.sections) {
            sec.level = sec.level.clamp(1, 3);
            let parent_app = sec.appendix;
            let legacy_subs = std::mem::take(&mut sec.subsections);
            flat.push(sec);
            for sub in legacy_subs {
                flat.push(PaperSection {
                    id: sub.id,
                    title: sub.title,
                    level: 2,
                    appendix: parent_app,
                    items: sub.items,
                    subsections: Vec::new(),
                    extra: sub.extra,
                });
            }
        }
        // Group level-1 subtrees so non-appendix sections always precede appendix sections,
        // and every descendant inherits its top-level section's `appendix` flag.
        let mut main_secs: Vec<PaperSection> = Vec::with_capacity(flat.len());
        let mut app_secs: Vec<PaperSection> = Vec::new();
        let mut in_app_subtree = false;
        let mut seen_any = false;
        for mut sec in flat {
            if !seen_any || sec.level == 1 {
                sec.level = 1;
                in_app_subtree = sec.appendix;
                seen_any = true;
            } else {
                sec.appendix = in_app_subtree;
            }
            if in_app_subtree {
                app_secs.push(sec);
            } else {
                main_secs.push(sec);
            }
        }
        let fix_levels = |list: &mut [PaperSection]| {
            let mut prev_level = 0u8;
            for sec in list {
                if prev_level == 0 {
                    sec.level = 1;
                } else if sec.level > prev_level + 1 {
                    sec.level = prev_level + 1;
                }
                prev_level = sec.level;
            }
        };
        fix_levels(&mut main_secs);
        fix_levels(&mut app_secs);
        main_secs.extend(app_secs);
        self.sections = main_secs;
    }

    pub fn top_level_section_count(&self) -> usize {
        self.sections.iter().filter(|s| s.level <= 1).count()
    }

    pub fn subtree_end(&self, idx: usize) -> usize {
        let Some(sec) = self.sections.get(idx) else {
            return self.sections.len();
        };
        let lvl = sec.level.clamp(1, 3);
        let app = sec.appendix;
        let mut end = idx + 1;
        while end < self.sections.len()
            && self.sections[end].appendix == app
            && self.sections[end].level.clamp(1, 3) > lvl
        {
            end += 1;
        }
        end
    }

    pub fn heading_metas(&self) -> Vec<HeadingMeta> {
        let mut out = Vec::with_capacity(self.sections.len());
        let (mut c1, mut c2, mut c3) = (0usize, 0usize, 0usize);
        let mut in_appendix = false;
        for (i, sec) in self.sections.iter().enumerate() {
            let lvl = sec.level.clamp(1, 3);
            if sec.appendix && !in_appendix {
                in_appendix = true;
                c1 = 0;
                c2 = 0;
                c3 = 0;
            }
            let (number, major_label) = match lvl {
                1 => {
                    c1 += 1;
                    c2 = 0;
                    c3 = 0;
                    let maj = if sec.appendix {
                        appendix_major_label(c1)
                    } else {
                        format!("{c1}")
                    };
                    (maj.clone(), maj)
                }
                2 => {
                    if c1 == 0 {
                        c1 = 1;
                    }
                    c2 += 1;
                    c3 = 0;
                    let maj = if sec.appendix {
                        appendix_major_label(c1)
                    } else {
                        format!("{c1}")
                    };
                    (format!("{maj}.{c2}"), maj)
                }
                _ => {
                    if c1 == 0 {
                        c1 = 1;
                    }
                    if c2 == 0 {
                        c2 = 1;
                    }
                    c3 += 1;
                    let maj = if sec.appendix {
                        appendix_major_label(c1)
                    } else {
                        format!("{c1}")
                    };
                    (format!("{maj}.{c2}.{c3}"), maj)
                }
            };
            let end = self.subtree_end(i);
            let can_demote = lvl < 3
                && i > 0
                && self.sections[i - 1].appendix == sec.appendix
                && self.sections[i - 1].level.clamp(1, 3) >= lvl
                && !(i..end).any(|k| self.sections[k].level.clamp(1, 3) >= 3);
            out.push(HeadingMeta {
                level: lvl,
                number,
                major_label,
                sub_number: c2,
                subtree_end: end,
                can_promote: lvl > 1,
                can_demote,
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
