use super::{
    MAX_PROOF_INCLUDE_DEPTH, MAX_PROOF_INCLUDED_FILES, ProofFileError, ResolvedProofFile,
    TexEnvSpan, TexMacroDef, TexSectionHeading, collect_tex_envs, collect_tex_sections,
    format_include_display_key, load_tex_include, parse_single_tex_macro_def, resolve_proof_file,
    scan_tex_control_sequences, skip_ws, split_proof_file_ref_checked,
    tex_between_has_only_labels_or_ws,
};
use crate::fsutil::{MAX_WORKSPACE_TEXT_FILE_BYTES, read_regular_file_bounded, safe_join};
use crate::tex_scan::{
    find_balanced_delim_end, is_escaped_by_backslashes, mask_tex_comments, parse_tex_cs,
};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

type TexSpanIncludes = (Vec<PathBuf>, Vec<(String, String)>, Vec<String>);

struct IndexedMacro {
    end: usize,
    def: TexMacroDef,
    dep_cs: Vec<String>,
}

enum TexTopItem {
    Include { start: usize, raw: String },
    Macro(IndexedMacro),
}

struct TexFileIndex {
    src: String,
    masked: String,
    labels: HashMap<String, Vec<(usize, usize)>>,
    envs: Vec<TexEnvSpan>,
    /// Index into `envs` for each non-`document` env, sorted by `start`.
    non_doc_envs: Vec<usize>,
    /// Exact `env.start -> env_idx` lookup for `proof` / `proof*` environments.
    proof_by_start: HashMap<usize, usize>,
    /// Referenced label -> `env_idx`s of `proof` / `proof*` environments whose optional header
    /// references that label, in document order.
    delayed_proofs_by_label: HashMap<String, Vec<usize>>,
    sections: Vec<TexSectionHeading>,
    doc_end: usize,
    top_items: Vec<TexTopItem>,
}

impl TexFileIndex {
    fn build(src: String) -> Self {
        let masked = mask_tex_comments(&src);
        let labels = collect_all_tex_labels(&masked);
        let envs = collect_tex_envs(&masked);
        let mut non_doc_envs = Vec::new();
        let mut proof_by_start = HashMap::new();
        let mut delayed_proofs_by_label: HashMap<String, Vec<usize>> = HashMap::new();
        let mut doc_end = src.len();
        let mut found_doc = false;

        for (idx, env) in envs.iter().enumerate() {
            if env.name == "document" {
                if !found_doc {
                    found_doc = true;
                    if let Some(pos) = masked[..env.end].rfind("\\end{document}") {
                        doc_end = pos;
                    }
                }
                continue;
            }
            non_doc_envs.push(idx);
            if env.name == "proof" || env.name == "proof*" {
                proof_by_start.entry(env.start).or_insert(idx);
                for lbl in collect_proof_header_ref_labels(&masked, env) {
                    delayed_proofs_by_label.entry(lbl).or_default().push(idx);
                }
            }
        }

        let sections = collect_tex_sections(&masked);
        let top_items = scan_tex_top_items(&src, &masked);

        Self {
            src,
            masked,
            labels,
            envs,
            non_doc_envs,
            proof_by_start,
            delayed_proofs_by_label,
            sections,
            doc_end,
            top_items,
        }
    }

    fn innermost_enclosing_env(&self, label_start: usize, label_end: usize) -> Option<&TexEnvSpan> {
        // `non_doc_envs` is sorted by `env.start`, so only entries with `env.start <= label_start`
        // can enclose `label_start..label_end`.
        let cutoff = self
            .non_doc_envs
            .partition_point(|&idx| self.envs[idx].start <= label_start);
        let mut best: Option<&TexEnvSpan> = None;
        for &idx in &self.non_doc_envs[..cutoff] {
            let e = &self.envs[idx];
            if label_end <= e.end && best.is_none_or(|b| (e.end - e.start) < (b.end - b.start)) {
                best = Some(e);
            }
        }
        best
    }
}

