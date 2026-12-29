//! Pure scoped conventions evaluator (`L2`: depends only on `model` and `fsutil`).
//!
//! Resolves effective `standing_assumptions`, `[defaults]`, and `[symbols]` across workspace root,
//! thread, source, and excerpt scopes; hashes non-empty ambient scope into `autocrank-interface-v1`
//! with zero bytes emitted when absent; and computes asymmetric cross-scope convention conflicts
//! for blind referees, fidelity audits, proving prompts, and context views.

use crate::fsutil::{canonicalize_text, is_valid_default_key};
use crate::model::{Convention, ConventionsFile, ExcerptFrontmatter, LibrarySource};
use crate::tex_scan::{
    collect_tex_control_sequences, detect_tex_macro_arity, strip_tex_comment_line,
    strip_typst_comments_and_raw,
};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

/// One curated cross-field `[defaults]` axis.
#[derive(Debug, Clone, Copy)]
pub struct CoreDefaultAxis {
    pub key: &'static str,
    pub values: &'static [&'static str],
    pub summary: &'static str,
}

/// Curated standard `[defaults]` keys with canonical `snake_case` values.
/// Any namespaced `<domain>.<key>` is also accepted without warnings.
pub const CORE_DEFAULT_AXES: &[CoreDefaultAxis] = &[
    CoreDefaultAxis {
        key: "frobenius",
        values: &["geometric", "arithmetic"],
        summary: "Local/global class field theory and l-adic Frobenius orientation",
    },
    CoreDefaultAxis {
        key: "grading",
        values: &["cohomological", "homological"],
        summary: "Complex differential degree and shift [1] direction",
    },
    CoreDefaultAxis {
        key: "derived_functors",
        values: &["implicit", "explicit"],
        summary: "Whether pushforward/pullback/tensor denote derived functors unless stated",
    },
    CoreDefaultAxis {
        key: "compact",
        values: &["quasi_compact_hausdorff", "quasi_compact"],
        summary: "Whether compact includes Hausdorff",
    },
    CoreDefaultAxis {
        key: "ring",
        values: &[
            "commutative_unital",
            "commutative_noetherian",
            "noncommutative_unital",
            "rng",
        ],
        summary: "Standing ring assumptions unless qualified",
    },
    CoreDefaultAxis {
        key: "variety",
        values: &["geometrically_integral", "reduced", "integral"],
        summary: "Standing hypotheses on algebraic varieties",
    },
    CoreDefaultAxis {
        key: "reductive",
        values: &["connected", "possibly_disconnected"],
        summary: "Whether reductive groups are assumed connected",
    },
    CoreDefaultAxis {
        key: "parabolic_induction",
        values: &["normalized", "unnormalized"],
        summary: "Whether parabolic induction includes the delta_P^{1/2} twist",
    },
    CoreDefaultAxis {
        key: "natural_numbers",
        values: &["from_0", "from_1"],
        summary: "Whether N includes 0",
    },
    CoreDefaultAxis {
        key: "positive",
        values: &["strict", "nonnegative"],
        summary: "Whether positive means > 0 or >= 0",
    },
    CoreDefaultAxis {
        key: "action_side",
        values: &["left", "right"],
        summary: "Default group or module action side",
    },
    CoreDefaultAxis {
        key: "perverse_shift",
        values: &["bbd", "pure_weight_0"],
        summary: "Constant perverse sheaf normalization on smooth varieties",
    },
    CoreDefaultAxis {
        key: "cone_sign",
        values: &["verdier", "kashiwara_schapira"],
        summary: "Exact triangle rotation and shift sign convention",
    },
    CoreDefaultAxis {
        key: "cyclotomic_ht_weight",
        values: &["+1", "-1"],
        summary: "Hodge-Tate weight of Q_p(1)",
    },
];

/// Resolved ambient scope (standing assumptions + discrete defaults) for a thread, source, or excerpt.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct EffectiveAmbientScope {
    pub standing_assumptions: Option<String>,
    pub defaults: BTreeMap<String, String>,
}

impl EffectiveAmbientScope {
    pub fn is_empty(&self) -> bool {
        self.standing_assumptions
            .as_deref()
            .is_none_or(|s| s.trim().is_empty())
            && self.defaults.is_empty()
    }
}

/// A concrete cross-scope contradiction on a `[defaults]` key `key`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScopeDefaultConflict {
    pub key: String,
    pub left_scope: String,
    pub left_value: String,
    pub right_scope: String,
    pub right_value: String,
}

/// Normalize a `[defaults]` key or value for canonical hashing and conflict comparison.
pub fn normalize_default_token(raw: &str) -> String {
    raw.trim().to_ascii_lowercase()
}

fn clean_opt_text(opt: Option<&str>) -> Option<String> {
    opt.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
}

fn normalize_defaults_map(raw: &BTreeMap<String, String>) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for (k, v) in raw {
        let kn = normalize_default_token(k);
        let vn = normalize_default_token(v);
        if !kn.is_empty() && !vn.is_empty() {
            out.insert(kn, vn);
        }
    }
    out
}

/// Resolve workspace-root + optional thread `conventions.toml` into one canonical ambient scope.
/// `standing_assumptions` appends thread text after root text by default unless
/// `thread.replace_root_assumptions == true`. Thread `[defaults]` keys shadow root keys.
pub fn resolve_thread_ambient_scope(
    root: &ConventionsFile,
    thread: Option<&ConventionsFile>,
) -> EffectiveAmbientScope {
    let root_assump = clean_opt_text(root.standing_assumptions.as_deref());
    let thread_assump = thread.and_then(|t| clean_opt_text(t.standing_assumptions.as_deref()));
    let replace = thread.is_some_and(|t| t.replace_root_assumptions);

    let standing_assumptions = match (root_assump, thread_assump, replace) {
        (_, Some(t), true) => Some(t),
        (_, None, true) => None,
        (Some(r), Some(t), false) => Some(format!("{r}\n\n{t}")),
        (Some(r), None, false) => Some(r),
        (None, Some(t), false) => Some(t),
        (None, None, false) => None,
    };

    let mut defaults = normalize_defaults_map(&root.defaults);
    if let Some(t) = thread {
        for (k, v) in normalize_defaults_map(&t.defaults) {
            defaults.insert(k, v);
        }
    }

    EffectiveAmbientScope {
        standing_assumptions,
        defaults,
    }
}

