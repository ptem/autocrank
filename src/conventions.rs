//! Pure scoped conventions evaluator (`L2`: depends only on `model` and `fsutil`).
//!
//! Resolves effective `standing_assumptions`, `[defaults]`, and `[symbols]` across workspace root,
//! thread, source, and excerpt scopes; hashes non-empty ambient scope into `autocrank-interface-v1`
//! with zero bytes emitted when absent; and computes asymmetric cross-scope convention conflicts
//! for blind referees, fidelity audits, proving prompts, and context views.

use crate::fsutil::{canonicalize_text, is_valid_default_key};
use crate::model::{ConventionsFile, ExcerptFrontmatter, LibrarySource};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;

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
    /// Keys in `defaults` that explicitly shadow a root/parent value.
    pub shadowed_defaults: BTreeMap<String, String>,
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
    let mut shadowed_defaults = BTreeMap::new();
    if let Some(t) = thread {
        for (k, v) in normalize_defaults_map(&t.defaults) {
            if let Some(prev) = defaults.insert(k.clone(), v) {
                shadowed_defaults.insert(k, prev);
            }
        }
    }

    EffectiveAmbientScope {
        standing_assumptions,
        defaults,
        shadowed_defaults,
    }
}

/// Resolve base ambient scope declared on a `LibrarySource` in `library/index.toml`.
pub fn resolve_source_ambient_scope(source: &LibrarySource) -> EffectiveAmbientScope {
    EffectiveAmbientScope {
        standing_assumptions: clean_opt_text(source.standing_assumptions.as_deref()),
        defaults: normalize_defaults_map(&source.defaults),
        shadowed_defaults: BTreeMap::new(),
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
    let mut shadowed_defaults = BTreeMap::new();
    for (k, v) in normalize_defaults_map(&excerpt.defaults) {
        if let Some(prev) = defaults.insert(k.clone(), v) {
            shadowed_defaults.insert(k, prev);
        }
    }
    EffectiveAmbientScope {
        standing_assumptions,
        defaults,
        shadowed_defaults,
    }
}

/// Hash a non-empty `EffectiveAmbientScope` into `hasher` using strictly-tagged sections
/// (`SCOPE_ASSUMPTIONS:` and sorted `SCOPE_DEFAULT:<k>=<v>`). Emits zero bytes when empty
/// so existing workspaces without ambient conventions retain identical hashes.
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
        assert_eq!(eff.shadowed_defaults["frobenius"], "geometric");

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
            shadowed_defaults: BTreeMap::new(),
        };
        let cited_a = EffectiveAmbientScope {
            standing_assumptions: None,
            defaults: BTreeMap::from([
                ("frobenius".into(), "arithmetic".into()),
                ("compact".into(), "quasi_compact".into()),
            ]),
            shadowed_defaults: BTreeMap::new(),
        };
        let cited_b = EffectiveAmbientScope {
            standing_assumptions: None,
            defaults: BTreeMap::from([("compact".into(), "quasi_compact_hausdorff".into())]),
            shadowed_defaults: BTreeMap::new(),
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
}