fn collect_all_tex_labels(masked: &str) -> HashMap<String, Vec<(usize, usize)>> {
    let bytes = masked.as_bytes();
    let mut map: HashMap<String, Vec<(usize, usize)>> = HashMap::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i] == b'\\'
            && !is_escaped_by_backslashes(bytes, i)
            && let Some((cs, after_cs)) = parse_tex_cs(masked, i)
        {
            if cs == "\\label" {
                let j = skip_ws(bytes, after_cs);
                if let Some(close_excl) = find_balanced_delim_end(bytes, j, b'{', b'}') {
                    let lbl = masked[j + 1..close_excl - 1].trim();
                    map.entry(lbl.to_string())
                        .or_default()
                        .push((i, close_excl));
                    i = close_excl;
                    continue;
                }
            }
            i = after_cs;
            continue;
        }
        i += 1;
    }
    map
}

fn collect_proof_header_ref_labels(masked: &str, span: &TexEnvSpan) -> BTreeSet<String> {
    let mut labels = BTreeSet::new();
    let bytes = masked.as_bytes();
    let j = skip_ws(bytes, span.inner_start);
    if j >= span.end || bytes[j] != b'[' {
        return labels;
    }
    let Some(opt_end) = find_balanced_delim_end(bytes, j, b'[', b']') else {
        return labels;
    };
    let header = &masked[j + 1..opt_end - 1];
    let hbytes = header.as_bytes();
    let mut i = 0usize;
    while i < hbytes.len() {
        if hbytes[i] == b'\\'
            && !is_escaped_by_backslashes(hbytes, i)
            && let Some((cs, after_cs)) = parse_tex_cs(header, i)
        {
            if matches!(
                cs,
                "\\ref" | "\\eqref" | "\\cref" | "\\Cref" | "\\autoref" | "\\nameref" | "\\pageref"
            ) {
                let k = skip_ws(hbytes, after_cs);
                if let Some(close_excl) = find_balanced_delim_end(hbytes, k, b'{', b'}') {
                    let inner = header[k + 1..close_excl - 1].trim();
                    for part in inner.split(',') {
                        let t = part.trim();
                        if !t.is_empty() {
                            labels.insert(t.to_string());
                        }
                    }
                    i = close_excl;
                    continue;
                }
            } else if cs == "\\hyperref" {
                let k = skip_ws(hbytes, after_cs);
                if let Some(close_excl) = find_balanced_delim_end(hbytes, k, b'[', b']') {
                    let t = header[k + 1..close_excl - 1].trim();
                    if !t.is_empty() {
                        labels.insert(t.to_string());
                    }
                    i = close_excl;
                    continue;
                }
            }
            i = after_cs;
            continue;
        }
        i += 1;
    }
    labels
}

fn scan_tex_top_items(src: &str, masked: &str) -> Vec<TexTopItem> {
    let bytes = masked.as_bytes();
    let limit = bytes.len();
    let mut items = Vec::new();
    let mut i = 0usize;
    while i < limit {
        if bytes[i] == b'\\' && !is_escaped_by_backslashes(bytes, i) {
            let Some((cs, after_cs)) = parse_tex_cs(masked, i) else {
                i += 1;
                continue;
            };
            if matches!(cs, "\\input" | "\\include") {
                let j = skip_ws(bytes, after_cs);
                let (inc_raw, next_i) = if j < limit && bytes[j] == b'{' {
                    if let Some(close_excl) = find_balanced_delim_end(bytes, j, b'{', b'}') {
                        (Some(masked[j + 1..close_excl - 1].trim()), close_excl)
                    } else {
                        (None, after_cs)
                    }
                } else {
                    let mut k = j;
                    while k < limit && !bytes[k].is_ascii_whitespace() {
                        k += 1;
                    }
                    let tok = masked[j..k].trim();
                    (if tok.is_empty() { None } else { Some(tok) }, k)
                };
                if let Some(raw) = inc_raw {
                    items.push(TexTopItem::Include {
                        start: i,
                        raw: raw.to_string(),
                    });
                }
                i = next_i;
                continue;
            }
            if let Some((def, end_pos)) =
                parse_single_tex_macro_def(src, masked, i, cs, after_cs, limit)
            {
                let dep_cs = scan_tex_control_sequences(&def.body_for_deps);
                items.push(TexTopItem::Macro(IndexedMacro {
                    end: end_pos,
                    def,
                    dep_cs,
                }));
                i = end_pos;
                continue;
            }
            i = after_cs;
            continue;
        }
        i += 1;
    }
    items
}