/// Resolve base ambient scope declared on a `LibrarySource` in `library/index.toml`.
pub fn resolve_source_ambient_scope(source: &LibrarySource) -> EffectiveAmbientScope {
    EffectiveAmbientScope {
        standing_assumptions: clean_opt_text(source.standing_assumptions.as_deref()),
        defaults: normalize_defaults_map(&source.defaults),
    }
}

/// Resolve effective ambient scope for an excerpt by merging its parent `LibrarySource` (if any)
/// with any inline `standing_assumptions` / `[defaults]` declared on `ExcerptFrontmatter`.
pub fn resolve_excerpt_ambient_scope(
    source: Option<&LibrarySource>,
    excerpt: &ExcerptFrontmatter,
) -> EffectiveAmbientScope {
    let base = source.map(resolve_source_ambient_scope).unwrap_or_default();
    let ex_assump = clean_opt_text(excerpt.standing_assumptions.as_deref());
    let standing_assumptions = match (base.standing_assumptions, ex_assump) {
        (Some(b), Some(e)) => Some(format!("{b}\n\n{e}")),
        (Some(b), None) => Some(b),
        (None, Some(e)) => Some(e),
        (None, None) => None,
    };
    let mut defaults = base.defaults;
    for (k, v) in normalize_defaults_map(&excerpt.defaults) {
        defaults.insert(k, v);
    }
    EffectiveAmbientScope {
        standing_assumptions,
        defaults,
    }
}

/// Hash a non-empty `EffectiveAmbientScope` into `hasher` using strictly-tagged sections
/// (`SCOPE_ASSUMPTIONS:` and sorted `SCOPE_DEFAULT:<k>=<v>`). Emits zero bytes when empty
/// so existing workspaces without ambient conventions retain identical hashes.
/// Retained unframed for `compute_hash_v1` and `library::excerpt_verify_hash_parts` compatibility.
pub fn hash_ambient_scope_into(
    scope: &EffectiveAmbientScope,
    tag_prefix: &str,
    hasher: &mut Sha256,
) {
    if let Some(ref assump) = scope.standing_assumptions {
        let canon = canonicalize_text(assump);
        if !canon.is_empty() {
            hasher.update(b"\n");
            hasher.update(tag_prefix.as_bytes());
            hasher.update(b"SCOPE_ASSUMPTIONS:\n");
            hasher.update(canon.as_bytes());
        }
    }
    for (k, v) in &scope.defaults {
        hasher.update(b"\n");
        hasher.update(tag_prefix.as_bytes());
        hasher.update(b"SCOPE_DEFAULT:");
        hasher.update(k.as_bytes());
        hasher.update(b"=");
        hasher.update(v.as_bytes());
    }
}

/// Length-prefixed (`u64`-LE) ambient scope hash for `autocrank-interface-v1` and
/// `autocrank-merkle-v2`. Emits zero bytes when `scope` is empty.
pub fn hash_ambient_scope_framed_into(
    scope: &EffectiveAmbientScope,
    tag_prefix: &str,
    hasher: &mut Sha256,
) {
    let feed_lp = |h: &mut Sha256, bytes: &[u8]| {
        h.update((bytes.len() as u64).to_le_bytes());
        h.update(bytes);
    };
    if let Some(ref assump) = scope.standing_assumptions {
        let canon = canonicalize_text(assump);
        if !canon.is_empty() {
            let tag = format!("{tag_prefix}SCOPE_ASSUMPTIONS");
            feed_lp(hasher, tag.as_bytes());
            feed_lp(hasher, canon.as_bytes());
        }
    }
    for (k, v) in &scope.defaults {
        let tag = format!("{tag_prefix}SCOPE_DEFAULT");
        feed_lp(hasher, tag.as_bytes());
        feed_lp(hasher, k.as_bytes());
        feed_lp(hasher, v.as_bytes());
    }
}

/// Asymmetric 3-tier conflict detection:
/// 1. `target[k] = Some(a)` vs `cited[k] = Some(b)` with `a != b`
/// 2. Two distinct cited scopes `cited_i[k] = Some(a)` vs `cited_j[k] = Some(b)` with `a != b`
///
/// Never flags one-sided unset keys (`Some` vs `None`).
pub fn detect_scope_default_conflicts(
    target_label: &str,
    target: &EffectiveAmbientScope,
    cited_scopes: &[(String, EffectiveAmbientScope)],
) -> Vec<ScopeDefaultConflict> {
    let mut out = Vec::new();
    // 1. Target vs each cited scope
    for (cited_label, cited) in cited_scopes {
        for (k, tv) in &target.defaults {
            if let Some(cv) = cited.defaults.get(k)
                && tv != cv
            {
                out.push(ScopeDefaultConflict {
                    key: k.clone(),
                    left_scope: target_label.to_string(),
                    left_value: tv.clone(),
                    right_scope: cited_label.clone(),
                    right_value: cv.clone(),
                });
            }
        }
    }
    // 2. Cited vs cited (deduplicated pairwise)
    for i in 0..cited_scopes.len() {
        for j in (i + 1)..cited_scopes.len() {
            let (l_lbl, l_sc) = &cited_scopes[i];
            let (r_lbl, r_sc) = &cited_scopes[j];
            for (k, lv) in &l_sc.defaults {
                if let Some(rv) = r_sc.defaults.get(k)
                    && lv != rv
                {
                    out.push(ScopeDefaultConflict {
                        key: k.clone(),
                        left_scope: l_lbl.clone(),
                        left_value: lv.clone(),
                        right_scope: r_lbl.clone(),
                        right_value: rv.clone(),
                    });
                }
            }
        }
    }
    out
}

