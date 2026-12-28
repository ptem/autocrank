use crate::conventions::{lint_defaults_map, validate_default_assignment};
use crate::merkle::evaluate_workspace;
use crate::model::{ConventionsFile, EpistemicState, Lifecycle};
use crate::workspace::Workspace;
use anyhow::{Context, Result, anyhow, bail};
use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AmbientScopeTarget<'a> {
    Shared,
    Thread(&'a str),
    Source(&'a str),
}

impl AmbientScopeTarget<'_> {
    pub fn display_label(&self) -> String {
        match self {
            Self::Shared => "conventions.toml".to_string(),
            Self::Thread(t) => format!("threads/{t}/conventions.toml"),
            Self::Source(s) => format!("library/index.toml [sources.{s}]"),
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct AmbientScopePatch {
    /// `Some(Some(text))` sets text, `Some(None)` clears `standing_assumptions`, `None` leaves unchanged.
    pub standing_assumptions: Option<Option<String>>,
    /// Only valid on `AmbientScopeTarget::Thread`.
    pub replace_root_assumptions: Option<bool>,
    /// Replace the entire `[defaults]` map when `Some`.
    pub replace_defaults: Option<BTreeMap<String, String>>,
    /// Upsert (`Some(val)`) or remove (`None`) a single `[defaults]` key.
    pub set_default: Option<(String, Option<String>)>,
}

#[derive(Debug, Clone, Default)]
pub struct AmbientScopeImpact {
    pub affected_cards: usize,
    pub stale_cards: usize,
    pub locked_cards: usize,
    pub locked_samples: Vec<String>,
    pub warnings: Vec<String>,
}

fn apply_patch_to_fields(
    assumptions: &mut Option<String>,
    replace_root: Option<&mut bool>,
    defaults: &mut BTreeMap<String, String>,
    patch: &AmbientScopePatch,
) -> Result<()> {
    if let Some(ref sa) = patch.standing_assumptions {
        *assumptions = sa
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(String::from);
    }
    if let Some(rep) = patch.replace_root_assumptions {
        match replace_root {
            Some(slot) => *slot = rep,
            None => bail!("`replace_root_assumptions` is only valid on a thread scope"),
        }
    }
    if let Some(ref new_defs) = patch.replace_defaults {
        let mut cleaned = BTreeMap::new();
        for (k, v) in new_defs {
            let kt = k.trim();
            let vt = v.trim();
            if kt.is_empty() && vt.is_empty() {
                continue;
            }
            validate_default_assignment(kt, vt, true).map_err(|e| anyhow!("{e}"))?;
            cleaned.insert(kt.to_string(), vt.to_string());
        }
        *defaults = cleaned;
    }
    if let Some((ref k, ref v_opt)) = patch.set_default {
        let kt = k.trim();
        match v_opt.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
            Some(vt) => {
                validate_default_assignment(kt, vt, true).map_err(|e| anyhow!("{e}"))?;
                defaults.insert(kt.to_string(), vt.to_string());
            }
            None => {
                defaults.remove(kt);
            }
        }
    }
    Ok(())
}

fn apply_patch_to_workspace(
    ws: &mut Workspace,
    target: AmbientScopeTarget<'_>,
    patch: &AmbientScopePatch,
) -> Result<Vec<String>> {
    match target {
        AmbientScopeTarget::Shared => {
            apply_patch_to_fields(
                &mut ws.conventions.standing_assumptions,
                None,
                &mut ws.conventions.defaults,
                patch,
            )?;
            Ok(lint_defaults_map(
                "conventions.toml",
                &ws.conventions.defaults,
            ))
        }
        AmbientScopeTarget::Thread(t) => {
            let td = ws
                .threads
                .get_mut(t)
                .ok_or_else(|| anyhow!("unknown thread `{t}`"))?;
            apply_patch_to_fields(
                &mut td.conventions.standing_assumptions,
                Some(&mut td.conventions.replace_root_assumptions),
                &mut td.conventions.defaults,
                patch,
            )?;
            Ok(lint_defaults_map(
                &format!("threads/{t}/conventions.toml"),
                &td.conventions.defaults,
            ))
        }
        AmbientScopeTarget::Source(sid) => {
            let src = ws
                .library
                .index
                .sources
                .get_mut(sid)
                .ok_or_else(|| anyhow!("unknown library source `{sid}`"))?;
            apply_patch_to_fields(
                &mut src.standing_assumptions,
                None,
                &mut src.defaults,
                patch,
            )?;
            Ok(lint_defaults_map(
                &format!("library/index.toml [sources.{sid}]"),
                &src.defaults,
            ))
        }
    }
}

/// Preview the exact Merkle blast radius of editing ambient `standing_assumptions` or `[defaults]`
/// on workspace root, a thread, or a library source without touching disk.
pub fn preview_ambient_scope_edit(
    ws: &Workspace,
    target: AmbientScopeTarget<'_>,
    patch: &AmbientScopePatch,
) -> Result<AmbientScopeImpact> {
    let old_eval = evaluate_workspace(ws);
    let mut next_ws = ws.clone();
    let warnings = apply_patch_to_workspace(&mut next_ws, target, patch)?;
    let new_eval = evaluate_workspace(&next_ws);

    let mut impact = AmbientScopeImpact {
        warnings,
        ..Default::default()
    };
    for (th, td) in &ws.threads {
        for (cid, doc) in &td.claims {
            if doc.frontmatter.lifecycle != Lifecycle::Active {
                continue;
            }
            let Some(old_st) = old_eval.card(th, cid) else {
                continue;
            };
            let Some(new_st) = new_eval.card(th, cid) else {
                continue;
            };
            if old_st.interface_hash != new_st.interface_hash {
                impact.affected_cards += 1;
                let has_iface_lock = td
                    .evidence
                    .get(cid)
                    .is_some_and(|e| e.locked_interface_hash.is_some());
                if has_iface_lock {
                    impact.locked_cards += 1;
                    if impact.locked_samples.len() < 8 {
                        impact.locked_samples.push(format!("{th}/{cid}"));
                    }
                } else if new_st.state == EpistemicState::Stale {
                    impact.stale_cards += 1;
                }
            } else if old_st.merkle_hash != new_st.merkle_hash {
                impact.affected_cards += 1;
                if new_st.state == EpistemicState::Stale {
                    impact.stale_cards += 1;
                }
            }
        }
    }
    Ok(impact)
}

/// Persist an ambient `standing_assumptions` / `[defaults]` edit atomically and return its impact.
pub fn apply_ambient_scope_edit(
    root: &Path,
    target: AmbientScopeTarget<'_>,
    patch: &AmbientScopePatch,
) -> Result<AmbientScopeImpact> {
    let _scope_lock = match target {
        AmbientScopeTarget::Shared | AmbientScopeTarget::Thread(_) => Some(
            crate::fsutil::acquire_domain_lock(root, crate::fsutil::LockDomain::Conventions)?,
        ),
        AmbientScopeTarget::Source(_) => None,
    };
    let ws = Workspace::load(root)?;
    let impact = preview_ambient_scope_edit(&ws, target, patch)?;
    match target {
        AmbientScopeTarget::Shared => {
            let _conv_lock =
                crate::fsutil::acquire_domain_lock(root, crate::fsutil::LockDomain::Conventions)?;
            let path = root.join("conventions.toml");
            let mut cf: ConventionsFile = if path.is_file() {
                toml::from_str(&fs::read_to_string(&path)?)
                    .with_context(|| format!("parse {}", path.display()))?
            } else {
                ConventionsFile::default()
            };
            apply_patch_to_fields(&mut cf.standing_assumptions, None, &mut cf.defaults, patch)?;
            let rendered = toml::to_string_pretty(&cf)?;
            crate::fsutil::atomic_write_bytes(&path, rendered.as_bytes())?;
        }
        AmbientScopeTarget::Thread(t) => {
            if !crate::fsutil::is_valid_slug(t) {
                bail!("invalid thread slug `{t}`");
            }
            let Some(td) = ws.threads.get(t) else {
                bail!("unknown thread `{t}`");
            };
            if td.config.status == crate::model::ThreadStatus::Settled {
                bail!("thread `{t}` is settled; reopen it before modifying its standing setup");
            }
            let _conv_lock =
                crate::fsutil::acquire_domain_lock(root, crate::fsutil::LockDomain::Conventions)?;
            let tdir = root.join("threads").join(t);
            let path = tdir.join("conventions.toml");
            let mut cf: ConventionsFile = if path.is_file() {
                toml::from_str(&fs::read_to_string(&path)?)
                    .with_context(|| format!("parse {}", path.display()))?
            } else {
                ConventionsFile::default()
            };
            apply_patch_to_fields(
                &mut cf.standing_assumptions,
                Some(&mut cf.replace_root_assumptions),
                &mut cf.defaults,
                patch,
            )?;
            let rendered = toml::to_string_pretty(&cf)?;
            crate::fsutil::atomic_write_bytes(&path, rendered.as_bytes())?;
        }
        AmbientScopeTarget::Source(sid) => {
            crate::library::mutate_library_index(root, |idx| {
                let src = idx
                    .sources
                    .get_mut(sid)
                    .ok_or_else(|| anyhow!("unknown library source `{sid}`"))?;
                apply_patch_to_fields(
                    &mut src.standing_assumptions,
                    None,
                    &mut src.defaults,
                    patch,
                )
            })?;
        }
    }
    Ok(impact)
}

/// Lint `expanded_tex`/`expanded_typst` arity/base invariants and cross-scope macro cycles
/// across workspace-root shared conventions and thread-scoped effective conventions.
pub fn lint_workspace_expanded_conventions(
    ws: &Workspace,
    thread_filter: Option<&str>,
) -> Vec<String> {
    let mut warnings = Vec::new();
    if thread_filter.is_none() {
        for (key, cv) in &ws.conventions.symbols {
            if let Err(e) = crate::conventions::validate_expanded_fields(key, cv) {
                warnings.push(format!("conventions.toml: {e}"));
            }
        }
        let root_eff: BTreeMap<String, &crate::model::Convention> = ws
            .conventions
            .symbols
            .iter()
            .map(|(k, cv)| (k.clone(), cv))
            .collect();
        for cyc in crate::conventions::detect_macro_cycles(&root_eff) {
            warnings.push(format!(
                "conventions.toml: circular macro expansion {}",
                cyc.join(" -> ")
            ));
        }
    }
    for (slug, td) in &ws.threads {
        if let Some(tf) = thread_filter
            && tf != slug
        {
            continue;
        }
        for (key, cv) in &td.conventions.symbols {
            if let Err(e) = crate::conventions::validate_expanded_fields(key, cv) {
                warnings.push(format!("threads/{slug}/conventions.toml: {e}"));
            }
        }
        let eff: BTreeMap<String, &crate::model::Convention> = ws
            .effective_conventions(slug)
            .into_iter()
            .map(|(k, (cv, _, _))| (k, cv))
            .collect();
        for cyc in crate::conventions::detect_macro_cycles(&eff) {
            warnings.push(format!(
                "threads/{slug}/conventions.toml: circular macro expansion {}",
                cyc.join(" -> ")
            ));
        }
    }
    warnings
}

/// Collect non-blocking `[defaults]` vocabulary lint warnings across workspace root,
/// threads, and cited library sources for `autocrank check`.
pub fn collect_workspace_defaults_warnings(
    ws: &Workspace,
    thread_filter: Option<&str>,
    thread_cited_sources: Option<&std::collections::BTreeSet<&str>>,
) -> Vec<String> {
    let mut warnings = Vec::new();
    if thread_filter.is_none() {
        warnings.extend(lint_defaults_map(
            "conventions.toml",
            &ws.conventions.defaults,
        ));
    }
    for (slug, td) in &ws.threads {
        if thread_filter.is_some_and(|tf| tf != slug) {
            continue;
        }
        let lbl = format!("threads/{slug}/conventions.toml");
        warnings.extend(lint_defaults_map(&lbl, &td.conventions.defaults));
    }
    for (sid, src) in &ws.library.index.sources {
        if thread_cited_sources.is_some_and(|cited| !cited.contains(sid.as_str())) {
            continue;
        }
        let lbl = format!("library/index.toml [sources.{sid}]");
        warnings.extend(lint_defaults_map(&lbl, &src.defaults));
    }
    warnings
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{CardKind, VerificationMode};
    use crate::workspace::{
        ConventionEntryInput, create_card, init_workspace, upsert_convention_entry,
    };

    #[test]
    fn ambient_defaults_hash_lock_and_referee_conflict_banner() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "demo", "main", VerificationMode::Informal).unwrap();
        create_card(root, "main", "thm-a", "Theorem A", CardKind::Claim).unwrap();

        // Add a library source with a contradicting `frobenius` default and a non-conflicting `rings` default.
        let mut idx = crate::library::load_library(root).index;
        let sga_src: crate::model::LibrarySource = toml::from_str(
            "citation = \"SGA 4\"\nprovenance = \"external_ref\"\n[defaults]\nfrobenius = \"arithmetic\"\nrings = \"commutative_unital\"\n",
        )
        .unwrap();
        idx.sources.insert("sga".to_string(), sga_src);
        crate::library::save_library_index(root, &idx).unwrap();
        crate::workspace::update_claim_link(
            root,
            "main",
            "thm-a",
            crate::workspace::CardLinkField::Sources,
            "sga",
            true,
        )
        .unwrap();

        // Add a cosmetic macro-only convention `[symbols.cO]` with `tex` and `typst`.
        upsert_convention_entry(
            root,
            Some("main"),
            "cO",
            ConventionEntryInput {
                tex: Some("\\mathcal{O}".to_string()),
                typst: Some("cal(O)".to_string()),
                ..Default::default()
            },
        )
        .unwrap();

        // Put `\cO` into the card statement so macro expansion triggers.
        let card_path = root.join("threads/main/cards/thm-a.md");
        let raw = fs::read_to_string(&card_path).unwrap();
        assert!(raw.contains("## Statement\n\n"));
        fs::write(
            &card_path,
            raw.replace(
                "## Statement\n\n",
                "## Statement\n\nFor every sheaf $\\cO$, Frobenius acts.\n\n",
            ),
        )
        .unwrap();

        let ws0 = Workspace::load(root).unwrap();
        let ih0 = crate::merkle::compute_card_interface_hash(&ws0, "main", "thm-a");

        // Setting `[defaults] frobenius = "geometric"` changes interface_hash.
        let patch_geom = AmbientScopePatch {
            set_default: Some(("frobenius".to_string(), Some("geometric".to_string()))),
            ..Default::default()
        };
        apply_ambient_scope_edit(root, AmbientScopeTarget::Thread("main"), &patch_geom).unwrap();

        let ws1 = Workspace::load(root).unwrap();
        let ih1 = crate::merkle::compute_card_interface_hash(&ws1, "main", "thm-a");
        assert_ne!(ih0, ih1, "ambient [defaults] must change interface_hash");

        // Lock statement + interface hash on ws1.
        crate::workspace_ops::lock_card_statement(&ws1, "main", "thm-a", false).unwrap();

        // Previewing a flip of `frobenius` reports 1 locked card.
        let patch_arith = AmbientScopePatch {
            set_default: Some(("frobenius".to_string(), Some("arithmetic".to_string()))),
            ..Default::default()
        };
        let ws1_locked = Workspace::load(root).unwrap();
        let imp = preview_ambient_scope_edit(
            &ws1_locked,
            AmbientScopeTarget::Thread("main"),
            &patch_arith,
        )
        .unwrap();
        assert_eq!(imp.affected_cards, 1);
        assert_eq!(imp.locked_cards, 1);
        assert_eq!(imp.locked_samples, vec!["main/thm-a".to_string()]);

        // Referee prompt emits asymmetric conflict banner for `frobenius` (NOT `rings`)
        // and expands cosmetic macro `\cO`.
        let prompt = crate::referee::compose_prompt(
            &ws1_locked,
            "main",
            Some("thm-a"),
            crate::referee::PromptRole::Referee,
        )
        .unwrap();
        assert!(
            prompt.contains("### Convention conflicts"),
            "referee prompt must surface explicit default contradiction:\n{prompt}"
        );
        assert!(prompt.contains("`frobenius`"));
        assert!(
            !prompt.contains("`rings` ("),
            "omitted thread axis must not trigger asymmetric conflict banner"
        );
        assert!(
            prompt.contains("\\cO") && prompt.contains("\\mathcal{O}"),
            "cosmetic macro-only entry must expand in referee prompt"
        );

        // Applying the flip breaks the locked interface (`LOCK!`).
        apply_ambient_scope_edit(root, AmbientScopeTarget::Thread("main"), &patch_arith).unwrap();
        let ws2 = Workspace::load(root).unwrap();
        let ev2 = evaluate_workspace(&ws2);
        let st2 = ev2.card("main", "thm-a").unwrap();
        assert!(
            st2.taint_entries
                .iter()
                .any(|t| t.kind == crate::model::TaintKind::StatementLockBroken),
            "flipping frobenius must break LOCK!: {:?}",
            st2.taint_entries
        );
    }

    #[test]
    fn excerpt_inline_defaults_invalidate_verification_receipt() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        init_workspace(root, "demo", "main", VerificationMode::Informal).unwrap();
        let mut idx = crate::library::load_library(root).index;
        let ega_src: crate::model::LibrarySource =
            toml::from_str("citation = \"EGA I\"\nprovenance = \"external_ref\"\n").unwrap();
        idx.sources.insert("ega".to_string(), ega_src);
        crate::library::save_library_index(root, &idx).unwrap();
        let ex_dir = root.join("library/excerpts/ega");
        fs::create_dir_all(&ex_dir).unwrap();
        let ex_path = ex_dir.join("prop-1.md");
        let verbatim = "Every morphism is separated.";
        let fm: crate::model::ExcerptFrontmatter =
            toml::from_str("title = \"Prop 1\"\nstatus = \"verified\"\n").unwrap();
        let content = crate::fsutil::serialize_toml_frontmatter(&fm, verbatim).unwrap();
        fs::write(&ex_path, content).unwrap();
        crate::library::write_excerpt_verify_receipt_with_hash(
            root,
            "ega",
            "prop-1",
            crate::library::excerpt_verify_hash_parts(&fm, verbatim),
            crate::model::ExcerptVerifyMethod::HumanVerified,
            Some("tester".to_string()),
        )
        .unwrap();

        let lib1 = crate::library::load_library(root);
        assert_eq!(
            lib1.effective_excerpt_status("ega", "prop-1"),
            crate::library::EffectiveExcerptStatus::Verified
        );

        // Mutating inline `[defaults]` on the excerpt invalidates its verification receipt.
        let mut fm2 = fm;
        fm2.defaults
            .insert("schemes".to_string(), "noetherian".to_string());
        let content2 = crate::fsutil::serialize_toml_frontmatter(&fm2, verbatim).unwrap();
        fs::write(&ex_path, content2).unwrap();

        let lib2 = crate::library::load_library(root);
        assert_eq!(
            lib2.effective_excerpt_status("ega", "prop-1"),
            crate::library::EffectiveExcerptStatus::ModifiedAfterVerify
        );
    }
}