/// Per-evaluation cache of parsed physical `.tex` files so resolving `N` cards pointing to
/// `notes/paper.tex#label_1..N` parses `paper.tex` and its `\input`s once instead of `N` times.
#[derive(Default)]
pub struct ProofFileCache {
    tex_indices: HashMap<PathBuf, Arc<TexFileIndex>>,
    include_paths: HashMap<(PathBuf, String), Option<PathBuf>>,
}

#[derive(Clone, Copy)]
struct TexIncludeEnv<'a> {
    thread_dir: Option<&'a Path>,
    include_reader: Option<&'a super::TexIncludeReader<'a>>,
}

impl ProofFileCache {
    fn get_or_load_tex(&mut self, file_path: &Path) -> Result<Arc<TexFileIndex>, String> {
        if let Some(idx) = self.tex_indices.get(file_path) {
            return Ok(Arc::clone(idx));
        }
        let bytes = read_regular_file_bounded(file_path, MAX_WORKSPACE_TEXT_FILE_BYTES)
            .map_err(|e| e.to_string())?;
        let content = String::from_utf8(bytes).map_err(|e| e.to_string())?;
        let idx = Arc::new(TexFileIndex::build(content));
        self.tex_indices
            .insert(file_path.to_path_buf(), Arc::clone(&idx));
        Ok(idx)
    }

    fn resolve_include_index(
        &mut self,
        current_file: &Path,
        env: TexIncludeEnv<'_>,
        inc_raw: &str,
    ) -> Option<(PathBuf, Arc<TexFileIndex>)> {
        let key = (current_file.to_path_buf(), inc_raw.to_string());
        if let Some(cached_path) = self.include_paths.get(&key) {
            let p = cached_path.as_ref()?.clone();
            if let Some(idx) = self.tex_indices.get(&p) {
                return Some((p, Arc::clone(idx)));
            }
            if env.include_reader.is_none() {
                let idx = self.get_or_load_tex(&p).ok()?;
                return Some((p, idx));
            }
            return None;
        }
        if let Some((inc_path, inc_src)) =
            load_tex_include(current_file, env.thread_dir, env.include_reader, inc_raw)
        {
            let idx = Arc::clone(
                self.tex_indices
                    .entry(inc_path.clone())
                    .or_insert_with(|| Arc::new(TexFileIndex::build(inc_src))),
            );
            self.include_paths.insert(key, Some(inc_path.clone()));
            Some((inc_path, idx))
        } else {
            self.include_paths.insert(key, None);
            None
        }
    }

    fn collect_macros_cached(
        &mut self,
        idx: &Arc<TexFileIndex>,
        limit: usize,
        current_file: &Path,
        env: TexIncludeEnv<'_>,
        depth: usize,
        state: &mut (BTreeSet<PathBuf>, Vec<(Arc<TexFileIndex>, usize)>),
    ) -> Result<(), ProofFileError> {
        for (item_i, item) in idx.top_items.iter().enumerate() {
            match item {
                TexTopItem::Include { start, raw } => {
                    if *start >= limit {
                        continue;
                    }
                    if let Some((inc_path, inc_idx)) =
                        self.resolve_include_index(current_file, env, raw)
                        && state.0.insert(inc_path.clone())
                    {
                        if depth >= MAX_PROOF_INCLUDE_DEPTH
                            || state.0.len() > MAX_PROOF_INCLUDED_FILES
                        {
                            return Err(ProofFileError::InvalidPath(format!(
                                "TeX proof_file include depth/file limit exceeded while resolving `{raw}`"
                            )));
                        }
                        let inc_limit = inc_idx.masked.len();
                        self.collect_macros_cached(
                            &inc_idx,
                            inc_limit,
                            &inc_path,
                            env,
                            depth + 1,
                            state,
                        )?;
                    }
                }
                TexTopItem::Macro(m) => {
                    if m.end <= limit {
                        state.1.push((Arc::clone(idx), item_i));
                    }
                }
            }
        }
        Ok(())
    }