/// Look up a curated core `[defaults]` axis by normalized key.
pub fn find_core_default_axis(key: &str) -> Option<&'static CoreDefaultAxis> {
    let norm = normalize_default_token(key);
    CORE_DEFAULT_AXES.iter().find(|a| a.key == norm)
}

fn edit_distance_leq_2(a: &str, b: &str) -> bool {
    let ab: Vec<char> = a.chars().collect();
    let bb: Vec<char> = b.chars().collect();
    if ab.len().abs_diff(bb.len()) > 2 {
        return false;
    }
    let mut prev: Vec<usize> = (0..=bb.len()).collect();
    let mut cur = vec![0usize; bb.len() + 1];
    for (i, &ac) in ab.iter().enumerate() {
        cur[0] = i + 1;
        for (j, &bc) in bb.iter().enumerate() {
            let cost = usize::from(ac != bc);
            cur[j + 1] = (prev[j + 1] + 1).min(cur[j] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut cur);
    }
    prev[bb.len()] <= 2
}

/// Suggest the closest curated `[defaults]` key when a user/agent typos a bare key.
pub fn suggest_core_default_key(key: &str) -> Option<&'static str> {
    let norm = normalize_default_token(key);
    if norm.contains('.') {
        return None;
    }
    CORE_DEFAULT_AXES
        .iter()
        .find(|a| {
            a.key.starts_with(&norm) || norm.starts_with(a.key) || edit_distance_leq_2(&norm, a.key)
        })
        .map(|a| a.key)
}

/// Validate a `[defaults]` key/value pair for CLI mutations (`--custom` permits non-core keys/values).
pub fn validate_default_assignment(
    raw_key: &str,
    raw_value: &str,
    allow_custom: bool,
) -> Result<(String, String), String> {
    let key = normalize_default_token(raw_key);
    let val = normalize_default_token(raw_value);
    if !is_valid_default_key(&key) {
        return Err(format!(
            "invalid `[defaults]` key `{raw_key}` (use `snake_case` or `<domain>.<key>`)"
        ));
    }
    if val.is_empty() || val.len() > 64 || val.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err(format!(
            "invalid `[defaults]` value `{raw_value}` for `{key}` (must be a short token without whitespace)"
        ));
    }
    if let Some(axis) = find_core_default_axis(&key) {
        if !axis.values.contains(&val.as_str()) && !allow_custom {
            return Err(format!(
                "unknown value `{val}` for standard `[defaults]` key `{key}` (expected one of: {}; pass `--custom` to override)",
                axis.values.join(", ")
            ));
        }
    } else if !key.contains('.') && !allow_custom {
        let hint = suggest_core_default_key(&key)
            .map(|s| format!(" (did you mean `{s}`?)"))
            .unwrap_or_default();
        return Err(format!(
            "unknown bare `[defaults]` key `{key}`{hint}; use a namespaced `<domain>.<key>` or pass `--custom` (run `autocrank convention vocab` for standard keys)"
        ));
    }
    Ok((key, val))
}

/// Parse multiline `key = value` `[defaults]` text from web forms/editors, ignoring blank lines
/// and `#` comments while validating every assignment via [`validate_default_assignment`].
pub fn parse_defaults_lines(raw: &str) -> Result<BTreeMap<String, String>, String> {
    let mut out = BTreeMap::new();
    for (idx, raw_line) in raw.replace("\r\n", "\n").lines().enumerate() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            return Err(format!(
                "Line {} in defaults must be `key = value`",
                idx + 1
            ));
        };
        let kt = k.trim();
        let vt = v.trim().trim_matches('"');
        validate_default_assignment(kt, vt, true).map_err(|e| format!("Line {}: {e}", idx + 1))?;
        out.insert(kt.to_string(), vt.to_string());
    }
    Ok(out)
}

/// Non-blocking lint warnings for a `[defaults]` map in `autocrank check`.
pub fn lint_defaults_map(scope_label: &str, defaults: &BTreeMap<String, String>) -> Vec<String> {
    let mut warnings = Vec::new();
    for (raw_k, raw_v) in defaults {
        let k = normalize_default_token(raw_k);
        let v = normalize_default_token(raw_v);
        if !is_valid_default_key(&k) {
            warnings.push(format!(
                "{scope_label}: invalid `[defaults]` key `{raw_k}` (expected `snake_case` or `<domain>.<key>`)"
            ));
            continue;
        }
        if v.is_empty() {
            warnings.push(format!(
                "{scope_label}: `[defaults].{k}` has an empty value"
            ));
            continue;
        }
        if let Some(axis) = find_core_default_axis(&k) {
            if !axis.values.contains(&v.as_str()) {
                warnings.push(format!(
                    "{scope_label}: `[defaults].{k} = \"{v}\"` is outside standard values ({})",
                    axis.values.join(", ")
                ));
            }
        } else if !k.contains('.')
            && let Some(sug) = suggest_core_default_key(&k)
        {
            warnings.push(format!(
                "{scope_label}: unrecognized bare `[defaults]` key `{k}` (did you mean `{sug}`?)"
            ));
        }
    }
    warnings
}

