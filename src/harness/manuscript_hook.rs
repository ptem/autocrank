use crate::manuscript::{ManuscriptEngine, load_paper_manifest, validate_manuscript_slug};
use crate::workspace::Workspace;
use std::collections::BTreeSet;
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
    if comps.len() < 3 || comps[0] != "manuscripts" {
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
            validate_manuscript_fences(
                &raw,
                eng,
                &format!("manuscripts/{slug}/{file_name}"),
                &mut errs,
            );
        }
    }

    (errs, warnings)
}

fn validate_manuscript_fences(
    raw: &str,
    engine: ManuscriptEngine,
    rel_label: &str,
    errs: &mut Vec<String>,
) {
    let prefix = engine.comment_prefix();
    let marker = format!("{prefix} autocrank:");
    let mut open_kind: Option<(&'static str, String, usize)> = None;
    let mut seen_slots: BTreeSet<String> = BTreeSet::new();
    let mut seen_prose: BTreeSet<String> = BTreeSet::new();

    for (idx, line) in raw.replace("\r\n", "\n").lines().enumerate() {
        let lno = idx + 1;
        let Some(rest) = line.trim().strip_prefix(&marker) else {
            continue;
        };
        let rest = rest.trim();
        if rest == "preamble-begin" {
            if let Some((k, id, sl)) = &open_kind {
                errs.push(format!(
                    "{rel_label}:L{lno}: nested `preamble-begin` while `{k} {id}` (L{sl}) is still open"
                ));
            }
            open_kind = Some(("preamble", String::new(), lno));
        } else if rest == "preamble-end" {
            match open_kind.take() {
                Some(("preamble", _, _)) => {}
                Some((k, id, sl)) => {
                    errs.push(format!(
                        "{rel_label}:L{lno}: mismatched `preamble-end` while `{k} {id}` (L{sl}) is open"
                    ));
                }
                None => errs.push(format!(
                    "{rel_label}:L{lno}: stray `preamble-end` without opening fence"
                )),
            }
        } else if let Some(pid_rest) = rest.strip_prefix("prose ") {
            let pid = pid_rest.split_whitespace().next().unwrap_or("").trim();
            if let Some((k, id, sl)) = &open_kind {
                errs.push(format!(
                    "{rel_label}:L{lno}: nested `prose {pid}` while `{k} {id}` (L{sl}) is still open"
                ));
            }
            if !pid.is_empty() && !seen_prose.insert(pid.to_string()) {
                errs.push(format!(
                    "{rel_label}:L{lno}: duplicate prose fence id `{pid}`"
                ));
            }
            open_kind = Some(("prose", pid.to_string(), lno));
        } else if let Some(end_p) = rest.strip_prefix("end-prose") {
            let end_id = end_p.trim();
            match open_kind.take() {
                Some(("prose", id, _)) if end_id.is_empty() || end_id == id => {}
                Some((k, id, sl)) => errs.push(format!(
                    "{rel_label}:L{lno}: mismatched `end-prose {end_id}` while `{k} {id}` (L{sl}) is open"
                )),
                None => errs.push(format!(
                    "{rel_label}:L{lno}: stray `end-prose {end_id}` without opening fence"
                )),
            }
        } else if let Some(begin_rest) = rest.strip_prefix("begin ") {
            let mut parts = begin_rest.split_whitespace();
            let card_ref = parts.next().unwrap_or("");
            let mut mode = "full";
            let mut slot_opt = None;
            for tok in parts {
                if let Some((k, v)) = tok.split_once('=') {
                    if k == "mode" {
                        mode = v;
                    } else if k == "slot" {
                        slot_opt = Some(v);
                    }
                }
            }
            let slot_id = slot_opt
                .map(str::to_string)
                .unwrap_or_else(|| format!("{card_ref}:{mode}"));
            if let Some((k, id, sl)) = &open_kind {
                errs.push(format!(
                    "{rel_label}:L{lno}: nested card fence `{slot_id}` while `{k} {id}` (L{sl}) is still open"
                ));
            }
            if !seen_slots.insert(slot_id.clone()) {
                errs.push(format!(
                    "{rel_label}:L{lno}: duplicate card fence slot `{slot_id}`"
                ));
            }
            open_kind = Some(("card", slot_id, lno));
        } else if let Some(end_c) = rest.strip_prefix("end") {
            let end_key = end_c.trim();
            if end_key.starts_with('-') {
                continue;
            }
            match open_kind.take() {
                Some(("card", id, _))
                    if end_key.is_empty()
                        || end_key == id
                        || id.starts_with(&format!("{end_key}:")) => {}
                Some((k, id, sl)) => errs.push(format!(
                    "{rel_label}:L{lno}: mismatched `end {end_key}` while `{k} {id}` (L{sl}) is open"
                )),
                None => errs.push(format!(
                    "{rel_label}:L{lno}: stray `end {end_key}` without opening card fence"
                )),
            }
        }
    }

    if let Some((k, id, sl)) = open_kind {
        errs.push(format!(
            "{rel_label}:L{sl}: unclosed `{k} {id}` fence (missing matching closing marker)"
        ));
    }
}