    fn collect_span_includes_bfs(
        &mut self,
        seeds: Vec<(PathBuf, String)>,
        root_file: &Path,
        env: TexIncludeEnv<'_>,
    ) -> Result<TexSpanIncludes, ProofFileError> {
        let mut visited: BTreeSet<PathBuf> = BTreeSet::new();
        visited.insert(root_file.to_path_buf());
        let mut bodies: BTreeMap<String, (String, String)> = BTreeMap::new();
        let mut queue: VecDeque<(PathBuf, String, usize)> = VecDeque::new();
        for (cur_file, raw) in seeds {
            queue.push_back((cur_file, raw, 1));
        }
        while let Some((cur_file, raw, depth)) = queue.pop_front() {
            let Some((inc_path, inc_idx)) = self.resolve_include_index(&cur_file, env, &raw) else {
                continue;
            };
            if !visited.insert(inc_path.clone()) {
                continue;
            }
            if depth > MAX_PROOF_INCLUDE_DEPTH || visited.len() > MAX_PROOF_INCLUDED_FILES {
                return Err(ProofFileError::InvalidPath(format!(
                    "TeX proof_file include depth/file limit exceeded while resolving `{raw}`"
                )));
            }
            let disp = format_include_display_key(&inc_path, env.thread_dir);
            for item in &inc_idx.top_items {
                if let TexTopItem::Include { raw: next_raw, .. } = item {
                    queue.push_back((inc_path.clone(), next_raw.clone(), depth + 1));
                }
            }
            bodies.insert(disp, (inc_idx.src.clone(), inc_idx.masked.clone()));
        }
        let paths = visited.into_iter().filter(|p| p != root_file).collect();
        let mut raw_bodies = Vec::with_capacity(bodies.len());
        let mut masked_bodies = Vec::with_capacity(bodies.len());
        for (k, (src, masked)) in bodies {
            raw_bodies.push((k, src));
            masked_bodies.push(masked);
        }
        Ok((paths, raw_bodies, masked_bodies))
    }

    pub(crate) fn collect_whole_tex_includes(
        &mut self,
        file_path: &Path,
        content: &str,
        thread_dir: Option<&Path>,
        include_reader: Option<&super::TexIncludeReader<'_>>,
    ) -> Result<super::CollectedIncludes, ProofFileError> {
        let idx = Arc::clone(
            self.tex_indices
                .entry(file_path.to_path_buf())
                .or_insert_with(|| Arc::new(TexFileIndex::build(content.to_string()))),
        );
        let seeds: Vec<(PathBuf, String)> = idx
            .top_items
            .iter()
            .filter_map(|item| match item {
                TexTopItem::Include { raw, .. } => Some((file_path.to_path_buf(), raw.clone())),
                TexTopItem::Macro(_) => None,
            })
            .collect();
        if seeds.is_empty() {
            return Ok((Vec::new(), Vec::new()));
        }
        let (paths, bodies, _) = self.collect_span_includes_bfs(
            seeds,
            file_path,
            TexIncludeEnv {
                thread_dir,
                include_reader,
            },
        )?;
        Ok((paths, bodies))
    }

    /// Resolve a `.tex#label` fragment from in-memory text (caching the parsed `TexFileIndex` by
    /// `file_path` across multiple siblings in the same git ref).
    pub fn resolve_tex_from_text(
        &mut self,
        path_str: &str,
        file_path: PathBuf,
        content: &str,
        fragment: &str,
        thread_dir: Option<&Path>,
        include_reader: Option<&super::TexIncludeReader<'_>>,
    ) -> Result<ResolvedProofFile, ProofFileError> {
        let idx = Arc::clone(
            self.tex_indices
                .entry(file_path.clone())
                .or_insert_with(|| Arc::new(TexFileIndex::build(content.to_string()))),
        );
        self.resolve_tex_indexed(
            &idx,
            path_str,
            file_path,
            fragment,
            TexIncludeEnv {
                thread_dir,
                include_reader,
            },
        )
    }