/// Validate `expanded_tex` / `expanded_typst` invariants on a single convention entry:
/// - `expanded_tex` requires a base TeX macro (`tex` or `katex_macro`) and identical `#1..#9` arity.
/// - `expanded_typst` requires a base `typst` binding.
pub fn validate_expanded_fields(key: &str, cv: &Convention) -> Result<(), String> {
    if let Some(exp_tex) = cv.normalized_expanded_tex() {
        let Some((cmd, base_tex)) = cv.effective_tex_macro(key) else {
            return Err(format!(
                "convention `{key}` sets `expanded_tex` without a base TeX macro (`tex` or `katex_macro`)"
            ));
        };
        let base_arity = detect_tex_macro_arity(&base_tex);
        let exp_arity = detect_tex_macro_arity(exp_tex);
        if base_arity != exp_arity {
            return Err(format!(
                "convention `{key}` (`{cmd}`) has arity mismatch: `tex` takes {base_arity} arg(s) but `expanded_tex` takes {exp_arity} arg(s)"
            ));
        }
    }
    if cv
        .expanded_typst
        .as_deref()
        .map(str::trim)
        .is_some_and(|s| !s.is_empty())
        && cv.effective_typst_macro(key).is_none()
    {
        return Err(format!(
            "convention `{key}` sets `expanded_typst` without a base `typst` binding"
        ));
    }
    Ok(())
}

/// Index effective conventions by their TeX control sequence (`"\\cmd" -> "key"`).
pub fn build_tex_cmd_index<'a>(
    effective: impl IntoIterator<Item = (&'a str, &'a Convention)>,
) -> BTreeMap<String, String> {
    let mut index = BTreeMap::new();
    for (key, cv) in effective {
        if let Some((cmd, _)) = cv.effective_tex_macro(key) {
            index.insert(cmd, key.to_string());
        }
    }
    index
}

fn direct_referenced_keys(
    cv: &Convention,
    key: &str,
    prefer_expanded: bool,
    cmd_index: &BTreeMap<String, String>,
) -> BTreeSet<String> {
    let body = if prefer_expanded {
        cv.normalized_expanded_tex()
            .map(str::to_string)
            .or_else(|| cv.effective_tex_macro(key).map(|(_, exp)| exp))
    } else {
        cv.effective_tex_macro(key).map(|(_, exp)| exp)
    };
    let mut out = BTreeSet::new();
    let Some(text) = body else {
        return out;
    };
    let mut cmds = BTreeSet::new();
    collect_tex_control_sequences(&text, &mut cmds);
    for cmd in cmds {
        if let Some(target_key) = cmd_index.get(&cmd) {
            out.insert(target_key.clone());
        }
    }
    out
}

/// Resolve the sorted transitive closure of convention keys referenced by `expanded_tex` chains
/// starting from `seed_keys` (excluding `seed_keys` themselves). Cycle-safe via visited set.
/// Only traverses out of a seed when that seed has non-empty `expanded_tex` (or when `traverse_tex`
/// is true for manuscript macro collection).
pub fn resolve_expanded_transitive_keys(
    seed_keys: &[String],
    effective: &BTreeMap<String, &Convention>,
    traverse_tex: bool,
) -> Vec<String> {
    let cmd_index = build_tex_cmd_index(effective.iter().map(|(k, v)| (k.as_str(), *v)));
    let seed_set: BTreeSet<&str> = seed_keys.iter().map(String::as_str).collect();
    let mut visited: BTreeSet<String> = seed_keys.iter().cloned().collect();
    let mut queue: VecDeque<String> = VecDeque::new();
    for sk in seed_keys {
        if let Some(cv) = effective.get(sk)
            && (traverse_tex || cv.normalized_expanded_tex().is_some())
        {
            queue.push_back(sk.clone());
        }
    }
    while let Some(cur) = queue.pop_front() {
        let Some(cv) = effective.get(&cur) else {
            continue;
        };
        let mut deps = direct_referenced_keys(cv, &cur, true, &cmd_index);
        if traverse_tex {
            deps.extend(direct_referenced_keys(cv, &cur, false, &cmd_index));
        }
        for dep in deps {
            if visited.insert(dep.clone()) {
                queue.push_back(dep);
            }
        }
    }
    visited
        .into_iter()
        .filter(|k| !seed_set.contains(k.as_str()))
        .collect()
}

fn collect_typst_ident_refs(
    exp: &str,
    self_name: &str,
    known_names: &BTreeMap<String, String>,
) -> BTreeSet<String> {
    let stripped = crate::tex_scan::mask_typst_comments(exp);
    let bytes = stripped.as_bytes();
    let mut refs = BTreeSet::new();
    let mut i = 0usize;
    while i < bytes.len() {
        if bytes[i].is_ascii_alphabetic() {
            let start = i;
            i += 1;
            while i < bytes.len()
                && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'-' || bytes[i] == b'_')
            {
                i += 1;
            }
            let tok = &stripped[start..i];
            if tok != self_name
                && let Some(target) = known_names.get(tok)
            {
                refs.insert(target.clone());
            }
        } else {
            i += 1;
        }
    }
    refs
}

fn find_graph_cycles_iterative(
    adj: &BTreeMap<String, Vec<String>>,
    seen_cycles: &mut BTreeSet<String>,
    cycles: &mut Vec<Vec<String>>,
) {
    let mut color: BTreeMap<&str, u8> = BTreeMap::new();
    let mut path: Vec<&str> = Vec::new();
    let mut path_pos: std::collections::HashMap<&str, usize> = std::collections::HashMap::new();
    let mut frames: Vec<(&str, usize)> = Vec::new();

    for start in adj.keys() {
        if color.get(start.as_str()).copied().unwrap_or(0) != 0 {
            continue;
        }
        color.insert(start.as_str(), 1);
        path_pos.insert(start.as_str(), path.len());
        path.push(start.as_str());
        frames.push((start.as_str(), 0));

        while let Some((node, next_idx)) = frames.last_mut() {
            let node_s = *node;
            let idx = *next_idx;
            if let Some(neighbors) = adj.get(node_s)
                && idx < neighbors.len()
            {
                *next_idx += 1;
                let next = neighbors[idx].as_str();
                match color.get(next).copied().unwrap_or(0) {
                    0 => {
                        color.insert(next, 1);
                        path_pos.insert(next, path.len());
                        path.push(next);
                        frames.push((next, 0));
                    }
                    1 => {
                        if let Some(&pos) = path_pos.get(next) {
                            let mut cyc: Vec<String> =
                                path[pos..].iter().map(|s| (*s).to_string()).collect();
                            cyc.push(next.to_string());
                            let sig = cyc.join("->");
                            if seen_cycles.insert(sig) {
                                cycles.push(cyc);
                            }
                        }
                    }
                    _ => {}
                }
            } else {
                frames.pop();
                path.pop();
                path_pos.remove(node_s);
                color.insert(node_s, 2);
            }
        }
    }
}

