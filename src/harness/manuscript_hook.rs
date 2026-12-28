use crate::manuscript::{
    ManuscriptEngine, load_paper_manifest, validate_manuscript_fences, validate_manuscript_slug,
};
use crate::workspace::Workspace;
use std::fs;
use std::path::{Component, Path};

/// Validate edits under `manuscripts/<slug>/` during deterministic post-edit hooks:
/// checks `paper.toml` syntax + placed/backing card references and verifies balanced
/// `% autocrank:` / `// autocrank:` fences in `paper.tex` / `paper.typ`.
pub(super) fn collect_manuscript_post_feedback(
    ws: &Workspace,
    edited_rel: &Path,
) -> (Vec<String>, Vec<String>) {
    let mut errs = Vec::new();
    let mut warnings = Vec::new();
    let comps: Vec<String> = edited_rel
        .components()
        .filter_map(|c| match c {
            Component::Normal(s) => Some(s.to_string_lossy().to_string()),
            _ => None,
        })
        .collect();
    if comps.len() < 3 || !comps[0].eq_ignore_ascii_case("manuscripts") {
        return (errs, warnings);
    }
    let slug = comps[1].as_str();
    let file_name = comps[2].as_str();
    if validate_manuscript_slug(slug).is_err() {
        return (errs, warnings);
    }

    let manifest = match load_paper_manifest(&ws.root, slug) {
        Ok(m) => m,
        Err(e) => {
            errs.push(format!("manuscripts/{slug}/paper.toml: {e:#}"));
            return (errs, warnings);
        }
    };

    // Check referenced placed and backing cards exist in workspace.
    for (card_ref, _, _, _) in manifest.placed_cards() {
        let ok = card_ref
            .split_once('/')
            .is_some_and(|(th, cid)| ws.card(th, cid).is_some());
        if !ok {
            warnings.push(format!(
                "manuscripts/{slug}/paper.toml: placed card `{card_ref}` does not exist in workspace"
            ));
        }
    }
    for bref in manifest.backing_cards() {
        let ok = bref
            .split_once('/')
            .is_some_and(|(th, cid)| ws.card(th, cid).is_some());
        if !ok {
            warnings.push(format!(
                "manuscripts/{slug}/paper.toml: backing helper card `{bref}` does not exist in workspace"
            ));
        }
    }

    // Validate fence structure when editing paper.tex / paper.typ.
    let engine = if file_name.eq_ignore_ascii_case("paper.tex") {
        Some(ManuscriptEngine::Tex)
    } else if file_name.eq_ignore_ascii_case("paper.typ") {
        Some(ManuscriptEngine::Typst)
    } else {
        None
    };
    if let Some(eng) = engine {
        let abs = ws.root.join(edited_rel);
        if let Ok(raw) = fs::read_to_string(&abs) {
            errs.extend(validate_manuscript_fences(
                &raw,
                eng,
                &format!("manuscripts/{slug}/{file_name}"),
            ));
        }
    }

    (errs, warnings)
}