    /// Resolve a card's `proof_file` using cached `.tex` file indices when possible.
    pub fn resolve_proof_file(
        &mut self,
        thread_dir: &Path,
        raw: &str,
    ) -> Result<ResolvedProofFile, ProofFileError> {
        let parsed = split_proof_file_ref_checked(Some(thread_dir), raw)?;
        let Some(frag) = parsed.fragment.as_deref() else {
            return resolve_proof_file(thread_dir, raw);
        };
        let is_tex = Path::new(&parsed.path_str)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("tex"));
        if !is_tex {
            return resolve_proof_file(thread_dir, raw);
        }

        let file_path = safe_join(thread_dir, &parsed.path_str)
            .map_err(|e| ProofFileError::InvalidPath(format!("invalid proof_file `{raw}`: {e}")))?;
        if !file_path.is_file() {
            return Err(ProofFileError::MissingFile(parsed.path_str));
        }
        let idx = self.get_or_load_tex(&file_path).map_err(|e| {
            ProofFileError::InvalidPath(format!("cannot read proof_file `{raw}`: {e}"))
        })?;
        self.resolve_tex_indexed(
            &idx,
            &parsed.path_str,
            file_path,
            frag,
            TexIncludeEnv {
                thread_dir: Some(thread_dir),
                include_reader: None,
            },
        )
    }

    fn resolve_tex_indexed(
        &mut self,
        idx: &Arc<TexFileIndex>,
        path_str: &str,
        file_path: PathBuf,
        frag: &str,
        env: TexIncludeEnv<'_>,
    ) -> Result<ResolvedProofFile, ProofFileError> {
        let Some(label_hits) = idx.labels.get(frag) else {
            return Err(ProofFileError::MissingLabel {
                path: path_str.to_string(),
                label: frag.to_string(),
            });
        };
        if label_hits.len() > 1 {
            return Err(ProofFileError::AmbiguousLabel {
                path: path_str.to_string(),
                label: frag.to_string(),
                count: label_hits.len(),
            });
        }
        let (label_start, label_end) = label_hits[0];
        let masked = idx.masked.as_str();
        let src = idx.src.as_str();

        let (target_start, target_end, proof_span_opt) =
            if let Some(env) = idx.innermost_enclosing_env(label_start, label_end) {
                let proof_span = if env.name != "proof" && env.name != "proof*" {
                    let after_ws = skip_ws(masked.as_bytes(), env.end);
                    if let Some(&p_idx) = idx.proof_by_start.get(&after_ws) {
                        Some(idx.envs[p_idx].clone())
                    } else {
                        idx.delayed_proofs_by_label.get(frag).and_then(|indices| {
                            indices
                                .iter()
                                .map(|&i| &idx.envs[i])
                                .find(|e| e.start >= env.end)
                                .cloned()
                        })
                    }
                } else {
                    None
                };
                (env.start, env.end, proof_span)
            } else {
                let bound_end = if label_start < idx.doc_end {
                    idx.doc_end
                } else {
                    src.len()
                };
                if let Some(sec) = idx
                    .sections
                    .iter()
                    .rev()
                    .find(|s| s.end <= label_start)
                    .filter(|s| tex_between_has_only_labels_or_ws(masked, s.end, label_start))
                {
                    let next_sec_start = idx
                        .sections
                        .iter()
                        .find(|s| s.start > sec.end && s.level <= sec.level)
                        .map(|s| s.start)
                        .unwrap_or(bound_end);
                    let limit = next_sec_start.min(bound_end).max(sec.end);
                    let appendix_pos = if sec.level <= 2 {
                        masked[sec.end..limit]
                            .find("\\appendix")
                            .map(|rel| sec.end + rel)
                    } else {
                        None
                    };
                    let end = limit.min(appendix_pos.unwrap_or(limit)).max(sec.start);
                    (sec.start, end, None)
                } else {
                    let para_start = masked[..label_start]
                        .rfind("\n\n")
                        .map(|p| p + 2)
                        .unwrap_or(0);
                    let search_end = bound_end.max(label_end);
                    let para_end = masked[label_end..search_end]
                        .find("\n\n")
                        .map(|rel| label_end + rel)
                        .unwrap_or(search_end);
                    (para_start, para_end.max(para_start), None)
                }
            };

        let target_body = src[target_start..target_end].trim().to_string();
        let target_masked = &masked[target_start..target_end];
        let proof_body = proof_span_opt
            .as_ref()
            .map(|ps| src[ps.start..ps.end].trim().to_string());
        let proof_masked = proof_span_opt.as_ref().map(|ps| &masked[ps.start..ps.end]);

        let macro_limit = proof_span_opt
            .as_ref()
            .map_or(target_start, |ps| ps.start.max(target_start));
        let mut visited = BTreeSet::new();
        visited.insert(file_path.clone());
        let mut macro_state = (visited, Vec::new());
        self.collect_macros_cached(idx, macro_limit, &file_path, env, 0, &mut macro_state)?;
        let (mut visited, macro_refs) = macro_state;

        let mut body_seeds: Vec<(PathBuf, String)> = Vec::new();
        for item in &idx.top_items {
            if let TexTopItem::Include { start, raw } = item {
                let in_target = *start >= target_start && *start < target_end;
                let in_proof = proof_span_opt
                    .as_ref()
                    .is_some_and(|ps| *start >= ps.start && *start < ps.end);
                if in_target || in_proof {
                    body_seeds.push((file_path.clone(), raw.clone()));
                }
            }
        }
        let (body_inc_paths, included_bodies, body_masked) = if !body_seeds.is_empty()
            && (env.include_reader.is_some() || env.thread_dir.is_some())
        {
            self.collect_span_includes_bfs(body_seeds, &file_path, env)?
        } else {
            (Vec::new(), Vec::new(), Vec::new())
        };
        let preamble_macros = filter_transitive_indexed_macros(
            &macro_refs,
            target_masked,
            proof_masked,
            &body_masked,
        );
        for p in body_inc_paths {
            visited.insert(p);
        }
        let included_paths: Vec<PathBuf> =
            visited.into_iter().filter(|p| p != &file_path).collect();

        Ok(ResolvedProofFile {
            path_str: path_str.to_string(),
            fragment: Some(frag.to_string()),
            preamble_macros,
            target_body,
            proof_body,
            included_paths,
            included_bodies,
        })
    }
}