/// Detect cycles across effective TeX (`tex` and `expanded_tex`) and Typst (`typst` and
/// `expanded_typst`) macro expansion graphs. Returns deterministic cycle paths like `["a", "b", "a"]`.
pub fn detect_macro_cycles(effective: &BTreeMap<String, &Convention>) -> Vec<Vec<String>> {
    let cmd_index = build_tex_cmd_index(effective.iter().map(|(k, v)| (k.as_str(), *v)));
    let mut cycles: Vec<Vec<String>> = Vec::new();
    let mut seen_cycles: BTreeSet<String> = BTreeSet::new();

    // Check both the raw `tex` expansion graph and the `expanded_tex`-preferred graph so a cycle
    // in `tex` is never masked by a non-cyclic `expanded_tex` override.
    for prefer_expanded in [true, false] {
        let mut adj: BTreeMap<String, Vec<String>> = BTreeMap::new();
        for (key, cv) in effective {
            let deps = direct_referenced_keys(cv, key, prefer_expanded, &cmd_index);
            if !deps.is_empty() {
                adj.insert(key.clone(), deps.into_iter().collect());
            }
        }
        find_graph_cycles_iterative(&adj, &mut seen_cycles, &mut cycles);
    }

    // Also check Typst macro cycles across `typst` and `expanded_typst` bindings.
    let mut typst_name_to_key: BTreeMap<String, String> = BTreeMap::new();
    for (key, cv) in effective {
        if let Some((name, _)) = cv.effective_typst_macro(key) {
            typst_name_to_key.insert(name, key.clone());
        }
    }
    if !typst_name_to_key.is_empty() {
        for prefer_expanded in [true, false] {
            let mut adj: BTreeMap<String, Vec<String>> = BTreeMap::new();
            for (key, cv) in effective {
                let Some((name, base_exp)) = cv.effective_typst_macro(key) else {
                    continue;
                };
                let body = if prefer_expanded {
                    cv.expanded_typst
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                        .unwrap_or(base_exp.as_str())
                } else {
                    base_exp.as_str()
                };
                // Typst `#let` bindings are early-binding/non-recursive (`#let R = $bb(R)$` and
                // `#let Sht = op("Sht")` are valid), so exclude `self_name` while masking strings.
                let deps = collect_typst_ident_refs(body, &name, &typst_name_to_key);
                if !deps.is_empty() {
                    adj.insert(key.clone(), deps.into_iter().collect());
                }
            }
            find_graph_cycles_iterative(&adj, &mut seen_cycles, &mut cycles);
        }
    }

    cycles
}

pub const LAB_MACROS_TEX_FILENAME: &str = "_autocrank_macros.tex";
pub const LAB_MACROS_TYPST_FILENAME: &str = "_autocrank_macros.typ";

/// Return `true` when `filename` is a generated standalone Lab macro sidecar file.
pub fn is_generated_macros_sidecar(filename: &str) -> bool {
    filename.eq_ignore_ascii_case(LAB_MACROS_TEX_FILENAME)
        || filename.eq_ignore_ascii_case(LAB_MACROS_TYPST_FILENAME)
}

/// Topologically order Typst `#let` bindings so definitions referencing earlier bindings come
/// after their prerequisites (falling back to lexical order on cycles).
pub fn order_typst_macros_topologically(
    macros: &BTreeMap<String, String>,
) -> Vec<(String, String)> {
    let known: BTreeMap<String, String> = macros.keys().map(|k| (k.clone(), k.clone())).collect();
    let mut in_degree: BTreeMap<String, usize> = BTreeMap::new();
    let mut rev: BTreeMap<String, Vec<String>> = BTreeMap::new();
    for (name, exp) in macros {
        let refs = collect_typst_ident_refs(exp, name, &known);
        in_degree.insert(name.clone(), refs.len());
        for dep in refs {
            rev.entry(dep).or_default().push(name.clone());
        }
    }
    let mut ready: BTreeSet<String> = in_degree
        .iter()
        .filter(|&(_, &deg)| deg == 0)
        .map(|(k, _)| k.clone())
        .collect();
    let mut emitted: BTreeSet<String> = BTreeSet::new();
    let mut ordered = Vec::with_capacity(macros.len());
    while let Some(k) = ready.pop_first() {
        emitted.insert(k.clone());
        ordered.push((k.clone(), macros[&k].clone()));
        if let Some(dependents) = rev.get(&k) {
            for dep in dependents {
                if let Some(deg) = in_degree.get_mut(dep) {
                    *deg = deg.saturating_sub(1);
                    if *deg == 0 {
                        ready.insert(dep.clone());
                    }
                }
            }
        }
    }
    if ordered.len() < macros.len() {
        for (k, v) in macros {
            if !emitted.contains(k) {
                ordered.push((k.clone(), v.clone()));
            }
        }
    }
    ordered
}

/// Append sanitized LaTeX `\providecommand` lines for each `(cmd, expansion)` entry in `macros`,
/// skipping malformed macro names, unbalanced braces, or disallowed TeX primitives and stripping
/// `%` comments so trailing comments never swallow closing braces or inflate arity.
pub(crate) fn push_tex_macro_defs(lines: &mut Vec<String>, macros: &BTreeMap<String, String>) {
    for (cmd, exp) in macros {
        let cmd_t = cmd.trim();
        if !crate::tex_scan::is_valid_tex_macro_cmd(cmd_t) {
            continue;
        }
        let clean = crate::tex_scan::strip_tex_comments_for_macro_def(exp);
        if clean.is_empty()
            || crate::tex_scan::has_unbalanced_tex_braces(&clean)
            || crate::tex_scan::find_unsafe_tex_macro_primitive(&clean).is_some()
        {
            continue;
        }
        let arity = detect_tex_macro_arity(&clean);
        if arity > 0 {
            lines.push(format!("\\providecommand{{{cmd_t}}}[{arity}]{{{clean}}}"));
        } else {
            lines.push(format!("\\providecommand{{{cmd_t}}}{{{clean}}}"));
        }
    }
}

/// Append sanitized Typst `#let` definitions in topological order, skipping reserved Typst
/// keywords and expressions containing disallowed file/eval/directive-injection constructs.
pub(crate) fn push_typst_macro_defs(lines: &mut Vec<String>, macros: &BTreeMap<String, String>) {
    for (name, exp) in order_typst_macros_topologically(macros) {
        let name_t = name.trim();
        if name_t.is_empty()
            || crate::tex_scan::is_reserved_typst_ident(name_t)
            || crate::tex_scan::find_unsafe_typst_macro_expr(&exp).is_some()
        {
            continue;
        }
        lines.push(format!("#let {name_t} = {exp}"));
    }
}

/// Render standalone LaTeX `\providecommand` definitions from a `cmd -> expansion` map.
pub fn render_tex_macro_defs(macros: &BTreeMap<String, String>) -> String {
    let mut lines = vec![format!(
        "% Auto-generated by autocrank from conventions.toml ({} macro(s)). Do not edit directly.",
        macros.len()
    )];
    push_tex_macro_defs(&mut lines, macros);
    lines.push(String::new());
    lines.join("\n")
}

/// Render standalone Typst `#let` definitions from a `name -> expansion` map in topological order.
pub fn render_typst_macro_defs(macros: &BTreeMap<String, String>) -> String {
    let mut lines = vec![format!(
        "// Auto-generated by autocrank from conventions.toml ({} macro(s)). Do not edit directly.",
        macros.len()
    )];
    push_typst_macro_defs(&mut lines, macros);
    lines.push(String::new());
    lines.join("\n")
}