fn filter_transitive_indexed_macros(
    defs: &[(Arc<TexFileIndex>, usize)],
    target_masked: &str,
    proof_masked: Option<&str>,
    extra_masked: &[String],
) -> String {
    if defs.is_empty() {
        return String::new();
    }
    let macro_at = |pos: usize| -> &IndexedMacro {
        let (ref idx, item_i) = defs[pos];
        match &idx.top_items[item_i] {
            TexTopItem::Macro(m) => m,
            TexTopItem::Include { .. } => unreachable!(),
        }
    };
    let mut by_name: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for pos in 0..defs.len() {
        by_name
            .entry(macro_at(pos).def.name.as_str())
            .or_default()
            .push(pos);
    }
    let mut worklist: VecDeque<String> = VecDeque::new();
    let mut expanded: BTreeSet<String> = BTreeSet::new();
    let mut needed: BTreeSet<usize> = BTreeSet::new();

    for cs in scan_tex_control_sequences(target_masked) {
        worklist.push_back(cs);
    }
    if let Some(pm) = proof_masked {
        for cs in scan_tex_control_sequences(pm) {
            worklist.push_back(cs);
        }
    }
    for em in extra_masked {
        for cs in scan_tex_control_sequences(em) {
            worklist.push_back(cs);
        }
    }

    while let Some(cs) = worklist.pop_front() {
        if !expanded.insert(cs.clone()) {
            continue;
        }
        if let Some(indices) = by_name.get(cs.as_str()) {
            for &pos in indices {
                if needed.insert(pos) {
                    for dep_cs in &macro_at(pos).dep_cs {
                        if !expanded.contains(dep_cs) {
                            worklist.push_back(dep_cs.clone());
                        }
                    }
                }
            }
        }
    }

    needed
        .into_iter()
        .map(|pos| macro_at(pos).def.raw_def.as_str())
        .collect::<Vec<_>>()
        .join("\n")
}