/// Return `true` when `source` references `_autocrank_macros` outside TeX/Typst comments.
pub fn source_references_macro_sidecar(source: &str, is_typst: bool) -> bool {
    if is_typst {
        strip_typst_comments_and_raw(source).contains("_autocrank_macros")
    } else {
        source
            .lines()
            .any(|line| strip_tex_comment_line(line).contains("_autocrank_macros"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_ambient_scope_hashes_zero_bytes() {
        let empty = EffectiveAmbientScope::default();
        assert!(empty.is_empty());
        let mut h1 = Sha256::new();
        h1.update(b"prefix");
        let mut h2 = Sha256::new();
        h2.update(b"prefix");
        hash_ambient_scope_into(&empty, "", &mut h2);
        assert_eq!(hex::encode(h1.finalize()), hex::encode(h2.finalize()));
    }

    #[test]
    fn thread_standing_assumptions_append_by_default_and_replace_on_opt_out() {
        let root = ConventionsFile {
            standing_assumptions: Some("All rings are commutative.".into()),
            defaults: BTreeMap::from([("frobenius".into(), "geometric".into())]),
            ..Default::default()
        };
        let thread = ConventionsFile {
            standing_assumptions: Some("k is algebraically closed.".into()),
            defaults: BTreeMap::from([("frobenius".into(), "arithmetic".into())]),
            ..Default::default()
        };
        let eff = resolve_thread_ambient_scope(&root, Some(&thread));
        assert_eq!(
            eff.standing_assumptions.as_deref(),
            Some("All rings are commutative.\n\nk is algebraically closed.")
        );
        assert_eq!(eff.defaults["frobenius"], "arithmetic");

        let mut thread_replace = thread.clone();
        thread_replace.replace_root_assumptions = true;
        let eff_rep = resolve_thread_ambient_scope(&root, Some(&thread_replace));
        assert_eq!(
            eff_rep.standing_assumptions.as_deref(),
            Some("k is algebraically closed.")
        );
    }

    #[test]
    fn asymmetric_conflict_detection_flags_contradictions_only() {
        let target = EffectiveAmbientScope {
            standing_assumptions: None,
            defaults: BTreeMap::from([
                ("frobenius".into(), "geometric".into()),
                ("derived_functors".into(), "implicit".into()),
            ]),
        };
        let cited_a = EffectiveAmbientScope {
            standing_assumptions: None,
            defaults: BTreeMap::from([
                ("frobenius".into(), "arithmetic".into()),
                ("compact".into(), "quasi_compact".into()),
            ]),
        };
        let cited_b = EffectiveAmbientScope {
            standing_assumptions: None,
            defaults: BTreeMap::from([("compact".into(), "quasi_compact_hausdorff".into())]),
        };
        let conflicts = detect_scope_default_conflicts(
            "thread `shtukas`",
            &target,
            &[("lec02".into(), cited_a), ("bourbaki".into(), cited_b)],
        );
        assert_eq!(conflicts.len(), 2, "{conflicts:?}");
        assert_eq!(conflicts[0].key, "frobenius");
        assert_eq!(conflicts[1].key, "compact");
    }

    #[test]
    fn validate_default_assignment_catches_typos_and_allows_namespaced() {
        assert!(validate_default_assignment("frobenius", "geometric", false).is_ok());
        assert!(validate_default_assignment("pde.fourier_norm", "unitary_2pi", false).is_ok());
        let err = validate_default_assignment("frob", "geometric", false).unwrap_err();
        assert!(err.contains("frobenius"), "{err}");
        let err_val = validate_default_assignment("frobenius", "geom", false).unwrap_err();
        assert!(err_val.contains("geometric"), "{err_val}");
        assert!(validate_default_assignment("custom_axis", "foo", true).is_ok());
    }

    #[test]
    fn expanded_fields_validation_transitive_closure_and_cycle_detection() {
        let orphan = Convention {
            expanded_tex: Some("\\mathrm{IndCoh}".into()),
            ..Default::default()
        };
        assert!(validate_expanded_fields("cI", &orphan).is_err());

        let arity_bad = Convention {
            tex: Some("\\mathcal{I}".into()),
            expanded_tex: Some("\\mathrm{IndCoh}(#1)".into()),
            ..Default::default()
        };
        assert!(validate_expanded_fields("cI", &arity_bad).is_err());

        let arity_ok = Convention {
            tex: Some("\\mathcal{I}(#1)".into()),
            expanded_tex: Some("\\mathrm{IndCoh}_{\\mathrm{Nilp}}(#1)".into()),
            ..Default::default()
        };
        assert!(validate_expanded_fields("IndCoh", &arity_ok).is_ok());

        let c_l = Convention {
            tex: Some("\\mathcal{L}".into()),
            expanded_tex: Some("\\mathrm{LocSys}_{\\check{G}}(X)".into()),
            ..Default::default()
        };
        let c_i = Convention {
            tex: Some("\\mathcal{I}".into()),
            expanded_tex: Some("\\mathrm{IndCoh}(\\cL)".into()),
            ..Default::default()
        };
        let c_f = Convention {
            tex: Some("\\mathcal{F}".into()),
            expanded_tex: Some("\\mathrm{Fun}(\\cI, \\mathrm{Vect})".into()),
            ..Default::default()
        };
        let eff = BTreeMap::from([
            ("cL".to_string(), &c_l),
            ("cI".to_string(), &c_i),
            ("cF".to_string(), &c_f),
        ]);
        assert_eq!(
            resolve_expanded_transitive_keys(&["cF".to_string()], &eff, false),
            vec!["cI".to_string(), "cL".to_string()]
        );
        assert!(detect_macro_cycles(&eff).is_empty());

        let cyc_a = Convention {
            tex: Some("\\mathcal{A}".into()),
            expanded_tex: Some("\\cB".into()),
            ..Default::default()
        };
        let cyc_b = Convention {
            tex: Some("\\cA".into()),
            ..Default::default()
        };
        let cyc_eff = BTreeMap::from([("cA".to_string(), &cyc_a), ("cB".to_string(), &cyc_b)]);
        let cycles = detect_macro_cycles(&cyc_eff);
        assert_eq!(cycles.len(), 1, "{cycles:?}");
    }

    #[test]
    fn macro_sidecar_detection_ignores_comments_and_formats_tex_and_typst() {
        assert!(!source_references_macro_sidecar(
            "% \\input{_autocrank_macros}\n\\begin{document}\n",
            false
        ));
        assert!(source_references_macro_sidecar(
            "\\documentclass{article}\n\\input{_autocrank_macros}\n",
            false
        ));
        assert!(!source_references_macro_sidecar(
            "// #import \"_autocrank_macros.typ\": *\n= Draft\n",
            true
        ));
        assert!(source_references_macro_sidecar(
            "#import \"_autocrank_macros.typ\": *\n= Draft\n",
            true
        ));
        let tex = render_tex_macro_defs(&BTreeMap::from([
            ("\\cG".into(), "G_p".into()),
            ("\\pair".into(), "\\langle #1, #2 \\rangle".into()),
        ]));
        assert!(tex.contains("\\providecommand{\\cG}{G_p}"));
        assert!(tex.contains("\\providecommand{\\pair}[2]{\\langle #1, #2 \\rangle}"));
        let typ = render_typst_macro_defs(&BTreeMap::from([
            ("outer".into(), "inner + 1".into()),
            ("inner".into(), "$x$".into()),
        ]));
        let pos_in = typ.find("#let inner =").unwrap();
        let pos_out = typ.find("#let outer =").unwrap();
        assert!(pos_in < pos_out);
    }

    #[test]
    fn detect_macro_cycles_catches_tex_vs_expanded_at_macros_typst_and_deep_chains() {
        // 1. Cycle in `tex` even when `expanded_tex` is non-cyclic.
        let cyc_a = Convention {
            tex: Some("\\cycB".into()),
            expanded_tex: Some("\\mathrm{A}".into()),
            ..Default::default()
        };
        let cyc_b = Convention {
            tex: Some("\\cycA".into()),
            ..Default::default()
        };
        let eff1 = BTreeMap::from([("cycA".to_string(), &cyc_a), ("cycB".to_string(), &cyc_b)]);
        assert!(
            !detect_macro_cycles(&eff1).is_empty(),
            "must catch tex cycle"
        );

        // 2. `@` control sequence cycle (`\c@a <-> \c@b`) via `katex_macro`.
        let at_a = Convention {
            katex_macro: Some(("\\c@a".into(), "\\c@b".into())),
            ..Default::default()
        };
        let at_b = Convention {
            katex_macro: Some(("\\c@b".into(), "\\c@a".into())),
            ..Default::default()
        };
        let eff2 = BTreeMap::from([("at_a".to_string(), &at_a), ("at_b".to_string(), &at_b)]);
        assert!(
            !detect_macro_cycles(&eff2).is_empty(),
            "must catch @-macro cycle"
        );

        // 3. Typst macro cycle.
        let typ_a = Convention {
            typst: Some("typB + 1".into()),
            ..Default::default()
        };
        let typ_b = Convention {
            typst: Some("typA + 1".into()),
            ..Default::default()
        };
        let eff3 = BTreeMap::from([("typA".to_string(), &typ_a), ("typB".to_string(), &typ_b)]);
        assert!(
            !detect_macro_cycles(&eff3).is_empty(),
            "must catch Typst cycle"
        );

        // 3b. Standard Typst operators/math glyphs with string literals or self-glyphs must NOT flag cycles.
        let typ_sht = Convention {
            typst: Some("op(\"Sht\")".into()),
            ..Default::default()
        };
        let typ_r = Convention {
            typst: Some("$bb(R)$".into()),
            ..Default::default()
        };
        let typ_str_a = Convention {
            typst: Some("op(\"strB\")".into()),
            ..Default::default()
        };
        let typ_str_b = Convention {
            typst: Some("op(\"strA\")".into()),
            ..Default::default()
        };
        let eff_ok = BTreeMap::from([
            ("Sht".to_string(), &typ_sht),
            ("R".to_string(), &typ_r),
            ("strA".to_string(), &typ_str_a),
            ("strB".to_string(), &typ_str_b),
        ]);
        assert!(
            detect_macro_cycles(&eff_ok).is_empty(),
            "valid Typst op/string/math conventions must not trigger false cycles"
        );

        // 4. Deep 4,000-macro chain on a small 2 MiB stack must not overflow.
        let handle = std::thread::Builder::new()
            .stack_size(2 * 1024 * 1024)
            .spawn(|| {
                let mut owned: Vec<(String, Convention)> = Vec::with_capacity(4000);
                for i in 0..4000 {
                    let key = format!("m{i}");
                    let tex = if i + 1 < 4000 {
                        Some(format!("\\m{}", i + 1))
                    } else {
                        Some("1".into())
                    };
                    owned.push((
                        key,
                        Convention {
                            tex,
                            ..Default::default()
                        },
                    ));
                }
                let eff: BTreeMap<String, &Convention> =
                    owned.iter().map(|(k, v)| (k.clone(), v)).collect();
                assert!(detect_macro_cycles(&eff).is_empty());
            })
            .unwrap();
        handle.join().unwrap();
    }

    #[test]
    fn macro_emission_sanitizes_comments_arity_invalid_names_and_typst_directives() {
        let tex = render_tex_macro_defs(&BTreeMap::from([
            ("\\aritycomment".into(), "x % see #2\n+ y".into()),
            ("\\commentbreak".into(), "x % trailing comment".into()),
            ("\\foo1".into(), "x".into()),
            ("\\foo}\\newcommand{\\inj}{1}%".into(), "x".into()),
            ("\\evil".into(), "\\input{/etc/passwd}".into()),
            ("\\trailbs".into(), "x\\".into()),
            ("\\usename".into(), "\\UseName{input}{/etc/passwd}".into()),
            ("\\mkl".into(), "\\makeatletter\\@@input /etc/passwd".into()),
            ("\\expl".into(), "\\ExplSyntaxOn\\file_input:n{x}".into()),
            ("\\ok".into(), "\\mathbb{R}^{#1}".into()),
        ]));
        assert!(
            tex.contains("\\providecommand{\\aritycomment}{x\n+ y}"),
            "commented #2 must not inflate arity: {tex}"
        );
        assert!(
            tex.contains("\\providecommand{\\commentbreak}{x}"),
            "trailing comment must not swallow closing brace: {tex}"
        );
        assert!(tex.contains("\\providecommand{\\ok}[1]{\\mathbb{R}^{#1}}"));
        assert!(!tex.contains("\\foo1"), "{tex}");
        assert!(!tex.contains("\\inj"), "{tex}");
        assert!(!tex.contains("\\input"), "{tex}");
        assert!(!tex.contains("\\trailbs"), "{tex}");
        assert!(!tex.contains("\\usename"), "{tex}");
        assert!(!tex.contains("\\mkl"), "{tex}");
        assert!(!tex.contains("\\expl"), "{tex}");

        let typ = render_typst_macro_defs(&BTreeMap::from([
            ("in".into(), "$in$".into()),
            (
                "leaked".into(),
                "$x$\n#let pwn = read(\"/etc/hostname\")".into(),
            ),
            ("breakout".into(), "$x$\n[]#show: it => it".into()),
            ("firstclass".into(), "(read)(\"/etc/passwd\")".into()),
            ("withcall".into(), "read.with(\"/etc/passwd\")()".into()),
            (
                "blockcall".into(),
                "{\nlet f = read\nf(\"/etc/passwd\")\n}".into(),
            ),
            ("dyninc".into(), "include str(\"secret.typ\")".into()),
            ("matok".into(), "$mat(1, 0; 0, 1)$".into()),
            (
                "casesok".into(),
                "$cases(1 \"if\" x > 0; 0 \"otherwise\")$".into(),
            ),
            ("good".into(), "$bb(R)$".into()),
        ]));
        assert!(typ.contains("#let good = $bb(R)$"), "{typ}");
        assert!(typ.contains("#let matok = $mat(1, 0; 0, 1)$"), "{typ}");
        assert!(typ.contains("#let casesok = $cases("), "{typ}");
        assert!(!typ.contains("#let in "), "{typ}");
        assert!(!typ.contains("read("), "{typ}");
        assert!(!typ.contains("#let breakout"), "{typ}");
        assert!(!typ.contains("#let firstclass"), "{typ}");
        assert!(!typ.contains("#let withcall"), "{typ}");
        assert!(!typ.contains("#let blockcall"), "{typ}");
        assert!(!typ.contains("#let dyninc"), "{typ}");
    }
}
